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
    CompletionSymbol, enclosing_implicit_receiver_type, resolve_module_ref,
};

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
                // Skip optional attribute argument list `(...)`.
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
                    i -= 1;
                    while i > 0 && tokens[i].kind == TokenKind::Whitespace {
                        i -= 1;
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
    "as", "auto", "break", "continue", "else", "enum", "extend", "fn", "global", "if", "let",
    "protocol", "return", "self", "struct", "type", "var", "when", "while", "true", "false",
    "null", "root", "super",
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
}

fn collect_file_bindings(
    source: &str,
    nt: &[&SyntaxToken],
    tree: &SyntaxTree,
    current_module: Option<&str>,
) -> FileBindings {
    let mut out = FileBindings {
        module_aliases: BTreeMap::new(),
        imported_members: BTreeMap::new(),
        receiver_hints: BTreeMap::new(),
    };

    // Token-level scan for `let alias = @mod` and `let .{ a, b } = @mod` (works even with syntax errors).
    let mut i = 0usize;
    while i < nt.len() {
        if nt[i].kind == TokenKind::Ident && &source[nt[i].span.start..nt[i].span.end] == "let" {
            // `let alias = @mod`
            if i + 3 < nt.len()
                && nt[i + 1].kind == TokenKind::Ident
                && nt[i + 2].kind == TokenKind::Eq
                && nt[i + 3].kind == TokenKind::At
                && let Some((_, end, _, raw_ref)) = at_module_chain_at(source, nt, i + 3)
            {
                let alias = &source[nt[i + 1].span.start..nt[i + 1].span.end];
                out.module_aliases
                    .insert(alias.to_string(), resolve_module_ref(current_module, &raw_ref));
                i = end;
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
                        at_module_chain_at(source, nt, rhs)
                            .map(|(_, _, _, raw)| resolve_module_ref(current_module, &raw))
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

    // AST-level scan for receiver type hints (`let hero = char("hero")`, `let n: Int = 1`, etc.).
    if let Some(ast) = &tree.ast {
        collect_receiver_hints_from_stmts(&ast.statements, &mut out.receiver_hints);
    }

    out
}

fn collect_receiver_hints_from_stmts(stmts: &[Stmt], hints: &mut BTreeMap<String, String>) {
    for stmt in stmts {
        match stmt {
            Stmt::Let {
                name,
                type_annotation,
                value,
                ..
            } => {
                if let Some(ty) = type_annotation.as_ref().and_then(type_expr_head_name) {
                    hints.insert(name.clone(), ty);
                } else if let Some(inferred) = infer_expr_receiver_hint(value) {
                    hints.insert(name.clone(), inferred);
                }
            }
            Stmt::Global {
                name,
                type_annotation,
                value,
                ..
            } => {
                if let Some(ty) = type_annotation.as_ref().and_then(type_expr_head_name) {
                    hints.insert(name.clone(), ty);
                } else if let Some(val) = value
                    && let Some(inferred) = infer_expr_receiver_hint(val)
                {
                    hints.insert(name.clone(), inferred);
                }
            }
            Stmt::Function {
                parameters, body, ..
            } => {
                for p in parameters {
                    if let Some(ty) = p.ty.as_ref().and_then(type_expr_head_name) {
                        hints.insert(p.name.clone(), ty);
                    }
                }
                collect_receiver_hints_from_stmts(&body.statements, hints);
            }
            Stmt::If {
                then_block,
                else_block,
                ..
            } => {
                collect_receiver_hints_from_stmts(&then_block.statements, hints);
                if let Some(eb) = else_block {
                    collect_receiver_hints_from_stmts(&eb.statements, hints);
                }
            }
            Stmt::While { body, .. } => {
                collect_receiver_hints_from_stmts(&body.statements, hints);
            }
            _ => {}
        }
    }
}

fn type_expr_head_name(ty: &TypeExpr) -> Option<String> {
    match &ty.kind {
        TypeExprKind::Named(name) | TypeExprKind::Applied { name, .. } => Some(name.clone()),
        TypeExprKind::Nullable(inner) => type_expr_head_name(inner),
        _ => None,
    }
}

fn infer_expr_receiver_hint(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::Call { callee, .. } => {
            if let ExprKind::Ident(name) = &callee.kind {
                return Some(if name == "char" {
                    "Actor".to_string()
                } else {
                    name.clone()
                });
            }
            if let ExprKind::Member { object, .. } = &callee.kind {
                return infer_expr_receiver_hint(object);
            }
            None
        }
        ExprKind::Integer(_) => Some("Int".to_string()),
        ExprKind::Number { .. } => Some("Float".to_string()),
        ExprKind::Bool(_) => Some("Bool".to_string()),
        ExprKind::String { .. } => Some("String".to_string()),
        ExprKind::Duration(_) => Some("Duration".to_string()),
        ExprKind::TypedStructLiteral { type_name, .. } => Some(type_name.clone()),
        _ => None,
    }
}

/// Walks backward across a chained fluent call expression like `char("hero").at(.center).pose`
/// starting from `dot_pos` (the `.` immediately before the hovered member) to find the root
/// identifier (`char`, `bg`, `hero`, etc.).
fn fluent_chain_root_ident<'a>(
    source: &'a str,
    nt: &[&SyntaxToken],
    dot_pos: usize,
) -> Option<&'a str> {
    let mut i = dot_pos;
    loop {
        if i == 0 {
            return None;
        }
        i -= 1;
        // Skip balanced `(...)`, `[...]`, `{...}` call/index suffixes.
        while matches!(
            nt[i].kind,
            TokenKind::CloseParen | TokenKind::CloseBracket | TokenKind::CloseBrace
        ) {
            let close = nt[i].kind;
            let open = match close {
                TokenKind::CloseParen => TokenKind::OpenParen,
                TokenKind::CloseBracket => TokenKind::OpenBracket,
                TokenKind::CloseBrace => TokenKind::OpenBrace,
                _ => unreachable!(),
            };
            let mut depth = 1usize;
            while i > 0 && depth > 0 {
                i -= 1;
                if nt[i].kind == close {
                    depth += 1;
                } else if nt[i].kind == open {
                    depth -= 1;
                }
            }
            if depth != 0 || i == 0 {
                return None;
            }
            i -= 1;
        }
        if nt[i].kind != TokenKind::Ident {
            return None;
        }
        // If preceded by `.`, keep walking left along the chain.
        if i > 0 && nt[i - 1].kind == TokenKind::Dot {
            i -= 1;
            continue;
        }
        return Some(&source[nt[i].span.start..nt[i].span.end]);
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

fn lookup_local_declaration(
    tree: &SyntaxTree,
    name: &str,
    cursor_offset: usize,
) -> Option<(String, Option<String>)> {
    let source = tree.source.as_ref();
    let ast = tree.ast.as_ref()?;
    lookup_local_in_stmts(source, &tree.tokens, &ast.statements, name, cursor_offset)
}

fn lookup_local_in_stmts(
    source: &str,
    tokens: &[SyntaxToken],
    stmts: &[Stmt],
    name: &str,
    cursor_offset: usize,
) -> Option<(String, Option<String>)> {
    // 1. Check enclosing function parameters & nested statements first (innermost scope wins).
    for stmt in stmts {
        match stmt {
            Stmt::Function {
                parameters,
                body,
                span,
                ..
            } if cursor_offset >= span.start && cursor_offset <= span.end => {
                if let Some(found) =
                    lookup_local_in_stmts(source, tokens, &body.statements, name, cursor_offset)
                {
                    return Some(found);
                }
                for param in parameters {
                    if param.name == name {
                        let sig = if let Some(ty) = &param.ty {
                            format!(
                                "(parameter) {}: {}",
                                param.name,
                                format_decl_header(source, ty.span.start, ty.span.end)
                            )
                        } else {
                            format!("(parameter) {}", param.name)
                        };
                        return Some((sig, None));
                    }
                }
            }
            Stmt::Extend { methods, span, .. }
                if cursor_offset >= span.start && cursor_offset <= span.end =>
            {
                if let Some(found) =
                    lookup_local_in_stmts(source, tokens, methods, name, cursor_offset)
                {
                    return Some(found);
                }
            }
            Stmt::If {
                then_block,
                else_block,
                span,
                ..
            } if cursor_offset >= span.start && cursor_offset <= span.end => {
                if cursor_offset >= then_block.span.start && cursor_offset <= then_block.span.end {
                    if let Some(found) = lookup_local_in_stmts(
                        source,
                        tokens,
                        &then_block.statements,
                        name,
                        cursor_offset,
                    ) {
                        return Some(found);
                    }
                } else if let Some(eb) = else_block
                    && cursor_offset >= eb.span.start
                    && cursor_offset <= eb.span.end
                {
                    if let Some(found) =
                        lookup_local_in_stmts(source, tokens, &eb.statements, name, cursor_offset)
                    {
                        return Some(found);
                    }
                }
            }
            Stmt::While { body, span, .. }
                if cursor_offset >= span.start && cursor_offset <= span.end =>
            {
                if let Some(found) =
                    lookup_local_in_stmts(source, tokens, &body.statements, name, cursor_offset)
                {
                    return Some(found);
                }
            }
            _ => {}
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
                ..
            } if l_name == name && span.start <= cursor_offset => {
                let line_end = source[span.start..]
                    .find('\n')
                    .map_or(span.end, |rel| (span.start + rel).min(span.end));
                let sig = format_decl_header(source, span.start, line_end);
                let doc = extract_doc_comment(source, tokens, span.start);
                return Some((sig, doc));
            }
            Stmt::Struct {
                name: s_name,
                span,
                ty,
                ..
            } if s_name == name => {
                let sig = format_decl_header(source, span.start, ty.span.start);
                let doc = extract_doc_comment(source, tokens, span.start);
                return Some((sig, doc));
            }
            Stmt::TypeAlias {
                name: t_name,
                span,
                ty,
                ..
            } if t_name == name => {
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
            let Stmt::Function {
                name, span, body, ..
            } = m
            else {
                continue;
            };
            if name != method_name {
                continue;
            }
            let sig = format_decl_header(source, span.start, body.span.start);
            let doc = extract_doc_comment(source, &tree.tokens, span.start);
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
        if matches!(tok.kind, TokenKind::Ident | TokenKind::At) {
            target_pos = Some(cand);
            break;
        }
    }
    let pos = target_pos?;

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

    let bindings = collect_file_bindings(source, &nt, tree, current_module);
    let implicit_receiver = enclosing_implicit_receiver_type(tree, &nt, byte_offset, symbols);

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
            }
        }

        // 3c. Fluent chain receiver: `char("hero").at(.center).pose("smile")`
        if let Some(root) = fluent_chain_root_ident(source, &nt, dot_pos) {
            let candidate_receivers: Vec<String> = {
                let mut v = Vec::new();
                if let Some(hint) = bindings.receiver_hints.get(root) {
                    v.push(hint.clone());
                }
                if root == "char" {
                    v.push("Actor".to_string());
                }
                v.push(root.to_string());
                v
            };
            for recv in &candidate_receivers {
                let qualified = format!("{recv}.{name}");
                if let Some(sym) = find_symbol(symbols, &qualified) {
                    return Some(HoverInfo {
                        span: tok.span,
                        signature: sym.detail.clone(),
                        documentation: sym.documentation.clone(),
                    });
                }
                if let Some((sig, doc)) = lookup_local_extend_method(tree, Some(recv), name) {
                    return Some(HoverInfo {
                        span: tok.span,
                        signature: sig,
                        documentation: doc,
                    });
                }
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

    // 6. Local declaration in the open document (with live `///` / `/** */` extraction).
    if let Some((signature, documentation)) = lookup_local_declaration(tree, name, byte_offset) {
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
}

