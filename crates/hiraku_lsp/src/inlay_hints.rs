//! Type and parameter name inlay hints for Hiraku Script (`.hks`).

mod catalog;
mod engine;
#[cfg(test)]
mod tests;
mod types;

use std::collections::{BTreeMap, BTreeSet};

use hiraku_script::{
    cst::{SyntaxToken, SyntaxTree},
    lex::{LiteralKind, TokenKind},
    span::Span,
};

use crate::{
    completion::{CompletionSymbol, resolve_module_ref},
    navigation::ProjectTreeProvider,
};

use self::{catalog::TypeCatalog, engine::HintEngine};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InlayHintKind {
    Type,
    Parameter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InlayHintConfig {
    pub enabled: bool,
    pub type_hints: bool,
    pub parameter_hints: bool,
}

impl Default for InlayHintConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            type_hints: true,
            parameter_hints: true,
        }
    }
}

impl InlayHintConfig {
    pub fn allows(self, kind: InlayHintKind) -> bool {
        if !self.enabled {
            return false;
        }
        match kind {
            InlayHintKind::Type => self.type_hints,
            InlayHintKind::Parameter => self.parameter_hints,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlayHint {
    /// Exact UTF-8 byte boundary in the document source.
    pub offset: usize,
    /// Display text of the hint (e.g. `": Actor"`, `": Int"`, `"red: "`, `"duration: "`).
    pub label: String,
    pub kind: InlayHintKind,
    pub padding_left: bool,
    pub padding_right: bool,
    /// Optional hover detail (e.g. parameter signature/doc or inferred type origin).
    pub tooltip: Option<String>,
    /// Valid HKS source text to materialize at `offset` on double-click, or `None` when
    /// inserting alone would not produce valid HKS syntax.
    pub insert_text: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct IndexOpSite {
    pub inner_span: Span,
    pub const_index: Option<usize>,
}

/// Computes all inlay hints for a parsed `.hks` syntax tree, sorted deterministically by
/// `(offset, kind)` where [`InlayHintKind::Type`] precedes [`InlayHintKind::Parameter`].
pub(crate) fn compute_inlay_hints(
    tree: &SyntaxTree,
    uri: &str,
    canonical_module: Option<&str>,
    merged_symbols: &[CompletionSymbol],
    provider: Option<&dyn ProjectTreeProvider>,
    range: Option<Span>,
    config: InlayHintConfig,
) -> Vec<InlayHint> {
    if !config.enabled || (!config.type_hints && !config.parameter_hints) {
        return Vec::new();
    }

    let orig_source = tree.source.as_ref();
    if orig_source.is_empty() {
        return Vec::new();
    }

    let orig_nt: Vec<&SyntaxToken> = tree
        .tokens
        .iter()
        .filter(|t| !is_trivia(t.kind) && t.span.end <= orig_source.len())
        .collect();

    let (referenced_modules, imported_members) =
        collect_file_module_imports(orig_source, &orig_nt, canonical_module);

    let mut tuple_destructures: BTreeMap<String, Vec<(String, Span)>> = BTreeMap::new();
    let mut index_ops: BTreeMap<usize, IndexOpSite> = BTreeMap::new();
    let mut recovered_paren_lambdas: BTreeSet<usize> = BTreeSet::new();
    let mut percent_literals: BTreeSet<usize> = BTreeSet::new();
    let recovered_holder: Option<SyntaxTree>;

    let active_tree: &SyntaxTree = if tree.ast.is_some() {
        tree
    } else {
        recovered_holder = recover_same_offset_tree(
            orig_source,
            &orig_nt,
            &mut tuple_destructures,
            &mut index_ops,
            &mut recovered_paren_lambdas,
            &mut percent_literals,
        );
        match recovered_holder.as_ref() {
            Some(rt) if rt.ast.is_some() => rt,
            _ => return Vec::new(),
        }
    };

    let Some(ast) = &active_tree.ast else {
        return Vec::new();
    };

    let active_nt: Vec<&SyntaxToken> = active_tree
        .tokens
        .iter()
        .filter(|t| !is_trivia(t.kind) && t.span.end <= active_tree.source.len())
        .collect();

    let catalog = TypeCatalog::build(
        active_tree,
        uri,
        merged_symbols,
        provider,
        &referenced_modules,
        &imported_members,
    );

    let mut engine = HintEngine {
        tree: active_tree,
        orig_source,
        non_trivia: active_nt,
        current_module: canonical_module,
        catalog: &catalog,
        imported_members: &imported_members,
        tuple_destructures: &tuple_destructures,
        index_ops: &index_ops,
        recovered_paren_lambdas: &recovered_paren_lambdas,
        percent_literals: &percent_literals,
        config,
        base_offset: 0,
        spellable_cache: BTreeMap::new(),
        hints: Vec::new(),
        emit_enabled: true,
    };
    engine.run(&ast.statements);

    let mut hints = engine.hints;
    hints.sort_by(|a, b| {
        a.offset
            .cmp(&b.offset)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.label.cmp(&b.label))
    });
    hints.dedup_by(|a, b| a.offset == b.offset && a.kind == b.kind && a.label == b.label);

    if let Some(r) = range {
        hints.retain(|h| h.offset >= r.start && h.offset <= r.end);
    }
    hints.retain(|h| {
        config.allows(h.kind) && h.offset <= orig_source.len() && orig_source.is_char_boundary(h.offset)
    });
    hints
}

fn is_trivia(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Whitespace
            | TokenKind::NewLine
            | TokenKind::LineComment { .. }
            | TokenKind::BlockComment { .. }
    )
}

fn collect_file_module_imports(
    source: &str,
    nt: &[&SyntaxToken],
    current_module: Option<&str>,
) -> (BTreeSet<String>, BTreeMap<String, String>) {
    let mut modules = BTreeSet::new();
    let mut aliases: BTreeMap<String, String> = BTreeMap::new();
    let mut imported_members: BTreeMap<String, String> = BTreeMap::new();

    let parse_at_path = |at_idx: usize| -> Option<(String, usize)> {
        if nt.get(at_idx)?.kind != TokenKind::At {
            return None;
        }
        // Ignore `@:attribute` tokens!
        if nt
            .get(at_idx + 1)
            .is_some_and(|n| n.kind == TokenKind::Colon && n.span.start == nt[at_idx].span.end)
        {
            return None;
        }
        let mut segs = Vec::new();
        let mut k = at_idx + 1;
        while k < nt.len() && nt[k].kind == TokenKind::Ident {
            if source[nt[k - 1].span.end..nt[k].span.start].contains('\n') {
                break;
            }
            // Stop before `.fn(...)` call member!
            if k > at_idx + 1
                && nt
                    .get(k + 1)
                    .is_some_and(|next| matches!(next.kind, TokenKind::OpenParen | TokenKind::Lt))
            {
                break;
            }
            segs.push(&source[nt[k].span.start..nt[k].span.end]);
            if k + 1 < nt.len()
                && nt[k + 1].kind == TokenKind::Dot
                && !source[nt[k].span.end..nt[k + 1].span.start].contains('\n')
            {
                k += 2;
            } else {
                k += 1;
                break;
            }
        }
        (!segs.is_empty()).then(|| (resolve_module_ref(current_module, &segs.join(".")), k))
    };

    let mut i = 0usize;
    while i < nt.len() {
        if nt[i].kind == TokenKind::At
            && let Some((resolved, _)) = parse_at_path(i)
            && !resolved.is_empty()
        {
            modules.insert(resolved);
        }

        if nt[i].kind == TokenKind::Ident && &source[nt[i].span.start..nt[i].span.end] == "let" {
            // `let alias = @mod`
            if i + 3 < nt.len()
                && nt[i + 1].kind == TokenKind::Ident
                && nt[i + 2].kind == TokenKind::Eq
                && nt[i + 3].kind == TokenKind::At
                && let Some((resolved, next_i)) = parse_at_path(i + 3)
            {
                let alias = &source[nt[i + 1].span.start..nt[i + 1].span.end];
                if !resolved.is_empty() {
                    modules.insert(resolved.clone());
                    aliases.insert(alias.to_string(), resolved);
                }
                i = next_i;
                continue;
            }
            // `let .{ a, b } = @mod` or `= alias`
            if i + 2 < nt.len()
                && nt[i + 1].kind == TokenKind::Dot
                && nt[i + 2].kind == TokenKind::OpenBrace
            {
                let mut names = Vec::new();
                let mut j = i + 3;
                while j < nt.len() && nt[j].kind != TokenKind::CloseBrace {
                    if nt[j].kind == TokenKind::Ident {
                        names.push(&source[nt[j].span.start..nt[j].span.end]);
                    }
                    j += 1;
                }
                if j + 2 < nt.len()
                    && nt[j].kind == TokenKind::CloseBrace
                    && nt[j + 1].kind == TokenKind::Eq
                {
                    let rhs = j + 2;
                    let target_mod = if nt[rhs].kind == TokenKind::At {
                        parse_at_path(rhs).map(|(r, _)| r)
                    } else if nt[rhs].kind == TokenKind::Ident {
                        let a = &source[nt[rhs].span.start..nt[rhs].span.end];
                        aliases.get(a).cloned()
                    } else {
                        None
                    };
                    if let Some(m) = target_mod
                        && !m.is_empty()
                    {
                        modules.insert(m.clone());
                        for n in names {
                            imported_members.insert(n.to_string(), m.clone());
                        }
                    }
                }
            }
        }
        i += 1;
    }

    (modules, imported_members)
}

fn pad_ascii_ident(prefix: &str, id: usize, exact_len: usize) -> Option<String> {
    let base = format!("{prefix}{id}");
    if base.len() <= exact_len {
        let mut s = base;
        while s.len() < exact_len {
            s.push('_');
        }
        return Some(s);
    }
    let short = format!("_{id}");
    if short.len() <= exact_len {
        let mut s = short;
        while s.len() < exact_len {
            s.push('_');
        }
        return Some(s);
    }
    None
}

const NON_EXPR_END_KEYWORDS: &[&str] = &[
    "as", "auto", "break", "continue", "else", "enum", "extend", "fn", "global", "if", "is",
    "let", "protocol", "return", "struct", "type", "var", "when", "while",
];

/// Produces a 1-to-1 same-UTF8-byte-length [`SyntaxTree`] recovering:
/// 1. Tuple destructuring `let (a, b) = expr` / `var (a, b) = expr`
/// 2. Postfix subscript indexing `list[i]`
/// 3. Parenthesized arrow lambdas `(x) -> { ... }`
/// 4. Unfinished lines with syntax errors while typing in the editor
fn recover_same_offset_tree(
    source: &str,
    nt: &[&SyntaxToken],
    tuple_destructures: &mut BTreeMap<String, Vec<(String, Span)>>,
    index_ops: &mut BTreeMap<usize, IndexOpSite>,
    recovered_paren_lambdas: &mut BTreeSet<usize>,
    percent_literals: &mut BTreeSet<usize>,
) -> Option<SyntaxTree> {
    let mut bytes = source.as_bytes().to_vec();
    let mut td_counter = 0usize;
    let mut idx_counter = 0usize;

    let mut i = 0usize;
    while i < nt.len() {
        // 1. Tuple destructuring: `let (a, b) = ...` or `var (a, b) = ...`
        if nt[i].kind == TokenKind::Ident
            && matches!(&source[nt[i].span.start..nt[i].span.end], "let" | "var")
            && i + 4 < nt.len()
            && nt[i + 1].kind == TokenKind::OpenParen
        {
            let mut k = i + 2;
            let mut bindings = Vec::new();
            let mut valid = true;
            while k < nt.len() && nt[k].kind != TokenKind::CloseParen {
                if nt[k].kind != TokenKind::Ident {
                    valid = false;
                    break;
                }
                let bname = source[nt[k].span.start..nt[k].span.end].to_string();
                bindings.push((bname, nt[k].span));
                k += 1;
                if k < nt.len() && nt[k].kind == TokenKind::Comma {
                    k += 1;
                } else {
                    break;
                }
            }
            if valid
                && !bindings.is_empty()
                && k + 1 < nt.len()
                && nt[k].kind == TokenKind::CloseParen
                && nt[k + 1].kind == TokenKind::Eq
                && !nt
                    .get(k + 2)
                    .is_some_and(|n2| n2.kind == TokenKind::Eq && n2.span.start == nt[k + 1].span.end)
            {
                let pat_start = nt[i + 1].span.start;
                let pat_end = nt[k].span.end;
                if !source[pat_start..pat_end].contains('\n')
                    && let Some(dummy) = pad_ascii_ident("_td", td_counter, pat_end - pat_start)
                {
                    td_counter += 1;
                    bytes[pat_start..pat_end].copy_from_slice(dummy.as_bytes());
                    tuple_destructures.insert(dummy, bindings);
                    i = k + 2;
                    continue;
                }
            }
        }

        // 2. Postfix subscript indexing: `<expr>[<index_expr>]` on the same line
        if nt[i].kind == TokenKind::OpenBracket && i > 0 {
            let prev = nt[i - 1];
            let prev_is_expr_tail = match prev.kind {
                TokenKind::CloseParen | TokenKind::CloseBracket => true,
                TokenKind::Ident => {
                    let txt = &source[prev.span.start..prev.span.end];
                    !NON_EXPR_END_KEYWORDS.contains(&txt)
                }
                _ => false,
            };
            if prev_is_expr_tail && !source[prev.span.end..nt[i].span.start].contains('\n') {
                let mut depth = 1usize;
                let mut k = i + 1;
                while k < nt.len() && depth > 0 {
                    match nt[k].kind {
                        TokenKind::OpenBracket => depth += 1,
                        TokenKind::CloseBracket => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        break;
                    }
                    k += 1;
                }
                if depth == 0 && k > i + 1 {
                    let br_start = nt[i].span.start;
                    let br_end = nt[k].span.end;
                    let len = br_end - br_start;
                    if len >= 3
                        && !source[br_start..br_end].contains('\n')
                        && let Some(member_ident) = pad_ascii_ident("_ix", idx_counter, len - 1)
                    {
                        idx_counter += 1;
                        let const_index = if k == i + 2
                            && matches!(
                                nt[i + 1].kind,
                                TokenKind::Literal {
                                    kind: LiteralKind::Int { .. },
                                    ..
                                }
                            ) {
                            source[nt[i + 1].span.start..nt[i + 1].span.end]
                                .parse::<usize>()
                                .ok()
                        } else {
                            None
                        };
                        bytes[br_start] = b'.';
                        bytes[br_start + 1..br_end].copy_from_slice(member_ident.as_bytes());
                        index_ops.insert(
                            br_end,
                            IndexOpSite {
                                inner_span: Span {
                                    start: nt[i].span.end,
                                    end: nt[k].span.start,
                                },
                                const_index,
                            },
                        );
                        i = k + 1;
                        continue;
                    }
                }
            }
        }

        // 2b. Tight percentage literal `<number>%` at end of expression (`50%`, `12.5%`)
        if matches!(
            nt[i].kind,
            TokenKind::Literal {
                kind: LiteralKind::Int { .. } | LiteralKind::Float { .. },
                ..
            }
        ) && i + 1 < nt.len()
            && nt[i + 1].kind == TokenKind::Percent
            && nt[i].span.end == nt[i + 1].span.start
        {
            let at_expr_boundary = match nt.get(i + 2) {
                None => true,
                Some(after) => {
                    source[nt[i + 1].span.end..after.span.start].contains('\n')
                        || matches!(
                            after.kind,
                            TokenKind::Comma
                                | TokenKind::CloseParen
                                | TokenKind::CloseBracket
                                | TokenKind::CloseBrace
                                | TokenKind::Semi
                        )
                }
            };
            if at_expr_boundary {
                bytes[nt[i + 1].span.start] = b' ';
                percent_literals.insert(nt[i].span.start);
                i += 2;
                continue;
            }
        }

        // 3. Parenthesized arrow lambda `(x) -> { ... }` ONLY in expression-start position
        //    (never after `.variant(x) ->` or `fn foo(x) ->` or `: (T) ->`!)
        if nt[i].kind == TokenKind::OpenParen {
            let in_expr_start = if i == 0 {
                true
            } else {
                match nt[i - 1].kind {
                    TokenKind::Eq
                    | TokenKind::OpenParen
                    | TokenKind::OpenBracket
                    | TokenKind::OpenBrace
                    | TokenKind::Comma
                    | TokenKind::Semi => true,
                    TokenKind::Ident => matches!(
                        &source[nt[i - 1].span.start..nt[i - 1].span.end],
                        "return" | "else"
                    ),
                    _ => false,
                }
            };
            if in_expr_start {
                let mut k = i + 1;
                let mut valid_params = true;
                while k < nt.len() && nt[k].kind != TokenKind::CloseParen {
                    if nt[k].kind != TokenKind::Ident {
                        valid_params = false;
                        break;
                    }
                    k += 1;
                    if k < nt.len() && nt[k].kind == TokenKind::Comma {
                        k += 1;
                    } else if k < nt.len() && nt[k].kind != TokenKind::CloseParen {
                        valid_params = false;
                        break;
                    }
                }
                if valid_params
                    && k + 3 < nt.len()
                    && nt[k].kind == TokenKind::CloseParen
                    && nt[k + 1].kind == TokenKind::Minus
                    && nt[k + 2].kind == TokenKind::Gt
                    && nt[k + 1].span.end == nt[k + 2].span.start
                {
                    if nt[k + 3].kind == TokenKind::OpenBrace {
                        // `(x, y) -> { body }` -> `{x, y  ->   body }` (exact 1:1 bytes!)
                        bytes[nt[i].span.start] = b'{';
                        bytes[nt[k].span.start] = b' ';
                        bytes[nt[k + 3].span.start] = b' ';
                        recovered_paren_lambdas.insert(nt[i].span.start);
                        i = k + 4;
                        continue;
                    }
                    // Single-line expression body `(x) -> expr` if a trailing space/tab exists on
                    // the line before `,`, `)`, or `\n` that we can turn into `}`!
                    let expr_start_tok = k + 3;
                    let mut p_depth = 0usize;
                    let mut b_depth = 0usize;
                    let mut c_depth = 0usize;
                    let mut end_tok = expr_start_tok;
                    while end_tok < nt.len() {
                        if end_tok > expr_start_tok
                            && p_depth == 0
                            && b_depth == 0
                            && c_depth == 0
                            && source[nt[end_tok - 1].span.end..nt[end_tok].span.start]
                                .contains('\n')
                        {
                            break;
                        }
                        match nt[end_tok].kind {
                            TokenKind::OpenParen => p_depth += 1,
                            TokenKind::CloseParen => {
                                if p_depth == 0 {
                                    break;
                                }
                                p_depth -= 1;
                            }
                            TokenKind::OpenBracket => b_depth += 1,
                            TokenKind::CloseBracket => {
                                if b_depth == 0 {
                                    break;
                                }
                                b_depth -= 1;
                            }
                            TokenKind::OpenBrace => c_depth += 1,
                            TokenKind::CloseBrace => {
                                if c_depth == 0 {
                                    break;
                                }
                                c_depth -= 1;
                            }
                            TokenKind::Comma | TokenKind::Semi
                                if p_depth == 0 && b_depth == 0 && c_depth == 0 =>
                            {
                                break;
                            }
                            _ => {}
                        }
                        end_tok += 1;
                    }
                    if end_tok > expr_start_tok {
                        let expr_end_byte = nt[end_tok - 1].span.end;
                        if matches!(bytes.get(expr_end_byte), Some(b' ' | b'\t')) {
                            bytes[nt[i].span.start] = b'{';
                            bytes[nt[k].span.start] = b' ';
                            bytes[expr_end_byte] = b'}';
                            recovered_paren_lambdas.insert(nt[i].span.start);
                            i = end_tok;
                            continue;
                        }
                    }
                }
            }
        }

        i += 1;
    }

    let candidate_str = String::from_utf8(bytes.clone()).ok()?;
    let mut parsed = SyntaxTree::parse(candidate_str);
    if parsed.ast.is_some() {
        return Some(parsed);
    }

    // 4. Mid-edit broken-line blanking recovery (preserves `\r` and `\n` and every byte offset!).
    let mut blanked_lines = BTreeSet::new();
    for _ in 0..6 {
        let Some(first_err) = parsed.errors.first() else {
            break;
        };
        let err_off = first_err.span.start.min(bytes.len());
        let line_start = bytes[..err_off]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |p| p + 1);
        let line_end = bytes[err_off..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |rel| err_off + rel);
        if !blanked_lines.insert(line_start) {
            break;
        }
        for b in &mut bytes[line_start..line_end] {
            if *b != b'\r' && *b != b'\n' {
                *b = b' ';
            }
        }
        let next_str = String::from_utf8(bytes.clone()).ok()?;
        parsed = SyntaxTree::parse(next_str);
        if parsed.ast.is_some() {
            return Some(parsed);
        }
    }

    None
}
