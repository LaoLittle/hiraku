//! Documentation extraction (`///`, `/** ... */`, `//!`, `/*! ... */`) and hover lookup.
//!
//! All documentation is extracted directly from `.hks` source comments (both embedded standard
//! library files and user project files); no function descriptions are hardcoded here.

use std::collections::BTreeMap;

use hiraku_script::{
    Expr, ExprKind, Stmt, TypeExpr, TypeExprKind,
    cst::{SyntaxToken, SyntaxTree},
    lex::{DocStyle, TokenKind},
    span::Span,
};

use crate::completion::{
    CompletionSymbol, ResolvedReceiver, enclosing_implicit_receiver_type, extract_access_chain,
    lookup_callable_return_expr_str, lookup_callable_return_type, resolve_chain_receiver,
    resolve_module_ref,
};
use crate::scope::SmartCastInfo;

/// Structured hover payload returned by [`hover_in_tree`] and [`crate::LanguageService::hover`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoverInfo {
    /// UTF-8 byte span of the hovered identifier or `@module.path` reference.
    pub span: Span,
    /// Declaration signature (e.g. `global fn say(speaker: TextTemplate, text: TextTemplate)`).
    pub signature: String,
    /// Documentation extracted from `///` / `/** ... */` (or `//!` / `/*! ... */` for modules).
    pub documentation: Option<String>,
}

/// Extracts outer documentation comments (`/// ...` or `/** ... */`) immediately preceding
/// a declaration starting at byte offset `decl_start`.
///
/// Automatically skips leading attributes such as `@:inline` or `@:trackCaller` attached to the
/// declaration, and stops at blank lines or non-doc comments.
pub fn extract_doc_comment(
    source: &str,
    tokens: &[SyntaxToken],
    decl_start: usize,
) -> Option<String> {
    if tokens.is_empty() || decl_start > source.len() {
        return None;
    }

    // First token at or after `decl_start`.
    let mut anchor = tokens.partition_point(|t| t.span.start < decl_start);

    // Walk backward past any immediately preceding declaration modifiers (`global`, `auto`)
    // and attributes (`@:inline`, `@:trackCaller`, `@:attr(...)`) that belong to this declaration.
    loop {
        let Some(prev_start) = find_preceding_modifier_or_attribute_start(source, tokens, anchor)
        else {
            break;
        };
        anchor = prev_start;
    }

    let mut chunks: Vec<String> = Vec::new();
    let mut newlines_since_last = 0usize;
    let mut i = anchor;

    while i > 0 {
        i -= 1;
        let tok = &tokens[i];
        match tok.kind {
            TokenKind::Whitespace => continue,
            TokenKind::NewLine => {
                newlines_since_last += 1;
                if newlines_since_last > 1 {
                    break;
                }
            }
            TokenKind::LineComment {
                doc_style: Some(DocStyle::Outer),
            } => {
                let raw = source.get(tok.span.start..tok.span.end)?;
                chunks.push(parse_line_doc(raw, "///"));
                newlines_since_last = 0;
            }
            TokenKind::BlockComment {
                doc_style: Some(DocStyle::Outer),
                terminated: true,
            } => {
                let raw = source.get(tok.span.start..tok.span.end)?;
                chunks.push(parse_block_doc(raw, "/**"));
                newlines_since_last = 0;
            }
            _ => break,
        }
    }

    if chunks.is_empty() {
        return None;
    }
    chunks.reverse();
    normalize_doc_string(&chunks.join("\n"))
}

/// Extracts inner module-level documentation comments (`//! ...` or `/*! ... */`) at the top
/// of an `.hks` file.
pub fn extract_module_doc(source: &str, tokens: &[SyntaxToken]) -> Option<String> {
    let mut chunks: Vec<String> = Vec::new();
    let mut saw_any = false;
    let mut newlines = 0usize;

    for tok in tokens {
        match tok.kind {
            TokenKind::Whitespace => continue,
            TokenKind::NewLine => {
                if saw_any {
                    newlines += 1;
                    if newlines > 1 {
                        break;
                    }
                }
            }
            TokenKind::LineComment {
                doc_style: Some(DocStyle::Inner),
            } => {
                let raw = source.get(tok.span.start..tok.span.end)?;
                chunks.push(parse_line_doc(raw, "//!"));
                saw_any = true;
                newlines = 0;
            }
            TokenKind::BlockComment {
                doc_style: Some(DocStyle::Inner),
                terminated: true,
            } => {
                let raw = source.get(tok.span.start..tok.span.end)?;
                chunks.push(parse_block_doc(raw, "/*!"));
                saw_any = true;
                newlines = 0;
            }
            _ => break,
        }
    }

    if chunks.is_empty() {
        return None;
    }
    normalize_doc_string(&chunks.join("\n"))
}

fn find_preceding_modifier_or_attribute_start(
    source: &str,
    tokens: &[SyntaxToken],
    anchor: usize,
) -> Option<usize> {
    let mut i = anchor;
    let mut newlines = 0usize;
    while i > 0 {
        i -= 1;
        match tokens[i].kind {
            TokenKind::Whitespace => continue,
            TokenKind::NewLine => {
                newlines += 1;
                if newlines > 1 {
                    return None;
                }
            }
            _ => {
                // Modifier keyword immediately preceding `fn` / `struct` / `enum` / `type` / `protocol` / `let` / `var`
                if newlines == 0
                    && tokens[i].kind == TokenKind::Ident
                    && matches!(
                        source.get(tokens[i].span.start..tokens[i].span.end),
                        Some("global" | "auto")
                    )
                {
                    return Some(i);
                }
                // Skip optional tight attribute argument list `@:name(...)`.
                if tokens[i].kind == TokenKind::CloseParen {
                    let mut depth = 1usize;
                    while i > 0 && depth > 0 {
                        i -= 1;
                        match tokens[i].kind {
                            TokenKind::CloseParen => depth += 1,
                            TokenKind::OpenParen => depth -= 1,
                            _ => {}
                        }
                    }
                    if depth != 0 || i == 0 {
                        return None;
                    }
                    let open_start = tokens[i].span.start;
                    i -= 1;
                    // Attribute call syntax requires tight `(` with no whitespace after name.
                    if tokens[i].span.end != open_start {
                        return None;
                    }
                }
                if tokens[i].kind == TokenKind::Ident
                    && i >= 2
                    && tokens[i - 1].kind == TokenKind::Colon
                    && tokens[i - 2].kind == TokenKind::At
                    && tokens[i - 2].span.end == tokens[i - 1].span.start
                    && tokens[i - 1].span.end == tokens[i].span.start
                {
                    return Some(i - 2);
                }
                return None;
            }
        }
    }
    None
}

fn parse_line_doc(raw: &str, prefix: &str) -> String {
    let body = raw.strip_prefix(prefix).unwrap_or(raw);
    let body = body.strip_prefix(' ').unwrap_or(body);
    body.trim_end().to_string()
}

fn parse_block_doc(raw: &str, prefix: &str) -> String {
    let inner = raw
        .strip_prefix(prefix)
        .and_then(|s| s.strip_suffix("*/"))
        .unwrap_or(raw);
    let mut lines: Vec<String> = Vec::new();
    for line in inner.lines() {
        let trimmed_start = line.trim_start();
        let cleaned = if let Some(after_star) = trimmed_start.strip_prefix('*') {
            after_star.strip_prefix(' ').unwrap_or(after_star)
        } else {
            trimmed_start
        };
        lines.push(cleaned.trim_end().to_string());
    }
    lines.join("\n")
}

fn normalize_doc_string(raw: &str) -> Option<String> {
    let lines: Vec<&str> = raw.lines().collect();
    let first = lines.iter().position(|l| !l.trim().is_empty())?;
    let last = lines.iter().rposition(|l| !l.trim().is_empty())?;
    let mut out = Vec::with_capacity(last - first + 1);
    let mut prev_blank = false;
    for line in &lines[first..=last] {
        let is_blank = line.trim().is_empty();
        if is_blank {
            if !prev_blank {
                out.push("");
            }
        } else {
            out.push(*line);
        }
        prev_blank = is_blank;
    }
    let joined = out.join("\n");
    (!joined.is_empty()).then_some(joined)
}

const HOVER_IGNORED_KEYWORDS: &[&str] = &[
    "as", "auto", "break", "continue", "else", "enum", "extend", "fn", "global", "if", "is",
    "let", "protocol", "return", "self", "struct", "type", "var", "when", "while", "true",
    "false", "null", "root", "super",
];

fn is_trivia(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Whitespace
            | TokenKind::NewLine
            | TokenKind::LineComment { .. }
            | TokenKind::BlockComment { .. }
    )
}

fn is_call_after_ident(source: &str, nt: &[&SyntaxToken], pos: usize) -> bool {
    let Some(next) = nt.get(pos + 1) else {
        return false;
    };
    if next.kind == TokenKind::OpenParen {
        return true;
    }
    if next.kind != TokenKind::Lt {
        return false;
    }
    let mut depth = 0usize;
    let mut i = pos + 1;
    while i < nt.len() {
        if i > pos + 1 && source[nt[i - 1].span.end..nt[i].span.start].contains('\n') {
            return false;
        }
        match nt[i].kind {
            TokenKind::Lt => depth += 1,
            TokenKind::Gt => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return nt.get(i + 1).is_some_and(|t| t.kind == TokenKind::OpenParen);
                }
            }
            TokenKind::Semi | TokenKind::OpenBrace | TokenKind::CloseBrace => return false,
            _ => {}
        }
        i += 1;
    }
    false
}

/// Parses a `@seg1.seg2` module chain around `nt[pos]`, stopping before a trailing `.func()` call.
fn at_module_chain_at(
    source: &str,
    nt: &[&SyntaxToken],
    pos: usize,
) -> Option<(usize, usize, Span, String)> {
    let cur = nt.get(pos)?;
    if !matches!(cur.kind, TokenKind::At | TokenKind::Ident) {
        return None;
    }

    let mut start = pos;
    if cur.kind == TokenKind::Ident {
        loop {
            if start == 0 {
                return None;
            }
            let prev = nt[start - 1];
            if source[prev.span.end..nt[start].span.start].contains('\n') {
                return None;
            }
            if prev.kind == TokenKind::At {
                start -= 1;
                break;
            }
            if prev.kind == TokenKind::Dot && start >= 2 && nt[start - 2].kind == TokenKind::Ident {
                if source[nt[start - 2].span.end..prev.span.start].contains('\n') {
                    return None;
                }
                start -= 2;
                continue;
            }
            return None;
        }
    }

    let mut end = start + 1;
    if end < nt.len()
        && nt[end].kind == TokenKind::Ident
        && !source[nt[end - 1].span.end..nt[end].span.start].contains('\n')
    {
        end += 1;
        while end + 1 < nt.len()
            && nt[end].kind == TokenKind::Dot
            && nt[end + 1].kind == TokenKind::Ident
            && !source[nt[end - 1].span.end..nt[end + 1].span.start].contains('\n')
        {
            if is_call_after_ident(source, nt, end + 1) {
                break;
            }
            end += 2;
        }
    }

    if end <= start + 1 || pos >= end {
        return None;
    }

    let span = Span {
        start: nt[start].span.start,
        end: nt[end - 1].span.end,
    };
    let mut raw_ref = String::new();
    let mut i = start + 1;
    while i < end {
        if i > start + 1 {
            raw_ref.push('.');
        }
        raw_ref.push_str(&source[nt[i].span.start..nt[i].span.end]);
        i += 2;
    }
    Some((start, end, span, raw_ref))
}

fn find_destructuring_import_module(
    source: &str,
    nt: &[&SyntaxToken],
    pos: usize,
    aliases: &BTreeMap<String, String>,
    current_module: Option<&str>,
) -> Option<String> {
    // Walk left past `Ident` and `,` until `let .{`.
    let mut i = pos;
    let mut found_open = false;
    while i > 0 {
        i -= 1;
        match nt[i].kind {
            TokenKind::Ident | TokenKind::Comma => continue,
            TokenKind::OpenBrace => {
                found_open = i >= 2
                    && nt[i - 1].kind == TokenKind::Dot
                    && nt[i - 2].kind == TokenKind::Ident
                    && &source[nt[i - 2].span.start..nt[i - 2].span.end] == "let";
                break;
            }
            _ => return None,
        }
    }
    if !found_open {
        return None;
    }

    // Walk right past `Ident` and `,` until `}` followed by `=`.
    let mut j = pos + 1;
    while j < nt.len() && matches!(nt[j].kind, TokenKind::Ident | TokenKind::Comma) {
        j += 1;
    }
    if j + 2 >= nt.len()
        || nt[j].kind != TokenKind::CloseBrace
        || nt[j + 1].kind != TokenKind::Eq
    {
        return None;
    }
    let rhs = j + 2;
    if nt[rhs].kind == TokenKind::At {
        let (_, _, _, raw_ref) = at_module_chain_at(source, nt, rhs)?;
        return Some(resolve_module_ref(current_module, &raw_ref));
    }
    if nt[rhs].kind == TokenKind::Ident {
        let alias = &source[nt[rhs].span.start..nt[rhs].span.end];
        return aliases.get(alias).cloned();
    }
    None
}

struct FileBindings {
    /// `let alias = @mod` -> resolved canonical module name.
    module_aliases: BTreeMap<String, String>,
    /// `let .{ sym } = @mod` -> resolved canonical module name.
    imported_members: BTreeMap<String, String>,
    /// `let x: Type = ...` or `let hero = char("hero")` -> inferred receiver type/ctor hint.
    receiver_hints: BTreeMap<String, String>,
    /// Resolved HKS display type for local variables and pattern bindings at `byte_offset`.
    resolved_types: BTreeMap<String, String>,
    /// Flow-sensitive smart-cast narrowings active at `byte_offset`.
    smart_casts: BTreeMap<String, SmartCastInfo>,
}

fn collect_file_bindings(
    source: &str,
    nt: &[&SyntaxToken],
    tree: &SyntaxTree,
    current_module: Option<&str>,
    symbols: &[CompletionSymbol],
    byte_offset: usize,
) -> FileBindings {
    let mut out = FileBindings {
        module_aliases: BTreeMap::new(),
        imported_members: BTreeMap::new(),
        receiver_hints: BTreeMap::new(),
        resolved_types: BTreeMap::new(),
        smart_casts: BTreeMap::new(),
    };

    // Token-level scan for `let alias = @mod` and `let .{ a, b } = @mod` (works even with syntax errors).
    let mut i = 0usize;
    while i < nt.len() {
        if nt[i].kind == TokenKind::Ident && &source[nt[i].span.start..nt[i].span.end] == "let" {
            // `let alias = @mod` or `let alias = std.testing`
            if i + 3 < nt.len()
                && nt[i + 1].kind == TokenKind::Ident
                && nt[i + 2].kind == TokenKind::Eq
            {
                let alias = &source[nt[i + 1].span.start..nt[i + 1].span.end];
                if nt[i + 3].kind == TokenKind::At
                    && let Some((_, end, _, raw_ref)) = at_module_chain_at(source, nt, i + 3)
                {
                    out.module_aliases
                        .insert(alias.to_string(), resolve_module_ref(current_module, &raw_ref));
                    i = end;
                    continue;
                }
                if nt[i + 3].kind == TokenKind::Ident
                    && &source[nt[i + 3].span.start..nt[i + 3].span.end] == "std"
                    && i + 5 < nt.len()
                    && nt[i + 4].kind == TokenKind::Dot
                    && nt[i + 5].kind == TokenKind::Ident
                    && &source[nt[i + 5].span.start..nt[i + 5].span.end] == "testing"
                {
                    out.module_aliases
                        .insert(alias.to_string(), "std.testing".to_string());
                    i += 6;
                    continue;
                }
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
                        at_module_chain_at(source, nt, rhs)
                            .map(|(_, _, _, raw)| resolve_module_ref(current_module, &raw))
                    } else if nt[rhs].kind == TokenKind::Ident
                        && &source[nt[rhs].span.start..nt[rhs].span.end] == "std"
                        && rhs + 2 < nt.len()
                        && nt[rhs + 1].kind == TokenKind::Dot
                        && nt[rhs + 2].kind == TokenKind::Ident
                        && &source[nt[rhs + 2].span.start..nt[rhs + 2].span.end] == "testing"
                    {
                        Some("std.testing".to_string())
                    } else if nt[rhs].kind == TokenKind::Ident {
                        let a = &source[nt[rhs].span.start..nt[rhs].span.end];
                        out.module_aliases.get(a).cloned()
                    } else {
                        None
                    };
                    if let Some(target_mod) = target_mod {
                        for name in names {
                            out.imported_members
                                .insert(name.to_string(), target_mod.clone());
                        }
                    }
                }
            }
        }
        i += 1;
    }

    // AST-level scan for receiver type hints (`let hero = char("hero")`, `let n: Int = 1`, etc.)
    // plus flow-sensitive smart-cast narrowing (`if v is MyStruct`, `when (v) { is MyStruct -> ... }`).
    if let Some(ast) = &tree.ast {
        crate::scope::visible_bindings(&ast.statements, byte_offset, &mut |name, ty, value| {
            let hint = ty.and_then(type_expr_head_name).or_else(|| {
                value.and_then(|v| infer_expr_receiver_hint(v, tree, symbols, &out.imported_members))
            });
            if let Some(hint) = hint {
                out.receiver_hints.insert(name.to_owned(), hint);
            }
        });
        let resolved = crate::scope::resolved_binding_types_at(
            &ast.statements,
            source,
            byte_offset,
            &|callee| lookup_callable_return_expr_str(symbols, &out.imported_members, callee),
        );
        for (name, (head, disp)) in resolved {
            out.resolved_types.insert(name.clone(), disp);
            if let Some(head) = head {
                out.receiver_hints.entry(name).or_insert(head);
            }
        }
        out.smart_casts =
            crate::scope::smart_casts_at(&ast.statements, source, byte_offset, &|callee| {
                lookup_callable_return_expr_str(symbols, &out.imported_members, callee)
            });
        for (name, sc) in &out.smart_casts {
            if let Some(head) = &sc.head {
                out.receiver_hints.insert(name.clone(), head.clone());
            } else {
                out.receiver_hints.remove(name);
            }
        }
    }

    out
}

fn type_expr_head_name(ty: &TypeExpr) -> Option<String> {
    match &ty.kind {
        TypeExprKind::Named(name) | TypeExprKind::Applied { name, .. } => Some(name.clone()),
        TypeExprKind::Nullable(inner) => type_expr_head_name(inner),
        _ => None,
    }
}

fn infer_expr_receiver_hint(
    expr: &Expr,
    tree: &SyntaxTree,
    symbols: &[CompletionSymbol],
    destructured: &BTreeMap<String, String>,
) -> Option<String> {
    match &expr.kind {
        ExprKind::If { then_block, else_block: Some(other), .. }
        | ExprKind::IfLet { then_block, else_block: Some(other), .. } => {
            crate::scope::branch_hint(then_block, other, |tail| infer_expr_receiver_hint(tail, tree, symbols, destructured))
        }
        ExprKind::When { arms, .. } => {
            crate::scope::blocks_hint(arms.iter().map(|arm| &arm.body), |tail| {
                infer_expr_receiver_hint(tail, tree, symbols, destructured)
            })
        }
        ExprKind::Cast { ty, mode, .. } => match mode {
            hiraku_script::CastMode::Is | hiraku_script::CastMode::IsNot => {
                Some("Bool".to_string())
            }
            hiraku_script::CastMode::Static | hiraku_script::CastMode::Forced => {
                type_expr_head_name(ty)
            }
            hiraku_script::CastMode::Optional => Some("Optional".to_string()),
        },
        ExprKind::Call { callee, .. } => {
            if let ExprKind::Ident(name) = &callee.kind {
                return lookup_callable_return_type(tree, symbols, destructured, None, name)
                    .or_else(|| Some(name.clone()));
            }
            if let ExprKind::Member { object, name } = &callee.kind {
                let owner = infer_expr_receiver_hint(object, tree, symbols, destructured)?;
                return lookup_callable_return_type(
                    tree,
                    symbols,
                    destructured,
                    Some(&owner),
                    name,
                )
                .or(Some(owner));
            }
            None
        }
        ExprKind::Ident(name) => Some(name.clone()),
        ExprKind::Integer(_) => Some("Int".to_string()),
        ExprKind::Number { .. } => Some("Float".to_string()),
        ExprKind::Bool(_) => Some("Bool".to_string()),
        ExprKind::String { .. } => Some("String".to_string()),
        ExprKind::Duration(_) => Some("Duration".to_string()),
        ExprKind::TypedStructLiteral { type_name, .. } => Some(type_name.clone()),
        _ => None,
    }
}

fn find_symbol<'a>(symbols: &'a [CompletionSymbol], exact_name: &str) -> Option<&'a CompletionSymbol> {
    let mut best: Option<&'a CompletionSymbol> = None;
    for sym in symbols {
        if sym.name != exact_name {
            continue;
        }
        if sym.documentation.is_some() {
            return Some(sym);
        }
        if best.is_none() {
            best = Some(sym);
        }
    }
    best
}

fn find_any_member_symbol<'a>(
    symbols: &'a [CompletionSymbol],
    member: &str,
) -> Option<&'a CompletionSymbol> {
    let suffix = format!(".{member}");
    let mut best: Option<&'a CompletionSymbol> = None;
    for sym in symbols {
        if !sym.name.ends_with(&suffix) {
            continue;
        }
        // Prefer documented symbols (e.g. `Actor.pose` from `dialogue.hks` over generic fallback).
        if sym.documentation.is_some() {
            if best.is_none_or(|b| b.documentation.is_none()) {
                best = Some(sym);
            }
        } else if best.is_none() {
            best = Some(sym);
        }
    }
    best
}

fn format_decl_header(source: &str, start: usize, end: usize) -> String {
    let end = end.min(source.len()).max(start.min(source.len()));
    let start = start.min(end);
    source[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_associated_type_doc(
    source: &str,
    tokens: &[SyntaxToken],
    assoc_ident_span: Span,
) -> Option<String> {
    let idx = tokens.partition_point(|t| t.span.start < assoc_ident_span.start);
    let mut i = idx;
    while i > 0 {
        i -= 1;
        let tok = &tokens[i];
        if is_trivia(tok.kind) {
            continue;
        }
        if tok.kind == TokenKind::Ident
            && source.get(tok.span.start..tok.span.end) == Some("type")
        {
            return extract_doc_comment(source, tokens, tok.span.start);
        }
        break;
    }
    extract_doc_comment(source, tokens, assoc_ident_span.start)
}

fn lookup_self_associated_type_hover(
    tree: &SyntaxTree,
    byte_offset: usize,
    assoc_name: &str,
) -> Option<(String, Option<String>)> {
    let source = tree.source.as_ref();
    let ast = tree.ast.as_ref()?;
    for stmt in &ast.statements {
        match stmt {
            Stmt::Protocol {
                associated_types,
                associated_type_spans,
                span,
                ..
            } if span.start <= byte_offset && byte_offset <= span.end => {
                if let Some(idx) = associated_types.iter().position(|a| a == assoc_name) {
                    let assoc_span = associated_type_spans.get(idx).copied().unwrap_or(*span);
                    let doc = extract_associated_type_doc(source, &tree.tokens, assoc_span);
                    return Some((format!("type {assoc_name}"), doc));
                }
            }
            Stmt::Extend {
                protocol,
                methods,
                span,
                ..
            } if span.start <= byte_offset && byte_offset <= span.end => {
                for member in methods {
                    if let Stmt::TypeAlias {
                        name,
                        span: alias_span,
                        ty,
                        ..
                    } = member
                        && name == assoc_name
                    {
                        let sig = format_decl_header(source, alias_span.start, ty.span.end);
                        let doc = extract_doc_comment(source, &tree.tokens, alias_span.start);
                        return Some((sig, doc));
                    }
                }
                if let Some(proto_ty) = protocol
                    && let Some(proto_name) = type_expr_head_name(proto_ty)
                {
                    for other in &ast.statements {
                        if let Stmt::Protocol {
                            name,
                            associated_types,
                            associated_type_spans,
                            span: p_span,
                            ..
                        } = other
                            && name == &proto_name
                            && let Some(idx) =
                                associated_types.iter().position(|a| a == assoc_name)
                        {
                            let assoc_span =
                                associated_type_spans.get(idx).copied().unwrap_or(*p_span);
                            let doc =
                                extract_associated_type_doc(source, &tree.tokens, assoc_span);
                            return Some((format!("type {assoc_name}"), doc));
                        }
                    }
                    if crate::builtins::core_protocol_associated_types(&proto_name)
                        .iter()
                        .any(|a| a == assoc_name)
                    {
                        return Some((format!("type {assoc_name}"), None));
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn lookup_local_declaration(
    tree: &SyntaxTree,
    name: &str,
    cursor_offset: usize,
) -> Option<(String, Option<String>)> {
    let source = tree.source.as_ref();
    let ast = tree.ast.as_ref()?;
    for stmt in &ast.statements {
        if let Stmt::Protocol {
            associated_types,
            associated_type_spans,
            span,
            ..
        } = stmt
            && span.start <= cursor_offset
            && cursor_offset <= span.end
        {
            for (idx, assoc_span) in associated_type_spans.iter().enumerate() {
                if associated_types.get(idx).is_some_and(|a| a == name)
                    && assoc_span.start <= cursor_offset
                    && cursor_offset <= assoc_span.end
                {
                    let doc = extract_associated_type_doc(source, &tree.tokens, *assoc_span);
                    return Some((format!("type {name}"), doc));
                }
            }
        }
    }
    lookup_local_in_stmts(
        source,
        &tree.tokens,
        &ast.statements,
        name,
        cursor_offset,
        false,
    )
}

fn lookup_local_in_stmts(
    source: &str,
    tokens: &[SyntaxToken],
    stmts: &[Stmt],
    name: &str,
    cursor_offset: usize,
    in_extend: bool,
) -> Option<(String, Option<String>)> {
    // 1. Check enclosing function parameters, pattern bindings & nested statements first (innermost scope wins).
    if let Some((stmt, child)) = stmts
        .iter()
        .find_map(|stmt| crate::scope::child_scope_at(stmt, cursor_offset).map(|c| (stmt, c)))
    {
        match child {
            crate::scope::ChildScope::Block {
                stmts: inner,
                parameters,
                context_parameters,
                pattern_bindings,
            } => {
                let child_in_extend = matches!(stmt, Stmt::Extend { .. });
                if let Some(found) = lookup_local_in_stmts(
                    source,
                    tokens,
                    inner,
                    name,
                    cursor_offset,
                    child_in_extend,
                ) {
                    return Some(found);
                }
                if let Some(pb) = pattern_bindings.iter().rev().find(|pb| pb.name == name) {
                    let kw = if pb.mutable { "var" } else { "let" };
                    return Some((format!("{kw} {}", pb.name), None));
                }
                if let Some(param) = parameters.iter().find(|param| param.name == name) {
                    let sig = if let Some(ty) = &param.ty {
                        let end = param.default.as_ref().map_or(ty.span.end, |d| d.span.end);
                        format!(
                            "(parameter) {}: {}",
                            param.name,
                            format_decl_header(source, ty.span.start, end)
                        )
                    } else {
                        format!("(parameter) {}", param.name)
                    };
                    return Some((sig, None));
                }
                if let Some(param) = context_parameters.iter().find(|param| param.name == name) {
                    let sig = if let Some(ty) = &param.ty {
                        format!(
                            "(context parameter) {}: {}",
                            param.name,
                            format_decl_header(source, ty.span.start, ty.span.end)
                        )
                    } else {
                        format!("(context parameter) {}", param.name)
                    };
                    return Some((sig, None));
                }
            }
            crate::scope::ChildScope::PatternOnly(pattern_bindings) => {
                if let Some(pb) = pattern_bindings.iter().rev().find(|pb| pb.name == name) {
                    let kw = if pb.mutable { "var" } else { "let" };
                    return Some((format!("{kw} {}", pb.name), None));
                }
            }
        }
    }

    // 2. Check declarations at this scope level.
    for stmt in stmts {
        match stmt {
            Stmt::Function {
                name: fn_name,
                span,
                body,
                ..
            } if fn_name == name => {
                let sig = format_decl_header(source, span.start, body.span.start);
                let doc = extract_doc_comment(source, tokens, span.start);
                return Some((sig, doc));
            }
            Stmt::Global {
                name: g_name,
                span,
                value,
                ..
            } if g_name == name => {
                let end = value.as_ref().map_or(span.end, |v| v.span.start);
                let sig = format_decl_header(source, span.start, end);
                let doc = extract_doc_comment(source, tokens, span.start);
                return Some((sig, doc));
            }
            Stmt::Let {
                name: l_name,
                span,
                value,
                ..
            } if l_name == name && span.start <= cursor_offset && !value.span.range().contains(&cursor_offset) => {
                let line_end = source[span.start..]
                    .find('\n')
                    .map_or(span.end, |rel| (span.start + rel).min(span.end));
                let sig = format_decl_header(source, span.start, line_end);
                let doc = extract_doc_comment(source, tokens, span.start);
                return Some((sig, doc));
            }
            Stmt::LetTuple {
                pattern,
                span,
                value,
                ..
            } if span.start <= cursor_offset && !value.span.range().contains(&cursor_offset) => {
                let mut matched = false;
                pattern.for_each_binding(|bname, _, _| {
                    if bname == name {
                        matched = true;
                    }
                });
                if matched {
                    let line_end = source[span.start..]
                        .find('\n')
                        .map_or(span.end, |rel| (span.start + rel).min(span.end));
                    let sig = format_decl_header(source, span.start, line_end);
                    let doc = extract_doc_comment(source, tokens, span.start);
                    return Some((sig, doc));
                }
            }
            Stmt::Struct {
                name: s_name,
                span,
                ..
            } if s_name == name => {
                let header_end = source[span.start..span.end]
                    .find('{')
                    .map_or(span.end, |rel| span.start + rel);
                let sig = format_decl_header(source, span.start, header_end);
                let doc = extract_doc_comment(source, tokens, span.start);
                return Some((sig, doc));
            }
            Stmt::TypeAlias {
                name: t_name,
                span,
                ty,
                ..
            } if t_name == name
                && (!in_extend || (span.start <= cursor_offset && cursor_offset < ty.span.start)) =>
            {
                let sig = format_decl_header(source, span.start, ty.span.end);
                let doc = extract_doc_comment(source, tokens, span.start);
                return Some((sig, doc));
            }
            Stmt::Enum {
                name: e_name, span, ..
            } if e_name == name => {
                let header_end = source[span.start..span.end]
                    .find('{')
                    .map_or(span.end, |rel| span.start + rel);
                let sig = format_decl_header(source, span.start, header_end);
                let doc = extract_doc_comment(source, tokens, span.start);
                return Some((sig, doc));
            }
            Stmt::Protocol {
                name: p_name, span, ..
            } if p_name == name => {
                let header_end = source[span.start..span.end]
                    .find('{')
                    .map_or(span.end, |rel| span.start + rel);
                let sig = format_decl_header(source, span.start, header_end);
                let doc = extract_doc_comment(source, tokens, span.start);
                return Some((sig, doc));
            }
            _ => {}
        }
    }

    None
}

fn lookup_local_struct_field(
    tree: &SyntaxTree,
    struct_name: &str,
    field_name: &str,
) -> Option<(String, Option<String>)> {
    let ast = tree.ast.as_ref()?;
    let source = tree.source.as_ref();
    for stmt in &ast.statements {
        if let Stmt::Struct { name, ty, .. } = stmt
            && name == struct_name
            && let TypeExprKind::Record(fields) = &ty.kind
        {
            for field in fields {
                if field.name == field_name {
                    let end = field
                        .default
                        .as_ref()
                        .map_or(field.ty.span.end, |d| d.span.end);
                    let ty_text = format_decl_header(source, field.ty.span.start, end);
                    let ty_text = if ty_text.is_empty() {
                        "Any"
                    } else {
                        ty_text.as_str()
                    };
                    let doc = extract_doc_comment(source, &tree.tokens, field.span.start);
                    return Some((format!("{struct_name}.{field_name}: {ty_text}"), doc));
                }
            }
        }
    }
    None
}

fn lookup_call_argument_label_hover(
    tree: &SyntaxTree,
    source: &str,
    nt: &[&SyntaxToken],
    label_pos: usize,
    label_name: &str,
    bindings: &FileBindings,
    implicit_receiver: Option<&str>,
    symbols: &[CompletionSymbol],
) -> Option<HoverInfo> {
    // Walk backward from `label_pos` to find the enclosing call's `(`.
    let mut paren_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut open_paren_pos = None;
    let mut i = label_pos;
    while i > 0 {
        i -= 1;
        match nt[i].kind {
            TokenKind::CloseParen => paren_depth += 1,
            TokenKind::OpenParen => {
                if paren_depth == 0 && brace_depth == 0 && bracket_depth == 0 {
                    open_paren_pos = Some(i);
                    break;
                }
                paren_depth = paren_depth.saturating_sub(1);
            }
            TokenKind::CloseBrace => brace_depth += 1,
            TokenKind::OpenBrace => {
                if brace_depth == 0 {
                    return None;
                }
                brace_depth -= 1;
            }
            TokenKind::CloseBracket => bracket_depth += 1,
            TokenKind::OpenBracket => bracket_depth = bracket_depth.saturating_sub(1),
            _ => {}
        }
    }
    let open_pos = open_paren_pos?;
    // Skip optional generic `<...>` before `(`.
    let mut callee_pos = open_pos.checked_sub(1)?;
    if nt[callee_pos].kind == TokenKind::Gt {
        let mut d = 1usize;
        while callee_pos > 0 && d > 0 {
            callee_pos -= 1;
            match nt[callee_pos].kind {
                TokenKind::Gt => d += 1,
                TokenKind::Lt => d -= 1,
                _ => {}
            }
        }
        callee_pos = callee_pos.checked_sub(1)?;
    }
    if nt[callee_pos].kind != TokenKind::Ident {
        return None;
    }
    // Check we are not on an `@:attr(label: ...)` attribute call (or if we are, skip to attr).
    if callee_pos >= 2
        && nt[callee_pos - 1].kind == TokenKind::Colon
        && nt[callee_pos - 2].kind == TokenKind::At
    {
        return None;
    }
    let callee_name = &source[nt[callee_pos].span.start..nt[callee_pos].span.end];
    let label_span = nt[label_pos].span;

    // Check local AST functions & extend methods first.
    if let Some(ast) = &tree.ast {
        let is_member = callee_pos >= 1 && nt[callee_pos - 1].kind == TokenKind::Dot;
        for stmt in &ast.statements {
            match stmt {
                Stmt::Function {
                    name,
                    context_parameters,
                    parameters,
                    ..
                } if !is_member && name == callee_name => {
                    if let Some(p) = parameters.iter().find(|p| p.name == label_name) {
                        let sig = if let Some(ty) = &p.ty {
                            let end = p.default.as_ref().map_or(ty.span.end, |d| d.span.end);
                            format!("(parameter) {}: {}", p.name, format_decl_header(source, ty.span.start, end))
                        } else {
                            format!("(parameter) {}", p.name)
                        };
                        return Some(HoverInfo {
                            span: label_span,
                            signature: sig,
                            documentation: None,
                        });
                    }
                    if let Some(p) = context_parameters.iter().find(|p| p.name == label_name) {
                        let sig = if let Some(ty) = &p.ty {
                            format!(
                                "(context parameter) {}: {}",
                                p.name,
                                format_decl_header(source, ty.span.start, ty.span.end)
                            )
                        } else {
                            format!("(context parameter) {}", p.name)
                        };
                        return Some(HoverInfo {
                            span: label_span,
                            signature: sig,
                            documentation: None,
                        });
                    }
                }
                Stmt::Extend { methods, .. } if is_member => {
                    for m in methods {
                        if let Stmt::Function {
                            name,
                            context_parameters,
                            parameters,
                            ..
                        } = m
                            && name == callee_name
                        {
                            if let Some(p) = parameters
                                .iter()
                                .find(|p| p.name != "self" && p.name == label_name)
                            {
                                let sig = if let Some(ty) = &p.ty {
                                    let end = p.default.as_ref().map_or(ty.span.end, |d| d.span.end);
                                    format!("(parameter) {}: {}", p.name, format_decl_header(source, ty.span.start, end))
                                } else {
                                    format!("(parameter) {}", p.name)
                                };
                                return Some(HoverInfo {
                                    span: label_span,
                                    signature: sig,
                                    documentation: None,
                                });
                            }
                            if let Some(p) =
                                context_parameters.iter().find(|p| p.name == label_name)
                            {
                                let sig = if let Some(ty) = &p.ty {
                                    format!(
                                        "(context parameter) {}: {}",
                                        p.name,
                                        format_decl_header(source, ty.span.start, ty.span.end)
                                    )
                                } else {
                                    format!("(context parameter) {}", p.name)
                                };
                                return Some(HoverInfo {
                                    span: label_span,
                                    signature: sig,
                                    documentation: None,
                                });
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // Fallback to `CompletionSymbol::detail` signature strings.
    let mut candidate_details: Vec<&str> = Vec::new();
    let is_member = callee_pos >= 1 && nt[callee_pos - 1].kind == TokenKind::Dot;
    if is_member {
        if callee_pos >= 2 && nt[callee_pos - 2].kind == TokenKind::Ident {
            let recv = &source[nt[callee_pos - 2].span.start..nt[callee_pos - 2].span.end];
            if let Some(mod_name) = bindings.module_aliases.get(recv) {
                let q = format!("{mod_name}.{callee_name}");
                if let Some(sym) = find_symbol(symbols, &q) {
                    candidate_details.push(&sym.detail);
                }
            }
            if let Some(hint) = bindings.receiver_hints.get(recv) {
                let q = format!("{hint}.{callee_name}");
                if let Some(sym) = find_symbol(symbols, &q) {
                    candidate_details.push(&sym.detail);
                }
            }
            let direct = format!("{recv}.{callee_name}");
            if let Some(sym) = find_symbol(symbols, &direct) {
                candidate_details.push(&sym.detail);
            }
        }
        if let Some(sym) = find_any_member_symbol(symbols, callee_name) {
            candidate_details.push(&sym.detail);
        }
    } else {
        if let Some(target_mod) = bindings.imported_members.get(callee_name) {
            let q = format!("{target_mod}.{callee_name}");
            if let Some(sym) = find_symbol(symbols, &q) {
                candidate_details.push(&sym.detail);
            }
        }
        if let Some(recv_ty) = implicit_receiver {
            let q = format!("{recv_ty}.{callee_name}");
            if let Some(sym) = find_symbol(symbols, &q) {
                candidate_details.push(&sym.detail);
            }
        }
        if let Some(sym) = find_symbol(symbols, callee_name) {
            candidate_details.push(&sym.detail);
        }
    }

    for detail in candidate_details {
        if let Some(param_desc) = crate::completion::extract_param_display_from_detail(detail, label_name) {
            return Some(HoverInfo {
                span: label_span,
                signature: format!("(parameter) {param_desc}"),
                documentation: None,
            });
        }
    }
    None
}

fn lookup_local_extend_method(
    tree: &SyntaxTree,
    receiver_hint: Option<&str>,
    method_name: &str,
) -> Option<(String, Option<String>)> {
    let source = tree.source.as_ref();
    let ast = tree.ast.as_ref()?;
    let mut fallback: Option<(String, Option<String>)> = None;

    for stmt in &ast.statements {
        let Stmt::Extend {
            target, methods, ..
        } = stmt
        else {
            continue;
        };
        let target_name = type_expr_head_name(target);
        for m in methods {
            let (sig, doc) = match m {
                Stmt::Function {
                    name, span, body, ..
                } if name == method_name => (
                    format_decl_header(source, span.start, body.span.start),
                    extract_doc_comment(source, &tree.tokens, span.start),
                ),
                Stmt::Property {
                    name, ty, span, ..
                } if name == method_name => (
                    format!(
                        "var {name}: {}",
                        format_decl_header(source, ty.span.start, ty.span.end)
                    ),
                    extract_doc_comment(source, &tree.tokens, span.start),
                ),
                _ => continue,
            };
            if receiver_hint.is_some() && target_name.as_deref() == receiver_hint {
                return Some((sig, doc));
            }
            if fallback.is_none() {
                fallback = Some((sig, doc));
            }
        }
    }
    fallback
}

/// Computes hover signature & documentation at `byte_offset` inside an already-parsed `.hks`
/// [`SyntaxTree`], combining local declarations, cross-module project exports, and stdlib/host
/// symbols.
pub fn hover_in_tree(
    tree: &SyntaxTree,
    byte_offset: usize,
    symbols: &[CompletionSymbol],
    current_module: Option<&str>,
) -> Option<HoverInfo> {
    let source = tree.source.as_ref();
    if byte_offset > source.len() || !source.is_char_boundary(byte_offset) {
        return None;
    }

    if let Some((literal_span, interp)) = crate::strings::interpolation_at(tree, byte_offset) {
        let virtual_src =
            crate::strings::virtual_source_for_interpolation(source, literal_span, interp);
        let virtual_tree = SyntaxTree::parse(virtual_src);
        return hover_in_tree(&virtual_tree, byte_offset, symbols, current_module);
    }

    // Do not hover inside comments, strings, or whitespace.
    let raw_idx = tree
        .tokens
        .partition_point(|t| t.span.end <= byte_offset);
    if let Some(tok) = tree.tokens.get(raw_idx)
        && byte_offset >= tok.span.start
        && byte_offset < tok.span.end
        && matches!(
            tok.kind,
            TokenKind::LineComment { .. }
                | TokenKind::BlockComment { .. }
                | TokenKind::Literal { .. }
                | TokenKind::Whitespace
                | TokenKind::NewLine
        )
    {
        return None;
    }

    let mut nt: Vec<&SyntaxToken> = Vec::with_capacity(tree.tokens.len() / 2 + 4);
    for tok in &tree.tokens {
        if !is_trivia(tok.kind) && tok.span.start < tok.span.end && tok.span.end <= source.len() {
            nt.push(tok);
        }
    }
    if nt.is_empty() {
        return None;
    }

    // Locate the non-trivia token under `byte_offset` (strictly covering the character).
    let mut target_pos: Option<usize> = None;
    let idx = nt.partition_point(|t| t.span.end < byte_offset);
    for cand in [idx, idx.saturating_add(1)] {
        let Some(tok) = nt.get(cand) else {
            continue;
        };
        if byte_offset < tok.span.start || byte_offset > tok.span.end {
            continue;
        }
        if matches!(tok.kind, TokenKind::Ident | TokenKind::At | TokenKind::Colon) {
            target_pos = Some(cand);
            break;
        }
    }
    let pos = target_pos?;

    // 0. `@:attr` built-in attribute hover.
    let attr_ident_pos = match nt[pos].kind {
        TokenKind::At
            if pos + 2 < nt.len()
                && nt[pos + 1].kind == TokenKind::Colon
                && nt[pos + 2].kind == TokenKind::Ident
                && nt[pos].span.end == nt[pos + 1].span.start
                && nt[pos + 1].span.end == nt[pos + 2].span.start =>
        {
            Some(pos + 2)
        }
        TokenKind::Colon
            if pos >= 1
                && pos + 1 < nt.len()
                && nt[pos - 1].kind == TokenKind::At
                && nt[pos + 1].kind == TokenKind::Ident
                && nt[pos - 1].span.end == nt[pos].span.start
                && nt[pos].span.end == nt[pos + 1].span.start =>
        {
            Some(pos + 1)
        }
        TokenKind::Ident
            if pos >= 2
                && nt[pos - 1].kind == TokenKind::Colon
                && nt[pos - 2].kind == TokenKind::At
                && nt[pos - 2].span.end == nt[pos - 1].span.start
                && nt[pos - 1].span.end == nt[pos].span.start =>
        {
            Some(pos)
        }
        _ => None,
    };
    if let Some(ident_pos) = attr_ident_pos {
        let attr_name = &source[nt[ident_pos].span.start..nt[ident_pos].span.end];
        let attr_span = Span {
            start: nt[ident_pos - 2].span.start,
            end: nt[ident_pos].span.end,
        };
        if let Some(spec) = hiraku_script::BuiltinAttributeRegistry::lookup(attr_name) {
            let class_desc = match spec.class {
                hiraku_script::AttributeClass::LanguageSemantic => "language-semantic attribute",
                hiraku_script::AttributeClass::Authoring => "authoring/UI metadata attribute",
            };
            let doc = format!(
                "{}\n\nTargets: {} ({class_desc}).",
                spec.summary,
                spec.targets.describe()
            );
            return Some(HoverInfo {
                span: attr_span,
                signature: spec.signature.to_string(),
                documentation: Some(doc),
            });
        }
        return None;
    }

    // 1. `@module.path` reference (stops before `.func()` calls).
    if let Some((_, _, span, raw_ref)) = at_module_chain_at(source, &nt, pos) {
        let resolved = resolve_module_ref(current_module, &raw_ref);
        let mod_marker = format!("{resolved}.__module__");
        let doc = find_symbol(symbols, &mod_marker).and_then(|s| s.documentation.clone());
        let signature = if resolved.is_empty() || resolved == raw_ref {
            format!("module @{raw_ref}")
        } else {
            format!("module @{raw_ref} ({resolved})")
        };
        return Some(HoverInfo {
            span,
            signature,
            documentation: doc,
        });
    }

    let tok = nt[pos];
    if tok.kind != TokenKind::Ident {
        return None;
    }
    let name = &source[tok.span.start..tok.span.end];
    if HOVER_IGNORED_KEYWORDS.contains(&name) {
        return None;
    }

    let bindings = collect_file_bindings(source, &nt, tree, current_module, symbols, byte_offset);
    let implicit_receiver = enclosing_implicit_receiver_type(tree, &nt, byte_offset, symbols);

    // 1b. Call argument label hover: `foo(label: expr)` or `obj.bar(a, label: expr)`.
    if pos >= 1
        && pos + 1 < nt.len()
        && matches!(nt[pos - 1].kind, TokenKind::OpenParen | TokenKind::Comma)
        && nt[pos + 1].kind == TokenKind::Colon
        && let Some(info) = lookup_call_argument_label_hover(
            tree,
            source,
            &nt,
            pos,
            name,
            &bindings,
            implicit_receiver.as_deref(),
            symbols,
        )
    {
        return Some(info);
    }

    // 2. Destructuring import member: `let .{ name } = @mod` or `= alias`.
    if let Some(target_mod) =
        find_destructuring_import_module(source, &nt, pos, &bindings.module_aliases, current_module)
    {
        let qualified = format!("{target_mod}.{name}");
        if let Some(sym) = find_symbol(symbols, &qualified) {
            return Some(HoverInfo {
                span: tok.span,
                signature: sym.detail.clone(),
                documentation: sym.documentation.clone(),
            });
        }
    }

    // 3. Member access (`.member` — `@mod.func()`, `alias.func()`, `profile.read()`, `hero.pose()`, etc.).
    let prev_is_dot = pos
        .checked_sub(1)
        .is_some_and(|p| nt[p].kind == TokenKind::Dot);
    if prev_is_dot {
        let dot_pos = pos - 1;
        // 3a. Direct module member call: `@common.function()`
        if dot_pos >= 1
            && let Some((_, _, _, raw_mod)) = at_module_chain_at(source, &nt, dot_pos - 1)
        {
            let resolved_mod = resolve_module_ref(current_module, &raw_mod);
            let qualified = format!("{resolved_mod}.{name}");
            if let Some(sym) = find_symbol(symbols, &qualified) {
                return Some(HoverInfo {
                    span: tok.span,
                    signature: sym.detail.clone(),
                    documentation: sym.documentation.clone(),
                });
            }
        }

        // 3b. Direct `ident.member` (module alias, namespace like `profile.read` / `story.goto`,
        //     or typed/inferred local variable like `hero.pose`).
        if let Some(recv_tok) = dot_pos.checked_sub(1).map(|p| nt[p])
            && recv_tok.kind == TokenKind::Ident
        {
            let recv = &source[recv_tok.span.start..recv_tok.span.end];
            if recv == "Self"
                && let Some((sig, doc)) = lookup_self_associated_type_hover(tree, byte_offset, name)
            {
                return Some(HoverInfo {
                    span: tok.span,
                    signature: sig,
                    documentation: doc,
                });
            }
            if recv == "self"
                && let Some(recv_ty) = &implicit_receiver
            {
                let qualified = format!("{recv_ty}.{name}");
                if let Some(sym) = find_symbol(symbols, &qualified) {
                    return Some(HoverInfo {
                        span: tok.span,
                        signature: sym.detail.clone(),
                        documentation: sym.documentation.clone(),
                    });
                }
                if let Some((sig, doc)) = lookup_local_extend_method(tree, Some(recv_ty), name) {
                    return Some(HoverInfo {
                        span: tok.span,
                        signature: sig,
                        documentation: doc,
                    });
                }
            }
            if let Some(target_mod) = bindings.module_aliases.get(recv) {
                let qualified = format!("{target_mod}.{name}");
                if let Some(sym) = find_symbol(symbols, &qualified) {
                    return Some(HoverInfo {
                        span: tok.span,
                        signature: sym.detail.clone(),
                        documentation: sym.documentation.clone(),
                    });
                }
            }
            let direct = format!("{recv}.{name}");
            if let Some(sym) = find_symbol(symbols, &direct) {
                return Some(HoverInfo {
                    span: tok.span,
                    signature: sym.detail.clone(),
                    documentation: sym.documentation.clone(),
                });
            }
            if let Some(hint) = bindings.receiver_hints.get(recv) {
                let hinted = format!("{hint}.{name}");
                if let Some(sym) = find_symbol(symbols, &hinted) {
                    return Some(HoverInfo {
                        span: tok.span,
                        signature: sym.detail.clone(),
                        documentation: sym.documentation.clone(),
                    });
                }
                if let Some((sig, doc)) = lookup_local_extend_method(tree, Some(hint), name) {
                    return Some(HoverInfo {
                        span: tok.span,
                        signature: sig,
                        documentation: doc,
                    });
                }
                if let Some((sig, doc)) = lookup_local_struct_field(tree, hint, name) {
                    return Some(HoverInfo {
                        span: tok.span,
                        signature: sig,
                        documentation: doc,
                    });
                }
            }
        }

        // 3c. Generic access/call chain receiver: `char("hero").at(.center).pose("smile")`,
        //     `makeHero().stats().hp`, `audio.bgm("x").volume(0.8)`, etc.
        if let Some(steps) = extract_access_chain(tree, &nt, dot_pos)
            && !steps.is_empty()
            && let Some(resolved) = resolve_chain_receiver(
                tree,
                &steps,
                byte_offset,
                &bindings.module_aliases,
                &bindings.imported_members,
                implicit_receiver.as_deref(),
                symbols,
            )
            && let ResolvedReceiver::Type(recv) | ResolvedReceiver::Namespace(recv) = resolved
        {
            let qualified = format!("{recv}.{name}");
            if let Some(sym) = find_symbol(symbols, &qualified) {
                return Some(HoverInfo {
                    span: tok.span,
                    signature: sym.detail.clone(),
                    documentation: sym.documentation.clone(),
                });
            }
            if let Some((sig, doc)) = lookup_local_extend_method(tree, Some(&recv), name) {
                return Some(HoverInfo {
                    span: tok.span,
                    signature: sig,
                    documentation: doc,
                });
            }
            if let Some((sig, doc)) = lookup_local_struct_field(tree, &recv, name) {
                return Some(HoverInfo {
                    span: tok.span,
                    signature: sig,
                    documentation: doc,
                });
            }
        }

        // 3d. Local `extend` method or documented member symbol fallback.
        if let Some((sig, doc)) = lookup_local_extend_method(tree, None, name) {
            return Some(HoverInfo {
                span: tok.span,
                signature: sig,
                documentation: doc,
            });
        }
        if let Some(sym) = find_any_member_symbol(symbols, name) {
            return Some(HoverInfo {
                span: tok.span,
                signature: sym.detail.clone(),
                documentation: sym.documentation.clone(),
            });
        }
        return None;
    }

    // 4. Module alias identifier (`let m = @common; m.foo()`).
    if let Some(target_mod) = bindings.module_aliases.get(name) {
        let mod_marker = format!("{target_mod}.__module__");
        let doc = find_symbol(symbols, &mod_marker).and_then(|s| s.documentation.clone());
        return Some(HoverInfo {
            span: tok.span,
            signature: format!("let {name} = @{target_mod}"),
            documentation: doc,
        });
    }

    // 5. Destructured import identifier used in body (`let .{ helper } = @common; helper()`).
    if let Some(target_mod) = bindings.imported_members.get(name) {
        let qualified = format!("{target_mod}.{name}");
        if let Some(sym) = find_symbol(symbols, &qualified) {
            return Some(HoverInfo {
                span: tok.span,
                signature: sym.detail.clone(),
                documentation: sym.documentation.clone(),
            });
        }
    }

    // 6. Local declaration in the open document (with live `///` / `/** */` extraction
    //    and flow-sensitive smart-cast type narrowing).
    if let Some((mut signature, mut documentation)) =
        lookup_local_declaration(tree, name, byte_offset)
    {
        if (signature == format!("let {name}") || signature == format!("var {name}"))
            && let Some(resolved_ty) = bindings.resolved_types.get(name)
        {
            signature = format!("{signature}: {resolved_ty}");
        }
        if let Some(sc) = bindings.smart_casts.get(name)
            && (signature.starts_with("(parameter) ")
                || signature.starts_with("let ")
                || signature.starts_with("var ")
                || signature.starts_with("global let "))
        {
            signature = if sc.is_parameter {
                format!("(parameter) {name}: {}", sc.display)
            } else if sc.mutable {
                format!("var {name}: {}", sc.display)
            } else {
                format!("let {name}: {}", sc.display)
            };
            if let Some(orig) = &sc.original_display
                && orig != &sc.display
            {
                let note = format!("Smart cast from `{orig}`");
                documentation = Some(match documentation {
                    Some(existing) if !existing.is_empty() => format!("{note}\n\n{existing}"),
                    _ => note,
                });
            }
        }
        return Some(HoverInfo {
            span: tok.span,
            signature,
            documentation,
        });
    }

    // 6b. Implicit receiver member inside a receiver lambda (e.g. `option` inside `choice { ... }`).
    if let Some(recv_ty) = &implicit_receiver {
        if name == "self" {
            return Some(HoverInfo {
                span: tok.span,
                signature: format!("self: {recv_ty}"),
                documentation: None,
            });
        }
        let qualified = format!("{recv_ty}.{name}");
        if let Some(sym) = find_symbol(symbols, &qualified) {
            return Some(HoverInfo {
                span: tok.span,
                signature: sym.detail.clone(),
                documentation: sym.documentation.clone(),
            });
        }
        if let Some((sig, doc)) = lookup_local_extend_method(tree, Some(recv_ty), name) {
            return Some(HoverInfo {
                span: tok.span,
                signature: sig,
                documentation: doc,
            });
        }
    }

    // 7. Global / stdlib / host symbol (e.g. `char`, `say`, `screen`, `panic`, `Actor`, `bg`, `wait`).
    if let Some(sym) = find_symbol(symbols, name) {
        return Some(HoverInfo {
            span: tok.span,
            signature: sym.detail.clone(),
            documentation: sym.documentation.clone(),
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DocumentKind, LanguageService, completion};

    #[test]
    fn extracts_triple_slash_and_jsdoc_block_comments_and_skips_attributes() {
        let src = "\
//! Module overview line 1.
//! Module overview line 2.

// Ordinary comment (ignored)
fn undocumented() {}

/// Admission token.
@:mustUse
global struct Ticket { id: Int }

/// First line of doc.
///
/// Second paragraph.
@:trackCaller
fn with_line_doc(msg: String) -> Never { panic(msg) }

/**
 * Computes a greeting for `name`.
 *
 * Returns a formatted string.
 */
@:inline
global fn greet(name: String) -> String { name }

/// Detached doc separated by blank line (ignored).

fn detached() {}
";
        let tree = SyntaxTree::parse(src);
        assert_eq!(
            extract_module_doc(src, &tree.tokens).as_deref(),
            Some("Module overview line 1.\nModule overview line 2.")
        );

        let ast = tree.ast.as_ref().expect("valid AST");
        let doc_of = |target: &str| {
            let span = ast
                .statements
                .iter()
                .find_map(|s| match s {
                    Stmt::Function { name, span, .. } | Stmt::Struct { name, span, .. }
                        if name == target =>
                    {
                        Some(*span)
                    }
                    _ => None,
                })
                .expect("fn exists");
            extract_doc_comment(src, &tree.tokens, span.start)
        };

        assert_eq!(doc_of("Ticket").as_deref(), Some("Admission token."));
        assert_eq!(doc_of("undocumented"), None);
        assert_eq!(
            doc_of("with_line_doc").as_deref(),
            Some("First line of doc.\n\nSecond paragraph.")
        );
        assert_eq!(
            doc_of("greet").as_deref(),
            Some("Computes a greeting for `name`.\n\nReturns a formatted string.")
        );
        assert_eq!(doc_of("detached"), None);
    }

    #[test]
    fn core_stdlib_symbols_automatically_extract_docs_from_core_hks() {
        let syms = completion::core_stdlib_symbols();
        let panic_sym = syms
            .iter()
            .find(|s| s.name == "panic")
            .expect("panic extracted from core.hks");
        assert!(panic_sym.detail.contains("fn panic(message: String) -> Never"));
        assert!(
            panic_sym
                .documentation
                .as_deref()
                .is_some_and(|d| d.contains("Aborts script execution"))
        );

        let to_int = syms
            .iter()
            .find(|s| s.name == "Float.toInt")
            .expect("Float.toInt extracted from core.hks");
        assert!(to_int.detail.contains("fn toInt(self) -> Int"));
        assert!(
            to_int
                .documentation
                .as_deref()
                .is_some_and(|d| d.contains("Truncates"))
        );
    }

    #[test]
    fn hover_resolves_local_cross_module_at_call_and_fluent_methods() {
        let mut svc = LanguageService::new();
        let mut host = completion::core_stdlib_symbols();
        host.extend(completion::exported_symbols_for_module(
            None,
            "\
/// Returns a reusable Actor handle.
global fn char(name: String) -> Actor { Actor.{} }
extend Actor {
    /// Selects a pose variant.
    global fn pose(self, value: String) -> ActorBuilder { self }
}
",
        ));
        svc.set_host_symbols(host);

        svc.set_project_module_source(
            "scripts/common.hks",
            Some("scripts.common"),
            "\
//! Shared helper utilities.

/**
 * Transitions smoothly to the next scene.
 */
global fn fadeNext(ms: Int) -> Unit {}
",
        );

        let main_src = "\
/// Greets the player locally.
fn localGreet(who: String) -> Unit {
    char(\"hero\").pose(\"smile\")
    @common.fadeNext(300)
    let x: Float = 3.5
    x.toInt()
    panic(\"boom\")
}
localGreet(\"world\")
";
        svc.update_for_editor(
            "scripts/scene.hks",
            DocumentKind::Hks,
            Some("scripts.scene"),
            main_src,
        );

        // 1. Local function hover
        let local_call = main_src.rfind("localGreet").unwrap() + 2;
        let h_local = svc
            .hover("scripts/scene.hks", local_call)
            .expect("local fn hover");
        assert!(h_local.signature.contains("fn localGreet(who: String)"));
        assert_eq!(
            h_local.documentation.as_deref(),
            Some("Greets the player locally.")
        );

        // 2. `@common` module hover vs `.fadeNext()` function hover
        let mod_off = main_src.find("@common.fadeNext").unwrap() + 2;
        let h_mod = svc.hover("scripts/scene.hks", mod_off).expect("module hover");
        assert!(h_mod.signature.contains("@common"));
        assert_eq!(
            h_mod.documentation.as_deref(),
            Some("Shared helper utilities.")
        );

        let fn_off = main_src.find("fadeNext").unwrap() + 2;
        let h_fn = svc
            .hover("scripts/scene.hks", fn_off)
            .expect("@common.fadeNext hover");
        assert!(h_fn.signature.contains("fn fadeNext(ms: Int)"));
        assert_eq!(
            h_fn.documentation.as_deref(),
            Some("Transitions smoothly to the next scene.")
        );

        // 3. Fluent method `char("hero").pose("smile")`
        let pose_off = main_src.find("pose").unwrap() + 1;
        let h_pose = svc
            .hover("scripts/scene.hks", pose_off)
            .expect("fluent .pose hover");
        assert!(h_pose.signature.contains("fn pose(self, value: String)"));
        assert_eq!(
            h_pose.documentation.as_deref(),
            Some("Selects a pose variant.")
        );

        // 4. Typed primitive method `x.toInt()` from `core.hks`
        let to_int_off = main_src.find("toInt").unwrap() + 1;
        let h_to_int = svc
            .hover("scripts/scene.hks", to_int_off)
            .expect("Float.toInt hover");
        assert!(h_to_int.signature.contains("fn toInt(self) -> Int"));
        assert!(
            h_to_int
                .documentation
                .as_deref()
                .is_some_and(|d| d.contains("Truncates"))
        );

        // 5. Core stdlib free function `panic`
        let panic_off = main_src.find("panic").unwrap() + 1;
        let h_panic = svc
            .hover("scripts/scene.hks", panic_off)
            .expect("panic hover");
        assert!(h_panic.signature.contains("fn panic(message: String)"));
        assert!(
            h_panic
                .documentation
                .as_deref()
                .is_some_and(|d| d.contains("Aborts script execution"))
        );
    }

    #[test]
    fn hovers_associated_types_on_protocol_decl_extend_binding_and_self_projections() {
        let mut svc = LanguageService::new();
        let src = concat!(
            "enum Error { failed }\n",
            "protocol Fallible {\n",
            "    /// Associated error payload.\n",
            "    type Error\n",
            "    fn run(self, fallback: Error) -> Self.Error\n",
            "}\n",
            "struct Worker {}\n",
            "extend Worker: Fallible {\n",
            "    /// Concrete error binding.\n",
            "    type Error = Error\n",
            "    fn run(self, fallback: Error) -> Self.Error {\n",
            "        let local: Self.Error = fallback\n",
            "        local\n",
            "    }\n",
            "}\n",
        );
        svc.update_for_editor("scripts/worker.hks", DocumentKind::Hks, Some("worker"), src);

        // 1. `type Error` inside `protocol Fallible`
        let proto_decl_off = src.find("type Error\n").unwrap() + "type ".len() + 1;
        let h_proto_decl = svc
            .hover("scripts/worker.hks", proto_decl_off)
            .expect("hover on protocol `type Error`");
        assert_eq!(h_proto_decl.signature, "type Error");
        assert_eq!(
            h_proto_decl.documentation.as_deref(),
            Some("Associated error payload.")
        );

        // 2. `Self.Error` inside `protocol Fallible`
        let proto_proj_off = src.find("Self.Error\n").unwrap() + "Self.".len() + 1;
        let h_proto_proj = svc
            .hover("scripts/worker.hks", proto_proj_off)
            .expect("hover on protocol `Self.Error`");
        assert_eq!(h_proto_proj.signature, "type Error");
        assert_eq!(
            h_proto_proj.documentation.as_deref(),
            Some("Associated error payload.")
        );

        // 3. `type Error = Error` LHS vs RHS inside `extend Worker: Fallible`
        let bind_pos = src.find("type Error = Error").unwrap();
        let h_bind_lhs = svc
            .hover("scripts/worker.hks", bind_pos + "type ".len() + 1)
            .expect("hover on extend `type Error` LHS");
        assert_eq!(h_bind_lhs.signature, "type Error = Error");
        assert_eq!(
            h_bind_lhs.documentation.as_deref(),
            Some("Concrete error binding.")
        );

        let h_bind_rhs = svc
            .hover("scripts/worker.hks", bind_pos + "type Error = ".len() + 1)
            .expect("hover on extend `type Error = Error` RHS");
        assert!(
            h_bind_rhs.signature.contains("enum Error"),
            "RHS bare `Error` must resolve to outer `enum Error`, got: {h_bind_rhs:?}"
        );

        // 4. `Self.Error` in `extend` signature and body
        let ext_sig_proj = src.find("Self.Error {").unwrap() + "Self.".len() + 1;
        let h_ext_sig = svc
            .hover("scripts/worker.hks", ext_sig_proj)
            .expect("hover on extend signature `Self.Error`");
        assert_eq!(h_ext_sig.signature, "type Error = Error");

        let ext_body_proj = src.find("Self.Error =").unwrap() + "Self.".len() + 1;
        let h_ext_body = svc
            .hover("scripts/worker.hks", ext_body_proj)
            .expect("hover on extend body `Self.Error`");
        assert_eq!(h_ext_body.signature, "type Error = Error");
    }

    #[test]
    fn hover_reflects_smart_cast_narrowing_in_if_when_else_and_var_reassignment() {
        let mut svc = LanguageService::new();
        let src = concat!(
            "/// Melee weapon.\n",
            "struct Sword {\n",
            "    /// Base attack rating.\n",
            "    attack: Int,\n",
            "}\n",
            "/// Defensive gear.\n",
            "struct Shield {\n",
            "    /// Base armor value.\n",
            "    defense: Int,\n",
            "}\n",
            "extend Sword {\n",
            "    /// Swings the sword.\n",
            "    fn slash(self) -> Int { self.attack }\n",
            "}\n",
            "fn eval(gear: Sword | Shield) -> Int {\n",
            "    if gear is Sword {\n",
            "        let dmg = gear.attack\n",
            "        return gear.slash() + dmg\n",
            "    }\n",
            "    let rem = gear.defense\n",
            "    rem\n",
            "}\n",
            "fn matchGear(item: Sword | Shield) -> Int {\n",
            "    when (item) {\n",
            "        is Sword -> item.slash(),\n",
            "        else -> item.defense,\n",
            "    }\n",
            "}\n",
            "fn mutableReset(seed: Sword | Shield) {\n",
            "    var cur: Sword | Shield = seed\n",
            "    if cur is Sword {\n",
            "        let before = cur\n",
            "        cur = seed\n",
            "        let after = cur\n",
            "    }\n",
            "}\n",
        );
        svc.update_for_editor("scripts/gear.hks", DocumentKind::Hks, Some("gear"), src);

        // 1. Hovering `is` keyword returns None, while hovering `Sword` in `is Sword` shows `struct Sword` + doc.
        let is_kw = src.find("is Sword").unwrap() + 1;
        assert!(svc.hover("scripts/gear.hks", is_kw).is_none());
        let is_ty = src.find("is Sword").unwrap() + "is ".len() + 2;
        let h_ty = svc.hover("scripts/gear.hks", is_ty).expect("hover on Sword after is");
        assert_eq!(h_ty.signature, "struct Sword");
        assert_eq!(h_ty.documentation.as_deref(), Some("Melee weapon."));

        // 2. LHS of `if gear is Sword`: `gear` is not narrowed yet (`Sword | Shield`).
        let cond_gear = src.find("if gear is Sword").unwrap() + "if ".len() + 1;
        let h_cond = svc.hover("scripts/gear.hks", cond_gear).expect("hover on condition gear");
        assert_eq!(h_cond.signature, "(parameter) gear: Sword | Shield");

        // 3. Inside `if gear is Sword { ... }`: `gear` narrows to `Sword`, `.attack` & `.slash()` resolve on `Sword`.
        let inner_gear = src.find("gear.attack").unwrap() + 1;
        let h_inner_gear = svc.hover("scripts/gear.hks", inner_gear).expect("hover on narrowed gear");
        assert_eq!(h_inner_gear.signature, "(parameter) gear: Sword");
        assert_eq!(
            h_inner_gear.documentation.as_deref(),
            Some("Smart cast from `Sword | Shield`")
        );

        let attack_off = src.find("gear.attack").unwrap() + "gear.".len() + 2;
        let h_attack = svc.hover("scripts/gear.hks", attack_off).expect("hover on gear.attack");
        assert_eq!(h_attack.signature, "Sword.attack: Int");
        assert_eq!(h_attack.documentation.as_deref(), Some("Base attack rating."));

        let slash_off = src.find("gear.slash()").unwrap() + "gear.".len() + 2;
        let h_slash = svc.hover("scripts/gear.hks", slash_off).expect("hover on gear.slash");
        assert!(h_slash.signature.contains("fn slash(self) -> Int"));
        assert_eq!(h_slash.documentation.as_deref(), Some("Swings the sword."));

        // 4. After early-return `if gear is Sword { return ... }`: `gear` narrows to `Shield`!
        let post_gear = src.find("gear.defense").unwrap() + 1;
        let h_post_gear = svc.hover("scripts/gear.hks", post_gear).expect("hover after early return");
        assert_eq!(h_post_gear.signature, "(parameter) gear: Shield");

        // 5. Inside `when (item)`: `is Sword ->` narrows `item` to `Sword`, `else ->` narrows `item` to `Shield`.
        let when_sword_item = src.find("item.slash()").unwrap() + 1;
        let h_when_sword = svc
            .hover("scripts/gear.hks", when_sword_item)
            .expect("hover in when `is Sword`");
        assert_eq!(h_when_sword.signature, "(parameter) item: Sword");

        let when_else_item = src.find("item.defense").unwrap() + 1;
        let h_when_else = svc
            .hover("scripts/gear.hks", when_else_item)
            .expect("hover in when `else`");
        assert_eq!(h_when_else.signature, "(parameter) item: Shield");

        let when_else_def = src.find("item.defense").unwrap() + "item.".len() + 2;
        let h_def = svc
            .hover("scripts/gear.hks", when_else_def)
            .expect("hover on item.defense in when else");
        assert_eq!(h_def.signature, "Shield.defense: Int");
        assert_eq!(h_def.documentation.as_deref(), Some("Base armor value."));

        // 6. Mutable `var cur` narrows before reassignment and resets after `cur = seed`.
        let before_cur = src.find("= cur\n        cur = seed").unwrap() + 3;
        let h_before = svc.hover("scripts/gear.hks", before_cur).expect("hover before var assign");
        assert_eq!(h_before.signature, "var cur: Sword");

        let after_cur = src.find("let after = cur").unwrap() + "let after = ".len() + 1;
        let h_after = svc.hover("scripts/gear.hks", after_cur).expect("hover after var assign");
        assert!(
            h_after.signature.contains("Sword | Shield"),
            "expected reset union type after reassignment, got: {h_after:?}"
        );
    }

    #[test]
    fn hovers_attributes_default_params_struct_field_defaults_call_labels_and_tight_parens() {
        let src = "\
/// Documented with tight attribute call.
@:label(\"Card\")
struct CardSpec {
    /// Default opacity.
    @:range(0.0, 1.0, step: 0.05)
    opacity: Float = 0.85,
}

fn fade(@:range(0ms, 5s) duration: Duration = 250ms, alpha: Float = 1.0) -> Float {
    let local = duration
    alpha
}

let c = CardSpec.{}
let op = c.opacity
let res = fade(duration: 500ms, alpha: 0.5)
";
        let tree = SyntaxTree::parse(src);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);

        // 1. Doc extraction across tight `@:label("Card")` succeeds; spaced `@:label ("Card")` stops!
        let struct_pos = src.find("struct CardSpec").unwrap();
        assert_eq!(
            extract_doc_comment(src, &tree.tokens, struct_pos).as_deref(),
            Some("Documented with tight attribute call.")
        );
        let spaced_src = "/// Should not cross spaced paren.\n@:label (\"Card\")\nstruct Bad { x: Int }\n";
        let spaced_tree = SyntaxTree::parse(spaced_src);
        let bad_struct_pos = spaced_src.find("struct Bad").unwrap();
        assert_eq!(
            extract_doc_comment(spaced_src, &spaced_tree.tokens, bad_struct_pos),
            None,
            "extract_doc_comment must require tight `(` on `@:attr(...)`"
        );

        // 2. Hover on `@:range` built-in attribute
        let range_off = src.find("@:range(0.0").unwrap() + 3;
        let h_range = hover_in_tree(&tree, range_off, &[], None).expect("hover on @:range");
        assert!(h_range.signature.starts_with("@:range("), "{h_range:?}");
        assert!(
            h_range
                .documentation
                .as_deref()
                .is_some_and(|d| d.contains("parameters and struct fields")),
            "{h_range:?}"
        );

        // 3. Hover on struct field `c.opacity` shows `= 0.85` and field doc across `@:range(...)`!
        let field_off = src.find("c.opacity").unwrap() + 3;
        let h_field = hover_in_tree(&tree, field_off, &[], None).expect("hover on c.opacity");
        assert_eq!(h_field.signature, "CardSpec.opacity: Float = 0.85");
        assert_eq!(h_field.documentation.as_deref(), Some("Default opacity."));

        // 4. Hover on parameter inside body AND on call argument label `duration:` shows `= 250ms`!
        let body_param_off = src.find("= duration").unwrap() + 3;
        let h_param =
            hover_in_tree(&tree, body_param_off, &[], None).expect("hover on parameter in body");
        assert_eq!(h_param.signature, "(parameter) duration: Duration = 250ms");

        let call_label_off = src.find("duration: 500ms").unwrap() + 2;
        let h_label =
            hover_in_tree(&tree, call_label_off, &[], None).expect("hover on call argument label");
        assert_eq!(h_label.signature, "(parameter) duration: Duration = 250ms");
    }

    #[test]
    fn hovers_nested_when_patterns_guards_if_let_while_let_and_null_smart_casts() {
        let mut svc = LanguageService::new();
        let src = concat!(
            "/// Melee blade.\n",
            "struct Sword {\n",
            "    /// Base attack damage.\n",
            "    attack: Int,\n",
            "}\n",
            "fn nextSword() -> Sword? { null }\n",
            "fn inspect(nested: Optional<Sword?>, pair: (Sword?, Int?), maybeSword: Sword?) -> Int {\n",
            "    let a = when nested {\n",
            "        .some(.some(deepSword)) -> deepSword.attack\n",
            "        else -> 0\n",
            "    }\n",
            "    let b = when pair {\n",
            "        (.some(tupSword), .none) -> tupSword.attack\n",
            "        else -> 0\n",
            "    }\n",
            "    let c = when nested {\n",
            "        .some(guarded) if guarded != null -> guarded.attack\n",
            "        else -> 0\n",
            "    }\n",
            "    if let .some(ifSword) = maybeSword, ifSword.attack > 0 {\n",
            "        let _ = ifSword.attack\n",
            "    }\n",
            "    while let .some(loopSword) = nextSword() {\n",
            "        let _ = loopSword.attack\n",
            "    }\n",
            "    if maybeSword == .none { return a + b + c }\n",
            "    maybeSword.attack\n",
            "}\n",
        );
        svc.open_or_update("scripts/patterns.hks", DocumentKind::Hks, src);

        // 1. Nested `.some(.some(deepSword))` binding + member hover.
        let deep_use = src.find("deepSword.attack").unwrap() + 2;
        let h_deep = svc.hover("scripts/patterns.hks", deep_use).expect("hover on deepSword");
        assert_eq!(h_deep.signature, "let deepSword: Sword");
        let deep_atk = src.find("deepSword.attack").unwrap() + "deepSword.".len() + 2;
        let h_deep_atk = svc.hover("scripts/patterns.hks", deep_atk).expect("hover on deepSword.attack");
        assert_eq!(h_deep_atk.signature, "Sword.attack: Int");

        // 2. Tuple `(.some(tupSword), .none)` binding + member hover.
        let tup_use = src.find("tupSword.attack").unwrap() + 2;
        let h_tup = svc.hover("scripts/patterns.hks", tup_use).expect("hover on tupSword");
        assert_eq!(h_tup.signature, "let tupSword: Sword");

        // 3. Guarded `.some(guarded) if guarded != null` smart-casts `guarded` from `Sword?` to `Sword`.
        let guarded_use = src.find("guarded.attack").unwrap() + 2;
        let h_guarded = svc.hover("scripts/patterns.hks", guarded_use).expect("hover on guarded");
        assert_eq!(h_guarded.signature, "let guarded: Sword");
        assert_eq!(
            h_guarded.documentation.as_deref(),
            Some("Smart cast from `Sword?`")
        );

        // 4. `if let` binding in subsequent guard clause AND then_block.
        let if_guard = src.find("ifSword.attack > 0").unwrap() + 2;
        let h_if_guard = svc.hover("scripts/patterns.hks", if_guard).expect("hover on ifSword in guard");
        assert_eq!(h_if_guard.signature, "let ifSword: Sword");
        let if_body = src.rfind("ifSword.attack").unwrap() + 2;
        let h_if_body = svc.hover("scripts/patterns.hks", if_body).expect("hover on ifSword in body");
        assert_eq!(h_if_body.signature, "let ifSword: Sword");

        // 5. `while let` binding + member hover.
        let loop_use = src.find("loopSword.attack").unwrap() + 2;
        let h_loop = svc.hover("scripts/patterns.hks", loop_use).expect("hover on loopSword");
        assert_eq!(h_loop.signature, "let loopSword: Sword");

        // 6. Early-exit `if maybeSword == .none { return ... }` smart-casts `maybeSword` to `Sword`.
        let post_use = src.rfind("maybeSword.attack").unwrap() + 2;
        let h_post = svc.hover("scripts/patterns.hks", post_use).expect("hover on smart-cast maybeSword");
        assert_eq!(h_post.signature, "(parameter) maybeSword: Sword");
        assert_eq!(
            h_post.documentation.as_deref(),
            Some("Smart cast from `Sword?`")
        );
    }
}

