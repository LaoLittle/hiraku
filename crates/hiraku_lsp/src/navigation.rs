//! Cross-module Go to Definition and Find References for HKS documents.
//!
//! Operates directly on parsed [`SyntaxTree`]s and lightweight cached project sources
//! with zero JSON-RPC overhead.

use std::collections::BTreeMap;
use std::sync::Arc;

use hiraku_script::{
    Expr, ExprKind, Stmt, TypeExpr, TypeExprKind,
    cst::{SyntaxToken, SyntaxTree},
    lex::TokenKind,
    span::Span,
};

use crate::builtins::{fluent_constructor_builder_type, is_builtin_uri};
use crate::completion::{
    CompletionSymbol, TextEdit, enclosing_implicit_receiver_type, resolve_module_ref,
};

/// A jumpable source location returned by Go to Definition or Find References.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationLocation {
    /// Project-relative file path (e.g. `"scripts/common.hks"`).
    pub path: String,
    /// UTF-8 byte span of the target symbol/reference.
    pub span: Span,
    /// 1-based line number.
    pub line: usize,
    /// 0-based UTF-8 character column.
    pub column: usize,
    /// Trimmed source line preview for UI menus.
    pub preview: String,
}

const NAV_IGNORED_KEYWORDS: &[&str] = &[
    "as", "break", "continue", "else", "enum", "extend", "false", "fn", "global", "if", "is",
    "let", "null", "protocol", "return", "self", "struct", "true", "type", "var", "when", "while",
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

fn non_trivia_tokens(tree: &SyntaxTree) -> Vec<&SyntaxToken> {
    let source_len = tree.source.len();
    tree.tokens
        .iter()
        .filter(|t| !is_trivia(t.kind) && t.span.start < t.span.end && t.span.end <= source_len)
        .collect()
}

pub(crate) fn location_from_span(path: &str, source: &str, span: Span) -> NavigationLocation {
    let start = span.start.min(source.len());
    let line_start = source[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = source[start..]
        .find('\n')
        .map_or(source.len(), |rel| start + rel);
    let line = source[..line_start].bytes().filter(|&b| b == b'\n').count() + 1;
    let column = source[line_start..start].chars().count();
    let raw_preview = source[line_start..line_end].trim();
    let preview = if raw_preview.chars().count() > 72 {
        let truncated: String = raw_preview.chars().take(71).collect();
        format!("{truncated}…")
    } else {
        raw_preview.to_string()
    };
    NavigationLocation {
        path: path.to_string(),
        span,
        line,
        column,
        preview,
    }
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

struct ModuleBindings {
    /// `let alias = @mod` -> resolved canonical module name.
    aliases: BTreeMap<String, String>,
    /// `let .{ sym } = @mod` -> resolved canonical module name.
    imported_members: BTreeMap<String, String>,
}

fn collect_module_bindings(
    source: &str,
    nt: &[&SyntaxToken],
    current_module: Option<&str>,
) -> ModuleBindings {
    let mut out = ModuleBindings {
        aliases: BTreeMap::new(),
        imported_members: BTreeMap::new(),
    };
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
                    out.aliases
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
                    out.aliases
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
                    let resolved = if nt[rhs].kind == TokenKind::At {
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
                        let alias = &source[nt[rhs].span.start..nt[rhs].span.end];
                        out.aliases.get(alias).cloned()
                    } else {
                        None
                    };
                    if let Some(target_mod) = resolved {
                        for n in names {
                            out.imported_members
                                .insert(n.to_string(), target_mod.clone());
                        }
                    }
                }
            }
        }
        i += 1;
    }
    out
}

fn find_destructuring_import_module(
    source: &str,
    nt: &[&SyntaxToken],
    pos: usize,
    aliases: &BTreeMap<String, String>,
    current_module: Option<&str>,
) -> Option<String> {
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

fn find_token_pos(nt: &[&SyntaxToken], byte_offset: usize) -> Option<usize> {
    let idx = nt.partition_point(|t| t.span.end < byte_offset);
    let mut fallback = None;
    for cand in [idx, idx.saturating_add(1)] {
        let Some(tok) = nt.get(cand) else {
            continue;
        };
        if byte_offset < tok.span.start || byte_offset > tok.span.end {
            continue;
        }
        if matches!(tok.kind, TokenKind::Ident | TokenKind::At) {
            return Some(cand);
        }
        if fallback.is_none() {
            fallback = Some(cand);
        }
    }
    fallback
}

/// Finds the identifier token span for a named declaration inside `stmt_span`.
fn ident_span_in_range(tree: &SyntaxTree, range: Span, name: &str) -> Span {
    let first = tree.tokens.partition_point(|t| t.span.start < range.start);
    tree.tokens[first..]
        .iter()
        .take_while(|t| t.span.end <= range.end)
        .find(|t| t.kind == TokenKind::Ident && tree.token_text(t) == name)
        .map_or(range, |t| t.span)
}

/// Finds a top-level declaration of `name` in `tree` (optionally requiring `exported == true`).
fn find_top_level_decl_span(tree: &SyntaxTree, name: &str, exported_only: bool) -> Option<Span> {
    let ast = tree.ast.as_ref()?;
    for stmt in &ast.statements {
        match stmt {
            Stmt::Function {
                name: n,
                exported,
                span,
                ..
            } if n == name && (!exported_only || *exported) => {
                return Some(ident_span_in_range(tree, *span, name));
            }
            Stmt::Global { name: n, span, .. } if n == name => {
                return Some(ident_span_in_range(tree, *span, name));
            }
            Stmt::Let { name: n, span, .. } if n == name && !exported_only => {
                return Some(ident_span_in_range(tree, *span, name));
            }
            Stmt::LetTuple { pattern, .. } if !exported_only => {
                let mut found = None;
                pattern.for_each_binding(|n, _, bspan| {
                    if n == name {
                        found = Some(ident_span_in_range(tree, bspan, name));
                    }
                });
                if let Some(bspan) = found {
                    return Some(bspan);
                }
            }
            Stmt::Struct {
                name: n,
                exported,
                span,
                ..
            }
            | Stmt::Enum {
                name: n,
                exported,
                span,
                ..
            }
            | Stmt::TypeAlias {
                name: n,
                exported,
                span,
                ..
            } if n == name && (!exported_only || *exported) => {
                return Some(ident_span_in_range(tree, *span, name));
            }
            Stmt::Protocol { name: n, span, .. } if n == name && !exported_only => {
                return Some(ident_span_in_range(tree, *span, name));
            }
            _ => {}
        }
    }
    None
}

fn find_extend_method_span(tree: &SyntaxTree, name: &str, exported_only: bool) -> Option<Span> {
    let ast = tree.ast.as_ref()?;
    for stmt in &ast.statements {
        if let Stmt::Extend { methods, .. } = stmt {
            for method in methods {
                if let Stmt::Function {
                    name: m_name,
                    exported,
                    span,
                    ..
                } = method
                    && m_name == name
                    && (!exported_only || *exported)
                {
                    return Some(ident_span_in_range(tree, *span, name));
                }
            }
        }
    }
    None
}

fn find_extend_method_for_type_span(
    tree: &SyntaxTree,
    target_type: &str,
    method_name: &str,
) -> Option<Span> {
    let ast = tree.ast.as_ref()?;
    for stmt in &ast.statements {
        if let Stmt::Extend {
            target, methods, ..
        } = stmt
            && type_expr_head_name(target).as_deref() == Some(target_type)
        {
            for method in methods {
                match method {
                    Stmt::Function {
                        name: m_name,
                        span,
                        ..
                    }
                    | Stmt::Property {
                        name: m_name,
                        span,
                        ..
                    } if m_name == method_name => {
                        return Some(ident_span_in_range(tree, *span, method_name));
                    }
                    _ => {}
                }
            }
        }
    }
    None
}

fn find_struct_field_span(tree: &SyntaxTree, struct_name: &str, field_name: &str) -> Option<Span> {
    let ast = tree.ast.as_ref()?;
    for stmt in &ast.statements {
        if let Stmt::Struct { name, ty, .. } = stmt
            && name == struct_name
            && let TypeExprKind::Record(fields) = &ty.kind
        {
            for field in fields {
                if field.name == field_name {
                    return Some(ident_span_in_range(tree, field.span, field_name));
                }
            }
        }
    }
    None
}

fn find_token_top_level_decl_span(tree: &SyntaxTree, name: &str) -> Option<Span> {
    let nt = non_trivia_tokens(tree);
    let mut depth = 0usize;
    for (i, tok) in nt.iter().enumerate() {
        match tok.kind {
            TokenKind::OpenBrace => depth += 1,
            TokenKind::CloseBrace => depth = depth.saturating_sub(1),
            TokenKind::Ident
                if depth == 0
                    && matches!(
                        tree.token_text(tok),
                        "struct" | "enum" | "type" | "protocol" | "fn"
                    )
                    && i + 1 < nt.len()
                    && nt[i + 1].kind == TokenKind::Ident
                    && tree.token_text(nt[i + 1]) == name =>
            {
                return Some(nt[i + 1].span);
            }
            _ => {}
        }
    }
    None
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
        ExprKind::If { then_block, else_block: Some(other), .. }
        | ExprKind::IfLet { then_block, else_block: Some(other), .. } => {
            crate::scope::branch_hint(then_block, other, |tail| infer_expr_receiver_hint(tail))
        }
        ExprKind::When { arms, .. } => {
            crate::scope::blocks_hint(arms.iter().map(|arm| &arm.body), infer_expr_receiver_hint)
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
                return Some(
                    fluent_constructor_builder_type(name)
                        .unwrap_or(name.as_str())
                        .to_string(),
                );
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
        if i > 0 && nt[i - 1].kind == TokenKind::Dot {
            i -= 1;
            continue;
        }
        return Some(&source[nt[i].span.start..nt[i].span.end]);
    }
}

fn find_local_decl_span_in_stmts(
    tree: &SyntaxTree,
    stmts: &[Stmt],
    name: &str,
    cursor_offset: usize,
    in_extend: bool,
) -> Option<Span> {
    // 1. Check enclosing compound statements and pattern bindings first (innermost scope wins).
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
                if let Some(found) =
                    find_local_decl_span_in_stmts(tree, inner, name, cursor_offset, child_in_extend)
                {
                    return Some(found);
                }
                if let Some(pb) = pattern_bindings.iter().rev().find(|pb| pb.name == name) {
                    return Some(ident_span_in_range(tree, pb.span, name));
                }
                if let Some(param) = parameters
                    .iter()
                    .chain(context_parameters.iter())
                    .find(|param| param.name == name)
                {
                    return Some(ident_span_in_range(tree, param.span, name));
                }
            }
            crate::scope::ChildScope::PatternOnly(pattern_bindings) => {
                if let Some(pb) = pattern_bindings.iter().rev().find(|pb| pb.name == name) {
                    return Some(ident_span_in_range(tree, pb.span, name));
                }
            }
        }
    }

    // 2. Check declarations at this scope level (last `let`/`var` before cursor, or any fn/type).
    let mut best_let: Option<Span> = None;
    for stmt in stmts {
        match stmt {
            Stmt::Let { name: n, span, value, .. }
                if n == name && span.start <= cursor_offset && !value.span.range().contains(&cursor_offset) =>
            {
                best_let = Some(ident_span_in_range(tree, *span, name));
            }
            Stmt::LetTuple { pattern, span, value, .. }
                if span.start <= cursor_offset && !value.span.range().contains(&cursor_offset) =>
            {
                pattern.for_each_binding(|n, _, bspan| {
                    if n == name {
                        best_let = Some(ident_span_in_range(tree, bspan, name));
                    }
                });
            }
            Stmt::TypeAlias { name: n, span, .. } if n == name && !in_extend => {
                return Some(ident_span_in_range(tree, *span, name));
            }
            Stmt::Global { name: n, span, .. }
            | Stmt::Function { name: n, span, .. }
            | Stmt::Struct { name: n, span, .. }
            | Stmt::Enum { name: n, span, .. }
            | Stmt::Protocol { name: n, span, .. }
                if n == name =>
            {
                return Some(ident_span_in_range(tree, *span, name));
            }
            _ => {}
        }
    }
    best_let
}

fn find_protocol_associated_type_span(
    tree: &SyntaxTree,
    proto_name: &str,
    assoc_name: &str,
) -> Option<Span> {
    let ast = tree.ast.as_ref()?;
    for stmt in &ast.statements {
        if let Stmt::Protocol {
            name,
            associated_types,
            associated_type_spans,
            span,
            ..
        } = stmt
            && name == proto_name
            && let Some(idx) = associated_types.iter().position(|a| a == assoc_name)
        {
            return Some(
                associated_type_spans
                    .get(idx)
                    .copied()
                    .unwrap_or_else(|| ident_span_in_range(tree, *span, assoc_name)),
            );
        }
    }
    None
}

fn classify_associated_type_target(
    tree: &SyntaxTree,
    prev_is_dot: bool,
    recv_name: Option<&str>,
    name: &str,
    tok_span: Span,
    byte_offset: usize,
) -> Option<(NavTarget, Span)> {
    let ast = tree.ast.as_ref()?;
    if prev_is_dot {
        if recv_name != Some("Self") {
            return None;
        }
        for stmt in &ast.statements {
            match stmt {
                Stmt::Protocol {
                    name: p_name,
                    associated_types,
                    span,
                    ..
                } if span.start <= byte_offset
                    && byte_offset <= span.end
                    && associated_types.iter().any(|a| a == name) =>
                {
                    return Some((
                        NavTarget::AssociatedType {
                            enclosing_span: *span,
                            protocol_name: Some(p_name.clone()),
                            on_extend_binding_decl: false,
                            assoc_name: name.to_string(),
                        },
                        tok_span,
                    ));
                }
                Stmt::Extend {
                    protocol,
                    methods,
                    span,
                    ..
                } if span.start <= byte_offset && byte_offset <= span.end => {
                    let has_alias = methods
                        .iter()
                        .any(|m| matches!(m, Stmt::TypeAlias { name: n, .. } if n == name));
                    let proto_name = protocol.as_ref().and_then(type_expr_head_name);
                    if has_alias || proto_name.is_some() {
                        return Some((
                            NavTarget::AssociatedType {
                                enclosing_span: *span,
                                protocol_name: proto_name,
                                on_extend_binding_decl: false,
                                assoc_name: name.to_string(),
                            },
                            tok_span,
                        ));
                    }
                }
                _ => {}
            }
        }
        return None;
    }

    for stmt in &ast.statements {
        match stmt {
            Stmt::Protocol {
                name: p_name,
                associated_types,
                associated_type_spans,
                span,
                ..
            } if span.start <= byte_offset && byte_offset <= span.end => {
                for (idx, assoc_span) in associated_type_spans.iter().enumerate() {
                    if associated_types.get(idx).is_some_and(|a| a == name)
                        && assoc_span.start <= byte_offset
                        && byte_offset <= assoc_span.end
                    {
                        return Some((
                            NavTarget::AssociatedType {
                                enclosing_span: *span,
                                protocol_name: Some(p_name.clone()),
                                on_extend_binding_decl: false,
                                assoc_name: name.to_string(),
                            },
                            tok_span,
                        ));
                    }
                }
            }
            Stmt::Extend {
                protocol,
                methods,
                span: ext_span,
                ..
            } if ext_span.start <= byte_offset && byte_offset <= ext_span.end => {
                for member in methods {
                    if let Stmt::TypeAlias {
                        name: t_name,
                        span: alias_span,
                        ty,
                        ..
                    } = member
                        && t_name == name
                        && alias_span.start <= byte_offset
                        && byte_offset < ty.span.start
                    {
                        return Some((
                            NavTarget::AssociatedType {
                                enclosing_span: *ext_span,
                                protocol_name: protocol.as_ref().and_then(type_expr_head_name),
                                on_extend_binding_decl: true,
                                assoc_name: name.to_string(),
                            },
                            tok_span,
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CallTarget {
    /// Unqualified free function call `foo(...)` (local or destructured import).
    LocalOrImported {
        imported_module: Option<String>,
        name: String,
    },
    /// Module-qualified call `@mod.foo(...)` or `alias.foo(...)`.
    ModuleMember {
        canonical_module: String,
        member: String,
    },
    /// Method call `obj.foo(...)` with optional inferred receiver type head.
    MemberMethod {
        receiver: Option<String>,
        method: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ResolvedContextParam {
    def_path: String,
    def_module: Option<String>,
    owner_type: Option<String>,
    callable_name: String,
    exported: bool,
    param_name: String,
    decl_span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum NavTarget {
    /// A canonical module (e.g. `"ch01.adv01"` or `"common.helpers"`).
    Module(String),
    /// An exported member of a canonical module (e.g. `("common.helpers", "fadeIn")`).
    ModuleMember {
        canonical_module: String,
        member: String,
    },
    /// A method/member call (`.foo`) with optional inferred receiver/namespace name.
    MemberMethod {
        receiver: Option<String>,
        method: String,
    },
    /// A protocol associated type (`Self.Output`, `type Output`, or `type Output = T`).
    AssociatedType {
        enclosing_span: Span,
        protocol_name: Option<String>,
        on_extend_binding_decl: bool,
        assoc_name: String,
    },
    /// A `@:context(...)` parameter declaration or unshadowed body reference.
    ContextParam {
        defining_module: Option<String>,
        owner_type: Option<String>,
        callable_name: String,
        exported: bool,
        param_name: String,
        decl_span: Span,
    },
    /// A labeled call argument (`callee(label: value)`), used to resolve explicit context overrides.
    CallArgLabel {
        callee: CallTarget,
        label: String,
    },
    /// A file-local or built-in global symbol (local variable, param, fn/struct/enum/type).
    LocalSymbol(String),
}

fn raw_module_chain_expr(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::ModuleRef { anchor, name } => Some(match anchor {
            hiraku_script::ast::ModuleAnchor::Root => "root".to_string(),
            hiraku_script::ast::ModuleAnchor::Super => "super".to_string(),
            hiraku_script::ast::ModuleAnchor::Local => name.clone().unwrap_or_default(),
        }),
        ExprKind::ModuleValue(raw) => Some(raw.clone()),
        ExprKind::Member { object, name } => {
            let prefix = raw_module_chain_expr(object)?;
            if prefix.is_empty() {
                Some(name.clone())
            } else {
                Some(format!("{prefix}.{name}"))
            }
        }
        _ => None,
    }
}

fn visit_all_calls_in_expr<'a>(
    expr: &'a Expr,
    visit: &mut impl FnMut(&'a Expr, &'a [hiraku_script::Argument]),
) {
    match &expr.kind {
        ExprKind::String { .. } => {}
        ExprKind::Call {
            callee,
            arguments,
            trailing_block,
            ..
        } => {
            visit(callee, arguments);
            visit_all_calls_in_expr(callee, visit);
            for arg in arguments {
                visit_all_calls_in_expr(&arg.value, visit);
            }
            if let Some(block) = trailing_block {
                visit_all_calls_in_stmts(&block.statements, visit);
            }
        }
        ExprKind::If {
            condition,
            then_block,
            else_block,
        } => {
            visit_all_calls_in_expr(condition, visit);
            visit_all_calls_in_stmts(&then_block.statements, visit);
            if let Some(block) = else_block {
                visit_all_calls_in_stmts(&block.statements, visit);
            }
        }
        ExprKind::IfLet {
            clauses,
            then_block,
            else_block,
        } => {
            for clause in clauses {
                match clause {
                    hiraku_script::IfLetClause::Let { value, .. }
                    | hiraku_script::IfLetClause::Condition(value) => {
                        visit_all_calls_in_expr(value, visit);
                    }
                }
            }
            visit_all_calls_in_stmts(&then_block.statements, visit);
            if let Some(block) = else_block {
                visit_all_calls_in_stmts(&block.statements, visit);
            }
        }
        ExprKind::When { value, arms } => {
            visit_all_calls_in_expr(value, visit);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    visit_all_calls_in_expr(guard, visit);
                }
                visit_all_calls_in_stmts(&arm.body.statements, visit);
            }
        }
        ExprKind::Lambda { body, .. } | ExprKind::Block(body) => {
            visit_all_calls_in_stmts(&body.statements, visit);
        }
        ExprKind::Member { object, .. }
        | ExprKind::SafeMember { object, .. }
        | ExprKind::TupleIndex { object, .. }
        | ExprKind::UnaryMinus(object)
        | ExprKind::Not(object)
        | ExprKind::NonNull(object)
        | ExprKind::Cast { value: object, .. } => {
            visit_all_calls_in_expr(object, visit);
        }
        ExprKind::Elvis {
            value: left,
            fallback: right,
        }
        | ExprKind::Binary { left, right, .. } => {
            visit_all_calls_in_expr(left, visit);
            visit_all_calls_in_expr(right, visit);
        }
        ExprKind::Tuple(items) | ExprKind::List(items) => {
            for item in items {
                visit_all_calls_in_expr(item, visit);
            }
        }
        ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => {
            for field in fields {
                visit_all_calls_in_expr(&field.value, visit);
            }
        }
        _ => {}
    }
}

fn visit_all_calls_in_stmts<'a>(
    stmts: &'a [Stmt],
    visit: &mut impl FnMut(&'a Expr, &'a [hiraku_script::Argument]),
) {
    for stmt in stmts {
        match stmt {
            Stmt::Expr(expr)
            | Stmt::Let { value: expr, .. }
            | Stmt::LetTuple { value: expr, .. }
            | Stmt::LetDestructure { value: expr, .. }
            | Stmt::Return {
                value: Some(expr), ..
            }
            | Stmt::Global {
                value: Some(expr), ..
            } => visit_all_calls_in_expr(expr, visit),
            Stmt::Assign { target, value, .. } => {
                visit_all_calls_in_expr(target, visit);
                visit_all_calls_in_expr(value, visit);
            }
            Stmt::While {
                condition, body, ..
            } => {
                visit_all_calls_in_expr(condition, visit);
                visit_all_calls_in_stmts(&body.statements, visit);
            }
            Stmt::WhileLet { clauses, body, .. } => {
                for clause in clauses {
                    match clause {
                        hiraku_script::IfLetClause::Let { value, .. }
                        | hiraku_script::IfLetClause::Condition(value) => {
                            visit_all_calls_in_expr(value, visit);
                        }
                    }
                }
                visit_all_calls_in_stmts(&body.statements, visit);
            }
            Stmt::Function {
                parameters, body, ..
            } => {
                for p in parameters {
                    if let Some(def) = &p.default {
                        visit_all_calls_in_expr(def, visit);
                    }
                }
                visit_all_calls_in_stmts(&body.statements, visit);
            }
            Stmt::Extend { methods, .. } => {
                visit_all_calls_in_stmts(methods, visit);
            }
            Stmt::Property { getter, setter, .. } => {
                visit_all_calls_in_stmts(&getter.statements, visit);
                if let Some((_, setter_body)) = setter {
                    visit_all_calls_in_stmts(&setter_body.statements, visit);
                }
            }
            Stmt::Struct { ty, .. } => {
                if let TypeExprKind::Record(fields) = &ty.kind {
                    for field in fields {
                        if let Some(def) = &field.default {
                            visit_all_calls_in_expr(def, visit);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn find_fn_return_type_head_in_ast(ast: &hiraku_script::Program, fn_name: &str) -> Option<String> {
    for stmt in &ast.statements {
        match stmt {
            Stmt::Function {
                name,
                return_type: Some(ret),
                ..
            } if name == fn_name => return type_expr_head_name(ret),
            Stmt::Struct { name, .. } | Stmt::Enum { name, .. } if name == fn_name => {
                return Some(name.clone());
            }
            _ => {}
        }
    }
    None
}

fn find_method_return_type_head_in_ast(
    ast: &hiraku_script::Program,
    owner_head: &str,
    method_name: &str,
) -> Option<String> {
    for stmt in &ast.statements {
        if let Stmt::Extend {
            target, methods, ..
        } = stmt
            && type_expr_head_name(target).as_deref() == Some(owner_head)
        {
            for m in methods {
                if let Stmt::Function {
                    name,
                    return_type: Some(ret),
                    ..
                } = m
                    && name == method_name
                {
                    return type_expr_head_name(ret);
                }
            }
        }
    }
    None
}

fn infer_receiver_hint_with_context(
    ast: Option<&hiraku_script::Program>,
    source: &str,
    current_module: Option<&str>,
    bindings: &ModuleBindings,
    provider: Option<&dyn ProjectTreeProvider>,
    object: &Expr,
    byte_offset: usize,
) -> Option<String> {
    match &object.kind {
        ExprKind::Ident(root) => {
            let mut hint = None;
            if let Some(ast) = ast {
                crate::scope::visible_bindings(&ast.statements, byte_offset, &mut |name, ty, value| {
                    if name == root {
                        hint = ty.and_then(type_expr_head_name).or_else(|| {
                            value.and_then(|v| {
                                infer_receiver_hint_with_context(
                                    Some(ast),
                                    source,
                                    current_module,
                                    bindings,
                                    provider,
                                    v,
                                    v.span.start,
                                )
                            })
                        });
                    }
                });
                if hint.is_none() {
                    let resolved = crate::scope::resolved_binding_types_at(
                        &ast.statements,
                        source,
                        byte_offset,
                        &|_| None,
                    );
                    if let Some((Some(head), _)) = resolved.get(root) {
                        hint = Some(head.clone());
                    }
                }
                let smart_casts = crate::scope::smart_casts_at(
                    &ast.statements,
                    source,
                    byte_offset,
                    &|_| None,
                );
                if let Some(sc) = smart_casts.get(root)
                    && let Some(narrowed_head) = &sc.head
                {
                    hint = Some(narrowed_head.clone());
                }
            }
            Some(hint.unwrap_or_else(|| root.clone()))
        }
        ExprKind::Call { callee, .. } => match &callee.kind {
            ExprKind::Ident(name) => {
                if let Some(builder) = fluent_constructor_builder_type(name) {
                    return Some(builder.to_string());
                }
                if let Some(ast) = ast
                    && let Some(ret) = find_fn_return_type_head_in_ast(ast, name)
                {
                    return Some(ret);
                }
                if let Some(canon_mod) = bindings.imported_members.get(name)
                    && let Some(prov) = provider
                    && let Some(target_path) = prov.resolve_module_path(canon_mod)
                {
                    if let Some(ret) = with_tree_dyn(prov, &target_path, |t| {
                        t.ast
                            .as_ref()
                            .and_then(|a| find_fn_return_type_head_in_ast(a, name))
                    })
                    .flatten()
                    {
                        return Some(ret);
                    }
                }
                None
            }
            ExprKind::Member {
                object: inner_obj,
                name,
            } => {
                if let Some(raw) = raw_module_chain_expr(inner_obj) {
                    let canon_mod = resolve_module_ref(current_module, &raw);
                    if let Some(prov) = provider
                        && let Some(target_path) = prov.resolve_module_path(&canon_mod)
                    {
                        return with_tree_dyn(prov, &target_path, |t| {
                            t.ast
                                .as_ref()
                                .and_then(|a| find_fn_return_type_head_in_ast(a, name))
                        })
                        .flatten();
                    }
                    return None;
                }
                if let ExprKind::Ident(alias) = &inner_obj.kind
                    && let Some(canon_mod) = bindings.aliases.get(alias)
                    && let Some(prov) = provider
                    && let Some(target_path) = prov.resolve_module_path(canon_mod)
                {
                    return with_tree_dyn(prov, &target_path, |t| {
                        t.ast
                            .as_ref()
                            .and_then(|a| find_fn_return_type_head_in_ast(a, name))
                    })
                    .flatten();
                }
                let inner_head = infer_receiver_hint_with_context(
                    ast,
                    source,
                    current_module,
                    bindings,
                    provider,
                    inner_obj,
                    inner_obj.span.start,
                );
                if let Some(ref owner) = inner_head
                    && let Some(ast) = ast
                    && let Some(ret) = find_method_return_type_head_in_ast(ast, owner, name)
                {
                    return Some(ret);
                }
                inner_head
            }
            _ => None,
        },
        ExprKind::If {
            then_block,
            else_block: Some(other),
            ..
        }
        | ExprKind::IfLet {
            then_block,
            else_block: Some(other),
            ..
        } => crate::scope::branch_hint(then_block, other, |tail| {
            infer_receiver_hint_with_context(
                ast,
                source,
                current_module,
                bindings,
                provider,
                tail,
                tail.span.start,
            )
        }),
        ExprKind::When { arms, .. } => {
            crate::scope::blocks_hint(arms.iter().map(|arm| &arm.body), |tail| {
                infer_receiver_hint_with_context(
                    ast,
                    source,
                    current_module,
                    bindings,
                    provider,
                    tail,
                    tail.span.start,
                )
            })
        }
        _ => infer_expr_receiver_hint(object),
    }
}

fn with_tree_dyn<R>(
    provider: &dyn ProjectTreeProvider,
    path: &str,
    f: impl FnOnce(&SyntaxTree) -> R,
) -> Option<R> {
    if let Some((_, open)) = provider.open_tree(path) {
        return Some(f(open));
    }
    let (_, src) = provider.module_source(path)?;
    let parsed = SyntaxTree::parse(src);
    Some(f(&parsed))
}

fn infer_call_target(
    tree: &SyntaxTree,
    enclosing_ast: Option<&hiraku_script::Program>,
    provider: Option<&dyn ProjectTreeProvider>,
    current_module: Option<&str>,
    bindings: &ModuleBindings,
    callee: &Expr,
    byte_offset: usize,
) -> Option<CallTarget> {
    let ast = enclosing_ast.or(tree.ast.as_ref());
    match &callee.kind {
        ExprKind::Ident(name) => Some(CallTarget::LocalOrImported {
            imported_module: bindings.imported_members.get(name).cloned(),
            name: name.clone(),
        }),
        ExprKind::Member { object, name } => {
            if let Some(raw) = raw_module_chain_expr(object) {
                return Some(CallTarget::ModuleMember {
                    canonical_module: resolve_module_ref(current_module, &raw),
                    member: name.clone(),
                });
            }
            if let ExprKind::Ident(alias) = &object.kind
                && let Some(target_mod) = bindings.aliases.get(alias)
            {
                return Some(CallTarget::ModuleMember {
                    canonical_module: target_mod.clone(),
                    member: name.clone(),
                });
            }
            Some(CallTarget::MemberMethod {
                receiver: infer_receiver_hint_with_context(
                    ast,
                    tree.source.as_ref(),
                    current_module,
                    bindings,
                    provider,
                    object,
                    byte_offset,
                ),
                method: name.clone(),
            })
        }
        ExprKind::SafeMember { object, name } => Some(CallTarget::MemberMethod {
            receiver: infer_receiver_hint_with_context(
                ast,
                tree.source.as_ref(),
                current_module,
                bindings,
                provider,
                object,
                byte_offset,
            ),
            method: name.clone(),
        }),
        _ => None,
    }
}

fn argument_label_span(tree: &SyntaxTree, arg: &hiraku_script::Argument) -> Option<Span> {
    let label = arg.label.as_deref()?;
    let range = Span {
        start: arg.span.start,
        end: arg.value.span.start,
    };
    Some(ident_span_in_range(tree, range, label))
}

fn find_call_arg_label_at(
    tree: &SyntaxTree,
    current_module: Option<&str>,
    bindings: &ModuleBindings,
    tok_span: Span,
) -> Option<(CallTarget, String)> {
    let ast = tree.ast.as_ref()?;
    let mut matched = None;
    visit_all_calls_in_stmts(&ast.statements, &mut |callee, arguments| {
        if matched.is_some() {
            return;
        }
        for arg in arguments {
            if let Some(label) = arg.label.as_deref()
                && arg.span.start <= tok_span.start
                && tok_span.end <= arg.value.span.start
                && argument_label_span(tree, arg) == Some(tok_span)
                && let Some(target) = infer_call_target(
                    tree,
                    None,
                    None,
                    current_module,
                    bindings,
                    callee,
                    callee.span.start,
                )
            {
                matched = Some((target, label.to_string()));
                return;
            }
        }
    });
    matched
}

fn is_call_arg_label_span(tree: &SyntaxTree, tok_span: Span) -> bool {
    let Some(ast) = tree.ast.as_ref() else {
        return false;
    };
    let mut found = false;
    visit_all_calls_in_stmts(&ast.statements, &mut |_, arguments| {
        if found {
            return;
        }
        for arg in arguments {
            if arg.label.is_some()
                && arg.span.start <= tok_span.start
                && tok_span.end <= arg.value.span.start
                && argument_label_span(tree, arg) == Some(tok_span)
            {
                found = true;
                return;
            }
        }
    });
    found
}

fn find_context_param_owner_for_decl(
    tree: &SyntaxTree,
    stmts: &[Stmt],
    owner_type: Option<String>,
    name: &str,
    decl_span: Span,
    cursor_offset: usize,
) -> Option<(Option<String>, String, bool, bool)> {
    for stmt in stmts {
        match stmt {
            Stmt::Function {
                name: fn_name,
                exported,
                context_parameters,
                ..
            } => {
                for p in context_parameters {
                    if p.name == name && ident_span_in_range(tree, p.span, name) == decl_span {
                        let in_type_annotation = p
                            .ty
                            .as_ref()
                            .is_some_and(|ty| ty.span.start <= cursor_offset && cursor_offset <= ty.span.end);
                        return Some((owner_type, fn_name.clone(), *exported, in_type_annotation));
                    }
                }
            }
            Stmt::Extend {
                target, methods, ..
            } => {
                if let Some(found) = find_context_param_owner_for_decl(
                    tree,
                    methods,
                    type_expr_head_name(target),
                    name,
                    decl_span,
                    cursor_offset,
                ) {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    None
}

fn classify_context_param_target(
    tree: &SyntaxTree,
    current_module: Option<&str>,
    name: &str,
    tok_span: Span,
    byte_offset: usize,
) -> Option<(NavTarget, Span)> {
    let ast = tree.ast.as_ref()?;
    let decl_span = local_declaration(tree, name, byte_offset)?;
    let (owner_type, callable_name, exported, in_type_annotation) =
        find_context_param_owner_for_decl(tree, &ast.statements, None, name, decl_span, byte_offset)?;
    if in_type_annotation {
        return None;
    }
    Some((
        NavTarget::ContextParam {
            defining_module: current_module.map(str::to_string),
            owner_type,
            callable_name,
            exported,
            param_name: name.to_string(),
            decl_span,
        },
        tok_span,
    ))
}

fn find_context_param_decl_in_tree(
    tree: &SyntaxTree,
    owner_type: Option<&str>,
    callable_name: &str,
    exported_only: bool,
    param_name: &str,
    match_extend: bool,
) -> Option<(Option<String>, bool, Span)> {
    let ast = tree.ast.as_ref()?;
    for stmt in &ast.statements {
        match stmt {
            Stmt::Function {
                name,
                exported,
                context_parameters,
                ..
            } if !match_extend
                && owner_type.is_none()
                && name == callable_name
                && (!exported_only || *exported) =>
            {
                if let Some(p) = context_parameters.iter().find(|p| p.name == param_name) {
                    return Some((None, *exported, ident_span_in_range(tree, p.span, param_name)));
                }
            }
            Stmt::Extend {
                target, methods, ..
            } if match_extend => {
                let target_head = type_expr_head_name(target);
                if let Some(wanted_owner) = owner_type
                    && target_head.as_deref() != Some(wanted_owner)
                {
                    continue;
                }
                for method in methods {
                    if let Stmt::Function {
                        name,
                        exported,
                        context_parameters,
                        ..
                    } = method
                        && name == callable_name
                        && (!exported_only || *exported)
                        && let Some(p) = context_parameters.iter().find(|p| p.name == param_name)
                    {
                        return Some((
                            target_head,
                            *exported,
                            ident_span_in_range(tree, p.span, param_name),
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn resolve_context_param_from_call_label(
    provider: &impl ProjectTreeProvider,
    current_path: &str,
    current_tree: &SyntaxTree,
    current_module: Option<&str>,
    callee: &CallTarget,
    label: &str,
) -> Option<ResolvedContextParam> {
    match callee {
        CallTarget::LocalOrImported {
            imported_module: None,
            name,
        } => {
            let (owner_type, exported, decl_span) =
                find_context_param_decl_in_tree(current_tree, None, name, false, label, false)?;
            Some(ResolvedContextParam {
                def_path: current_path.to_string(),
                def_module: current_module.map(str::to_string),
                owner_type,
                callable_name: name.clone(),
                exported,
                param_name: label.to_string(),
                decl_span,
            })
        }
        CallTarget::LocalOrImported {
            imported_module: Some(canon_mod),
            name,
        }
        | CallTarget::ModuleMember {
            canonical_module: canon_mod,
            member: name,
        } => {
            if let Some(target_path) = provider.resolve_module_path(canon_mod) {
                return with_tree(provider, &target_path, |cmod, target_tree| {
                    find_context_param_decl_in_tree(target_tree, None, name, false, label, false)
                        .map(|(owner_type, exported, decl_span)| ResolvedContextParam {
                            def_path: target_path.clone(),
                            def_module: cmod
                                .map(str::to_string)
                                .or_else(|| Some(canon_mod.clone())),
                            owner_type,
                            callable_name: name.clone(),
                            exported,
                            param_name: label.to_string(),
                            decl_span,
                        })
                })
                .flatten();
            }
            for bp in provider.resolve_builtin_module_paths(canon_mod) {
                if let Some((cmod, btree)) = provider.builtin_tree(&bp)
                    && let Some((owner_type, exported, decl_span)) =
                        find_context_param_decl_in_tree(btree, None, name, false, label, false)
                {
                    return Some(ResolvedContextParam {
                        def_path: bp,
                        def_module: cmod.map(str::to_string).or_else(|| Some(canon_mod.clone())),
                        owner_type,
                        callable_name: name.clone(),
                        exported,
                        param_name: label.to_string(),
                        decl_span,
                    });
                }
            }
            None
        }
        CallTarget::MemberMethod { receiver, method } => {
            if let Some(recv) = receiver.as_deref() {
                if let Some((owner_type, exported, decl_span)) = find_context_param_decl_in_tree(
                    current_tree,
                    Some(recv),
                    method,
                    false,
                    label,
                    true,
                ) {
                    return Some(ResolvedContextParam {
                        def_path: current_path.to_string(),
                        def_module: current_module.map(str::to_string),
                        owner_type,
                        callable_name: method.clone(),
                        exported,
                        param_name: label.to_string(),
                        decl_span,
                    });
                }
                for other_path in provider.all_project_paths() {
                    if other_path == current_path {
                        continue;
                    }
                    if let Some((_, src)) = provider.module_source(&other_path)
                        && (!src.contains(method) || !src.contains(label) || !src.contains(recv))
                    {
                        continue;
                    }
                    if let Some(Some(resolved)) = with_tree(provider, &other_path, |cmod, t| {
                        find_context_param_decl_in_tree(t, Some(recv), method, true, label, true)
                            .map(|(owner_type, exported, decl_span)| ResolvedContextParam {
                                def_path: other_path.clone(),
                                def_module: cmod.map(str::to_string),
                                owner_type,
                                callable_name: method.clone(),
                                exported,
                                param_name: label.to_string(),
                                decl_span,
                            })
                    }) {
                        return Some(resolved);
                    }
                }
            }
            if let Some((owner_type, exported, decl_span)) =
                find_context_param_decl_in_tree(current_tree, None, method, false, label, true)
            {
                return Some(ResolvedContextParam {
                    def_path: current_path.to_string(),
                    def_module: current_module.map(str::to_string),
                    owner_type,
                    callable_name: method.clone(),
                    exported,
                    param_name: label.to_string(),
                    decl_span,
                });
            }
            for other_path in provider.all_project_paths() {
                if other_path == current_path {
                    continue;
                }
                if let Some((_, src)) = provider.module_source(&other_path)
                    && (!src.contains(method) || !src.contains(label))
                {
                    continue;
                }
                if let Some(Some(resolved)) = with_tree(provider, &other_path, |cmod, t| {
                    find_context_param_decl_in_tree(t, None, method, true, label, true).map(
                        |(owner_type, exported, decl_span)| ResolvedContextParam {
                            def_path: other_path.clone(),
                            def_module: cmod.map(str::to_string),
                            owner_type,
                            callable_name: method.clone(),
                            exported,
                            param_name: label.to_string(),
                            decl_span,
                        },
                    )
                }) {
                    return Some(resolved);
                }
            }
            for bp in provider.builtin_paths() {
                if let Some((cmod, btree)) = provider.builtin_tree(&bp)
                    && let Some((owner_type, exported, decl_span)) = find_context_param_decl_in_tree(
                        btree,
                        receiver.as_deref(),
                        method,
                        false,
                        label,
                        true,
                    )
                {
                    return Some(ResolvedContextParam {
                        def_path: bp,
                        def_module: cmod.map(str::to_string),
                        owner_type,
                        callable_name: method.clone(),
                        exported,
                        param_name: label.to_string(),
                        decl_span,
                    });
                }
            }
            None
        }
    }
}

fn call_matches_context_param(
    path: &str,
    target: &CallTarget,
    resolved: &ResolvedContextParam,
) -> bool {
    if resolved.owner_type.is_none() {
        match target {
            CallTarget::LocalOrImported {
                imported_module: None,
                name,
            } => name == &resolved.callable_name && path == resolved.def_path,
            CallTarget::LocalOrImported {
                imported_module: Some(canon_mod),
                name,
            }
            | CallTarget::ModuleMember {
                canonical_module: canon_mod,
                member: name,
            } => {
                name == &resolved.callable_name
                    && resolved
                        .def_module
                        .as_deref()
                        .is_some_and(|dm| same_module_name(canon_mod, dm))
            }
            CallTarget::MemberMethod { .. } => false,
        }
    } else {
        match target {
            CallTarget::MemberMethod { receiver, method } => {
                method == &resolved.callable_name
                    && (path == resolved.def_path || resolved.exported)
                    && (receiver.is_none() || receiver.as_deref() == resolved.owner_type.as_deref())
            }
            _ => false,
        }
    }
}

fn collect_context_override_labels_in_tree(
    provider: &impl ProjectTreeProvider,
    path: &str,
    tree: &SyntaxTree,
    current_module: Option<&str>,
    resolved: &ResolvedContextParam,
    out: &mut Vec<NavigationLocation>,
) {
    let source = tree.source.as_ref();
    if !source.contains(&resolved.param_name) || !source.contains(&resolved.callable_name) {
        return;
    }
    let nt = non_trivia_tokens(tree);
    let bindings = collect_module_bindings(source, &nt, current_module);
    if let Some(ast) = tree.ast.as_ref() {
        visit_all_calls_in_stmts(&ast.statements, &mut |callee, arguments| {
            let mut matched_spans = Vec::new();
            for arg in arguments {
                if arg.label.as_deref() == Some(resolved.param_name.as_str())
                    && let Some(label_span) = argument_label_span(tree, arg)
                {
                    matched_spans.push(label_span);
                }
            }
            if matched_spans.is_empty() {
                return;
            }
            if let Some(target) = infer_call_target(
                tree,
                None,
                Some(provider),
                current_module,
                &bindings,
                callee,
                callee.span.start,
            ) && call_matches_context_param(path, &target, resolved)
            {
                for span in matched_spans {
                    out.push(location_from_span(path, source, span));
                }
            }
        });
    }

    // Also inspect calls inside `f"{...}"` interpolations.
    let mut pending: Vec<Span> = tree
        .tokens
        .iter()
        .filter(|t| matches!(t.kind, TokenKind::Literal { .. }))
        .map(|t| t.span)
        .collect();
    while let Some(lit_span) = pending.pop() {
        for interp in crate::strings::scan_string_interpolations(source, lit_span) {
            let frag_src = &source[interp.inner_start..interp.inner_end];
            if !frag_src.contains(&resolved.param_name) || !frag_src.contains(&resolved.callable_name) {
                continue;
            }
            let frag_tree = SyntaxTree::parse(frag_src);
            if let Some(frag_ast) = frag_tree.ast.as_ref() {
                visit_all_calls_in_stmts(&frag_ast.statements, &mut |callee, arguments| {
                    let mut matched_spans = Vec::new();
                    for arg in arguments {
                        if arg.label.as_deref() == Some(resolved.param_name.as_str())
                            && let Some(label_span) = argument_label_span(&frag_tree, arg)
                        {
                            matched_spans.push(Span {
                                start: interp.inner_start + label_span.start,
                                end: interp.inner_start + label_span.end,
                            });
                        }
                    }
                    if matched_spans.is_empty() {
                        return;
                    }
                    if let Some(target) = infer_call_target(
                        &frag_tree,
                        tree.ast.as_ref(),
                        Some(provider),
                        current_module,
                        &bindings,
                        callee,
                        callee.span.start,
                    ) && call_matches_context_param(path, &target, resolved)
                    {
                        for span in matched_spans {
                            out.push(location_from_span(path, source, span));
                        }
                    }
                });
            }
        }
    }
}

fn collect_context_param_body_refs(
    def_path: &str,
    def_tree: &SyntaxTree,
    resolved: &ResolvedContextParam,
    out: &mut Vec<NavigationLocation>,
) {
    let source = def_tree.source.as_ref();
    let interpolations = interpolation_tokens(def_tree);
    let mut nt = non_trivia_tokens(def_tree);
    if !interpolations.is_empty() {
        nt.extend(&interpolations);
        nt.sort_by_key(|token| token.span.start);
    }
    let Some(ast) = def_tree.ast.as_ref() else {
        return;
    };
    for (i, tok) in nt.iter().enumerate() {
        if tok.kind != TokenKind::Ident
            || &source[tok.span.start..tok.span.end] != resolved.param_name
        {
            continue;
        }
        if at_module_chain_at(source, &nt, i).is_some() {
            continue;
        }
        let prev_is_dot = i
            .checked_sub(1)
            .is_some_and(|p| nt[p].kind == TokenKind::Dot);
        if prev_is_dot {
            continue;
        }
        if is_call_arg_label_span(def_tree, tok.span) {
            continue;
        }
        if local_declaration(def_tree, &resolved.param_name, tok.span.start)
            == Some(resolved.decl_span)
        {
            if let Some((_, _, _, in_type_annotation)) = find_context_param_owner_for_decl(
                def_tree,
                &ast.statements,
                None,
                &resolved.param_name,
                resolved.decl_span,
                tok.span.start,
            ) && in_type_annotation
            {
                continue;
            }
            out.push(location_from_span(def_path, source, tok.span));
        }
    }
}

fn classify_target(
    tree: &SyntaxTree,
    current_module: Option<&str>,
    byte_offset: usize,
) -> Option<(NavTarget, Span)> {
    let source = tree.source.as_ref();
    let nt = non_trivia_tokens(tree);
    let pos = find_token_pos(&nt, byte_offset)?;

    // 1. `@module.path` reference
    if let Some((_, _, span, raw_ref)) = at_module_chain_at(source, &nt, pos) {
        let resolved = resolve_module_ref(current_module, &raw_ref);
        return Some((NavTarget::Module(resolved), span));
    }

    let tok = nt[pos];
    if tok.kind != TokenKind::Ident {
        return None;
    }
    let name = &source[tok.span.start..tok.span.end];
    if NAV_IGNORED_KEYWORDS.contains(&name) {
        return None;
    }

    let bindings = collect_module_bindings(source, &nt, current_module);

    // 2. Destructuring import item: `let .{ name } = @mod` or `= alias`.
    if let Some(target_mod) =
        find_destructuring_import_module(source, &nt, pos, &bindings.aliases, current_module)
    {
        return Some((
            NavTarget::ModuleMember {
                canonical_module: target_mod,
                member: name.to_string(),
            },
            tok.span,
        ));
    }

    // 3. Member access (`.member`)
    let prev_is_dot = pos
        .checked_sub(1)
        .is_some_and(|p| nt[p].kind == TokenKind::Dot);
    if prev_is_dot {
        let dot_pos = pos - 1;
        // `@mod.member`
        if dot_pos >= 1
            && let Some((_, _, _, raw_mod)) = at_module_chain_at(source, &nt, dot_pos - 1)
        {
            let resolved_mod = resolve_module_ref(current_module, &raw_mod);
            return Some((
                NavTarget::ModuleMember {
                    canonical_module: resolved_mod,
                    member: name.to_string(),
                },
                tok.span,
            ));
        }
        // `alias.member` or `Self.Assoc`
        if let Some(recv_tok) = dot_pos.checked_sub(1).map(|p| nt[p])
            && recv_tok.kind == TokenKind::Ident
        {
            let recv = &source[recv_tok.span.start..recv_tok.span.end];
            if let Some(assoc_target) = classify_associated_type_target(
                tree,
                true,
                Some(recv),
                name,
                tok.span,
                byte_offset,
            ) {
                return Some(assoc_target);
            }
            if let Some(target_mod) = bindings.aliases.get(recv) {
                return Some((
                    NavTarget::ModuleMember {
                        canonical_module: target_mod.clone(),
                        member: name.to_string(),
                    },
                    tok.span,
                ));
            }
        }
        let receiver = fluent_chain_root_ident(source, &nt, dot_pos).map(|root| {
            let mut hint = None;
            if let Some(ast) = &tree.ast {
                crate::scope::visible_bindings(&ast.statements, byte_offset, &mut |name, ty, value| {
                    if name == root {
                        hint = ty.and_then(type_expr_head_name)
                            .or_else(|| value.and_then(infer_expr_receiver_hint));
                    }
                });
                if hint.is_none() {
                    let resolved = crate::scope::resolved_binding_types_at(
                        &ast.statements,
                        source,
                        byte_offset,
                        &|_| None,
                    );
                    if let Some((Some(head), _)) = resolved.get(root) {
                        hint = Some(head.clone());
                    }
                }
                let smart_casts =
                    crate::scope::smart_casts_at(&ast.statements, source, byte_offset, &|_| None);
                if let Some(sc) = smart_casts.get(root)
                    && let Some(narrowed_head) = &sc.head
                {
                    hint = Some(narrowed_head.clone());
                }
            }
            hint.unwrap_or_else(|| root.to_string())
        });
        return Some((
            NavTarget::MemberMethod {
                receiver,
                method: name.to_string(),
            },
            tok.span,
        ));
    }

    if let Some(assoc_target) =
        classify_associated_type_target(tree, false, None, name, tok.span, byte_offset)
    {
        return Some(assoc_target);
    }

    // 3b. Explicit call argument label (`current(theme: 1)`).
    if let Some((callee, label)) = find_call_arg_label_at(tree, current_module, &bindings, tok.span)
    {
        return Some((NavTarget::CallArgLabel { callee, label }, tok.span));
    }

    // 3c. `@:context(...)` parameter declaration or unshadowed body reference.
    if let Some(ctx_target) =
        classify_context_param_target(tree, current_module, name, tok.span, byte_offset)
    {
        return Some(ctx_target);
    }

    // 4. Module alias identifier (`let alias = @mod` or `alias.foo()`)
    if let Some(target_mod) = bindings.aliases.get(name) {
        return Some((NavTarget::Module(target_mod.clone()), tok.span));
    }

    // 5. Imported member identifier used unqualified in body (`let .{ helper } = @mod; helper()`).
    if let Some(target_mod) = bindings.imported_members.get(name) {
        return Some((
            NavTarget::ModuleMember {
                canonical_module: target_mod.clone(),
                member: name.to_string(),
            },
            tok.span,
        ));
    }

    // 6. Exported top-level declaration in the current file (so Find References works cross-file!).
    if let Some(cur_mod) = current_module
        && find_top_level_decl_span(tree, name, true).is_some()
    {
        return Some((
            NavTarget::ModuleMember {
                canonical_module: cur_mod.to_string(),
                member: name.to_string(),
            },
            tok.span,
        ));
    }

    Some((NavTarget::LocalSymbol(name.to_string()), tok.span))
}

/// Abstracts project-wide file lookup (authoritative open buffers + indexed closed files).
fn same_module_name(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let a_norm = a.strip_prefix("scripts.").unwrap_or(a);
    let b_norm = b.strip_prefix("scripts.").unwrap_or(b);
    !a_norm.is_empty() && a_norm == b_norm
}

pub(crate) trait ProjectTreeProvider {
    fn open_tree(&self, path: &str) -> Option<(Option<&str>, &SyntaxTree)>;
    fn resolve_module_path(&self, canonical_module: &str) -> Option<String>;
    fn module_source(&self, path: &str) -> Option<(Option<&str>, Arc<str>)>;
    fn all_project_paths(&self) -> Vec<String>;
    fn builtin_paths(&self) -> Vec<String>;
    fn builtin_tree(&self, path: &str) -> Option<(Option<&str>, &SyntaxTree)>;
    fn resolve_builtin_module_paths(&self, canonical_module: &str) -> Vec<String>;
    fn host_symbols(&self) -> &[CompletionSymbol];
}

/// Keep the containing document for previews, but resolve names in the
/// expression's lexical scope using the same offsets as hover/completion.
fn interpolation_tree(tree: &SyntaxTree, cursor: usize) -> Option<SyntaxTree> {
    let mut inner = None;
    loop {
        let current = inner.as_ref().unwrap_or(tree);
        let Some((literal, interpolation)) = crate::strings::interpolation_at(current, cursor) else {
            return inner;
        };
        inner = Some(SyntaxTree::parse(crate::strings::virtual_source_for_interpolation(
            &current.source, literal, interpolation,
        )));
    }
}

pub(crate) fn symbol_name_at(
    provider: &impl ProjectTreeProvider,
    path: &str,
    byte_offset: usize,
) -> Option<String> {
    let (current_module, tree) = provider.open_tree(path)?;
    let projection = interpolation_tree(tree, byte_offset);
    let (target, _) = classify_target(projection.as_ref().unwrap_or(tree), current_module, byte_offset)?;
    Some(match target {
        NavTarget::Module(m) => format!("@{m}"),
        NavTarget::ModuleMember { member, .. } => member,
        NavTarget::MemberMethod { method, .. } => method,
        NavTarget::AssociatedType { assoc_name, .. } => assoc_name,
        NavTarget::ContextParam { param_name, .. } => param_name,
        NavTarget::CallArgLabel { label, .. } => label,
        NavTarget::LocalSymbol(name) => name,
    })
}

fn resolve_builtin_member(
    provider: &impl ProjectTreeProvider,
    current_path: &str,
    origin_span: Span,
    receiver: Option<&str>,
    method: &str,
) -> Option<NavigationLocation> {
    if let Some(recv) = receiver {
        // 1. Direct built-in namespace module lookup (`scene.hideCharacters`, `story.goto`, `profile.read`, `ui.set`, ...).
        for bp in provider.resolve_builtin_module_paths(recv) {
            if let Some((_, btree)) = provider.builtin_tree(&bp)
                && let Some(span) = find_top_level_decl_span(btree, method, false)
                    .or_else(|| find_extend_method_span(btree, method, false))
                && !(bp == current_path && span == origin_span)
            {
                return Some(location_from_span(&bp, btree.source.as_ref(), span));
            }
        }

        // 2. Typed `extend <ReceiverType> { fn <method> }` lookup (e.g. `char` -> `Actor`, `bg` -> `BackgroundBuilder`).
        let target_type = fluent_constructor_builder_type(recv).unwrap_or(recv);
        for bp in provider.builtin_paths() {
            if let Some((_, btree)) = provider.builtin_tree(&bp)
                && let Some(span) = find_extend_method_for_type_span(btree, target_type, method)
                && !(bp == current_path && span == origin_span)
            {
                return Some(location_from_span(&bp, btree.source.as_ref(), span));
            }
        }
    }

    // 3. Fallback: any built-in `extend` method matching `method`.
    for bp in provider.builtin_paths() {
        if let Some((_, btree)) = provider.builtin_tree(&bp)
            && let Some(span) = find_extend_method_span(btree, method, false)
            && !(bp == current_path && span == origin_span)
        {
            return Some(location_from_span(&bp, btree.source.as_ref(), span));
        }
    }
    None
}

fn resolve_builtin_global_or_module(
    provider: &impl ProjectTreeProvider,
    current_tree: &SyntaxTree,
    current_path: &str,
    byte_offset: usize,
    origin_span: Span,
    name: &str,
) -> Option<NavigationLocation> {
    let builtin_paths = provider.builtin_paths();

    // 0. Implicit-receiver trailing block call (e.g. `option("A")` inside `choice("Pick") { ... }`).
    let nt = non_trivia_tokens(current_tree);
    if let Some(recv_type) =
        enclosing_implicit_receiver_type(current_tree, &nt, byte_offset, provider.host_symbols())
    {
        for bp in &builtin_paths {
            if let Some((_, btree)) = provider.builtin_tree(bp)
                && let Some(span) = find_extend_method_for_type_span(btree, &recv_type, name)
                && !(bp == current_path && span == origin_span)
            {
                return Some(location_from_span(bp, btree.source.as_ref(), span));
            }
        }
    }

    // 1. Prefer top-level declarations in global built-in files (e.g. `dialogue.hks`, `ui.hks`, `core.hks`).
    for pass in [0u8, 1u8] {
        for bp in &builtin_paths {
            let Some((cmod, btree)) = provider.builtin_tree(bp) else {
                continue;
            };
            let is_global_file = cmod.is_none();
            if (pass == 0 && !is_global_file) || (pass == 1 && is_global_file) {
                continue;
            }
            if let Some(span) = find_top_level_decl_span(btree, name, false)
                && !(bp == current_path && span == origin_span)
            {
                return Some(location_from_span(bp, btree.source.as_ref(), span));
            }
        }
    }

    // 2. Built-in namespace/module identifier (`scene`, `audio`, `movie`, `storage`, `story`, `clock`, `printer`, `stage`, `profile`, `ui`).
    for bp in provider.resolve_builtin_module_paths(name) {
        if bp == current_path {
            continue;
        }
        if let Some((_, btree)) = provider.builtin_tree(&bp) {
            return Some(location_from_span(
                &bp,
                btree.source.as_ref(),
                Span { start: 0, end: 0 },
            ));
        }
    }

    None
}

fn with_tree<R>(
    provider: &impl ProjectTreeProvider,
    path: &str,
    f: impl FnOnce(Option<&str>, &SyntaxTree) -> R,
) -> Option<R> {
    if let Some((canonical, tree)) = provider.open_tree(path) {
        return Some(f(canonical, tree));
    }
    let (canonical, source) = provider.module_source(path)?;
    let parsed = SyntaxTree::parse(source);
    Some(f(canonical, &parsed))
}

pub(crate) fn goto_definition(
    provider: &impl ProjectTreeProvider,
    path: &str,
    byte_offset: usize,
) -> Option<NavigationLocation> {
    let (current_module, tree) = provider.open_tree(path)?;
    let original = tree;
    let projection = interpolation_tree(tree, byte_offset);
    let tree = projection.as_ref().unwrap_or(original);
    let (target, origin_span) = classify_target(tree, current_module, byte_offset)?;

    match target {
        NavTarget::Module(canonical_module) => {
            if let Some(target_path) = provider.resolve_module_path(&canonical_module) {
                return with_tree(provider, &target_path, |_, target_tree| {
                    location_from_span(
                        &target_path,
                        target_tree.source.as_ref(),
                        Span { start: 0, end: 0 },
                    )
                });
            }
            for bp in provider.resolve_builtin_module_paths(&canonical_module) {
                if let Some((_, btree)) = provider.builtin_tree(&bp) {
                    return Some(location_from_span(
                        &bp,
                        btree.source.as_ref(),
                        Span { start: 0, end: 0 },
                    ));
                }
            }
            None
        }
        NavTarget::ModuleMember {
            canonical_module,
            member,
        } => {
            if let Some(target_path) = provider.resolve_module_path(&canonical_module) {
                return with_tree(provider, &target_path, |_, target_tree| {
                    let decl_span = find_top_level_decl_span(target_tree, &member, false)
                        .or_else(|| find_extend_method_span(target_tree, &member, false))
                        .unwrap_or(Span { start: 0, end: 0 });
                    location_from_span(&target_path, target_tree.source.as_ref(), decl_span)
                })
                .filter(|loc| !(loc.path == path && loc.span == origin_span));
            }
            for bp in provider.resolve_builtin_module_paths(&canonical_module) {
                if let Some((_, btree)) = provider.builtin_tree(&bp)
                    && let Some(decl_span) = find_top_level_decl_span(btree, &member, false)
                        .or_else(|| find_extend_method_span(btree, &member, false))
                    && !(bp == path && decl_span == origin_span)
                {
                    return Some(location_from_span(&bp, btree.source.as_ref(), decl_span));
                }
            }
            None
        }
        NavTarget::MemberMethod { receiver, method } => {
            if let Some(recv) = receiver.as_deref() {
                if let Some(span) = find_extend_method_for_type_span(tree, recv, &method)
                    .or_else(|| find_struct_field_span(tree, recv, &method))
                    && span != origin_span
                {
                    return Some(location_from_span(path, tree.source.as_ref(), span));
                }
                for other_path in provider.all_project_paths() {
                    if other_path == path {
                        continue;
                    }
                    if let Some((_, src)) = provider.module_source(&other_path)
                        && (!src.contains(&method) || !src.contains(recv))
                    {
                        continue;
                    }
                    if let Some(Some(loc)) = with_tree(provider, &other_path, |_, t| {
                        find_extend_method_for_type_span(t, recv, &method)
                            .or_else(|| find_struct_field_span(t, recv, &method))
                            .map(|span| location_from_span(&other_path, t.source.as_ref(), span))
                    }) {
                        return Some(loc);
                    }
                }
            }
            if let Some(span) = find_extend_method_span(tree, &method, false)
                && span != origin_span
            {
                return Some(location_from_span(path, tree.source.as_ref(), span));
            }
            for other_path in provider.all_project_paths() {
                if other_path == path {
                    continue;
                }
                if let Some((_, src)) = provider.module_source(&other_path)
                    && !src.contains(&method)
                {
                    continue;
                }
                if let Some(Some(loc)) = with_tree(provider, &other_path, |_, t| {
                    find_extend_method_span(t, &method, true)
                        .map(|span| location_from_span(&other_path, t.source.as_ref(), span))
                }) {
                    return Some(loc);
                }
            }
            resolve_builtin_member(provider, path, origin_span, receiver.as_deref(), &method)
        }
        NavTarget::AssociatedType {
            enclosing_span,
            protocol_name,
            on_extend_binding_decl,
            assoc_name,
        } => {
            if !on_extend_binding_decl
                && let Some(ast) = tree.ast.as_ref()
            {
                for stmt in &ast.statements {
                    if let Stmt::Extend { methods, span, .. } = stmt
                        && *span == enclosing_span
                    {
                        for member in methods {
                            if let Stmt::TypeAlias {
                                name,
                                span: alias_span,
                                ..
                            } = member
                                && name == &assoc_name
                            {
                                let decl_span =
                                    ident_span_in_range(tree, *alias_span, &assoc_name);
                                if decl_span != origin_span {
                                    return Some(location_from_span(
                                        path,
                                        original.source.as_ref(),
                                        decl_span,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            if let Some(proto) = protocol_name.as_deref() {
                if let Some(decl_span) =
                    find_protocol_associated_type_span(tree, proto, &assoc_name)
                    && decl_span != origin_span
                {
                    return Some(location_from_span(path, original.source.as_ref(), decl_span));
                }
                for bp in provider.builtin_paths() {
                    if let Some((_, btree)) = provider.builtin_tree(&bp)
                        && let Some(decl_span) =
                            find_protocol_associated_type_span(btree, proto, &assoc_name)
                        && !(bp == path && decl_span == origin_span)
                    {
                        return Some(location_from_span(&bp, btree.source.as_ref(), decl_span));
                    }
                }
            }
            None
        }
        NavTarget::ContextParam { decl_span, .. } => {
            if decl_span == origin_span {
                return None;
            }
            Some(location_from_span(path, original.source.as_ref(), decl_span))
        }
        NavTarget::CallArgLabel { callee, label } => {
            let resolved = resolve_context_param_from_call_label(
                provider,
                path,
                tree,
                current_module,
                &callee,
                &label,
            )?;
            if resolved.def_path == path {
                if resolved.decl_span == origin_span {
                    return None;
                }
                return Some(location_from_span(
                    path,
                    original.source.as_ref(),
                    resolved.decl_span,
                ));
            }
            if let Some((_, btree)) = provider.builtin_tree(&resolved.def_path) {
                return Some(location_from_span(
                    &resolved.def_path,
                    btree.source.as_ref(),
                    resolved.decl_span,
                ));
            }
            with_tree(provider, &resolved.def_path, |_, def_tree| {
                location_from_span(
                    &resolved.def_path,
                    def_tree.source.as_ref(),
                    resolved.decl_span,
                )
            })
        }
        NavTarget::LocalSymbol(name) => {
            if let Some(ast) = tree.ast.as_ref() {
                if let Some(decl_span) =
                    find_local_decl_span_in_stmts(tree, &ast.statements, &name, byte_offset, false)
                {
                    if decl_span == origin_span {
                        return None;
                    }
                    return Some(location_from_span(path, original.source.as_ref(), decl_span));
                }
            } else if let Some(decl_span) = find_token_top_level_decl_span(tree, &name) {
                if decl_span == origin_span {
                    return None;
                }
                return Some(location_from_span(path, original.source.as_ref(), decl_span));
            }
            resolve_builtin_global_or_module(provider, tree, path, byte_offset, origin_span, &name)
        }
    }
}

// Add only executable interpolation tokens, keeping literal text out of
// name searches. Tokenize each fragment locally to avoid reparsing the
// entire file for every interpolated string.
fn interpolation_tokens(tree: &SyntaxTree) -> Vec<SyntaxToken> {
    let mut result = Vec::new();
    let mut pending: Vec<_> = tree.tokens.iter()
        .filter(|token| matches!(token.kind, TokenKind::Literal { .. }))
        .map(|token| token.span)
        .collect();
    while let Some(span) = pending.pop() {
        for interpolation in crate::strings::scan_string_interpolations(&tree.source, span) {
            let mut offset = interpolation.inner_start;
            for token in hiraku_script::lex::tokenize(&tree.source[offset..interpolation.inner_end]) {
                let span = Span::new(offset, token.len);
                offset = span.end;
                if matches!(token.kind, TokenKind::Literal { .. }) {
                    pending.push(span);
                }
                if !is_trivia(token.kind) {
                    result.push(SyntaxToken { kind: token.kind, span });
                }
            }
        }
    }
    result
}

/// Collects all reference locations matching `target` inside a single `SyntaxTree`.
fn collect_refs_in_tree(
    path: &str,
    tree: &SyntaxTree,
    current_module: Option<&str>,
    target: &NavTarget,
    out: &mut Vec<NavigationLocation>,
) {
    let source = tree.source.as_ref();
    let interpolations = interpolation_tokens(tree);
    let mut nt = non_trivia_tokens(tree);
    if !interpolations.is_empty() {
        nt.extend(&interpolations);
        nt.sort_by_key(|token| token.span.start);
    }
    let bindings = collect_module_bindings(source, &nt, current_module);

    match target {
        NavTarget::Module(target_mod) => {
            let mut i = 0usize;
            while i < nt.len() {
                if nt[i].kind == TokenKind::At
                    && let Some((_, end_i, span, raw_ref)) = at_module_chain_at(source, &nt, i)
                {
                    if same_module_name(&resolve_module_ref(current_module, &raw_ref), target_mod) {
                        out.push(location_from_span(path, source, span));
                    }
                    i = end_i;
                    continue;
                }
                if nt[i].kind == TokenKind::Ident {
                    let name = &source[nt[i].span.start..nt[i].span.end];
                    if bindings
                        .aliases
                        .get(name)
                        .is_some_and(|m| same_module_name(m, target_mod))
                        && !i.checked_sub(1).is_some_and(|p| nt[p].kind == TokenKind::Dot)
                    {
                        out.push(location_from_span(path, source, nt[i].span));
                    }
                }
                i += 1;
            }
        }
        NavTarget::ModuleMember {
            canonical_module,
            member,
        } => {
            let in_defining_module =
                current_module.is_some_and(|m| same_module_name(m, canonical_module));
            let imported_as_unqualified = bindings
                .imported_members
                .get(member)
                .is_some_and(|m| same_module_name(m, canonical_module));
            for (i, tok) in nt.iter().enumerate() {
                if tok.kind != TokenKind::Ident || &source[tok.span.start..tok.span.end] != member {
                    continue;
                }
                if at_module_chain_at(source, &nt, i).is_some() {
                    continue;
                }
                // Destructuring import site: `let .{ member } = @mod`
                if let Some(import_mod) = find_destructuring_import_module(
                    source,
                    &nt,
                    i,
                    &bindings.aliases,
                    current_module,
                ) {
                    if same_module_name(&import_mod, canonical_module) {
                        out.push(location_from_span(path, source, tok.span));
                    }
                    continue;
                }
                let prev_is_dot = i
                    .checked_sub(1)
                    .is_some_and(|p| nt[p].kind == TokenKind::Dot);
                if prev_is_dot {
                    let dot_pos = i - 1;
                    // `@mod.member`
                    if dot_pos >= 1
                        && let Some((_, _, _, raw_mod)) = at_module_chain_at(source, &nt, dot_pos - 1)
                    {
                        if same_module_name(
                            &resolve_module_ref(current_module, &raw_mod),
                            canonical_module,
                        ) {
                            out.push(location_from_span(path, source, tok.span));
                        }
                        continue;
                    }
                    // `alias.member`
                    if let Some(recv_tok) = dot_pos.checked_sub(1).map(|p| nt[p])
                        && recv_tok.kind == TokenKind::Ident
                    {
                        let recv = &source[recv_tok.span.start..recv_tok.span.end];
                        if bindings
                            .aliases
                            .get(recv)
                            .is_some_and(|m| same_module_name(m, canonical_module))
                        {
                            out.push(location_from_span(path, source, tok.span));
                        }
                    }
                    continue;
                }
                // Unqualified usage inside the defining module OR after `let .{ member } = @mod`.
                if in_defining_module || imported_as_unqualified {
                    out.push(location_from_span(path, source, tok.span));
                }
            }
        }
        NavTarget::MemberMethod { method, .. } => {
            for (i, tok) in nt.iter().enumerate() {
                if tok.kind != TokenKind::Ident || &source[tok.span.start..tok.span.end] != method {
                    continue;
                }
                let prev_is_dot = i
                    .checked_sub(1)
                    .is_some_and(|p| nt[p].kind == TokenKind::Dot);
                let prev_is_fn = i
                    .checked_sub(1)
                    .is_some_and(|p| {
                        nt[p].kind == TokenKind::Ident
                            && &source[nt[p].span.start..nt[p].span.end] == "fn"
                    });
                if prev_is_dot || prev_is_fn {
                    out.push(location_from_span(path, source, tok.span));
                }
            }
        }
        NavTarget::AssociatedType {
            enclosing_span,
            protocol_name,
            assoc_name,
            ..
        } => {
            let matching_spans: Vec<Span> = tree
                .ast
                .as_ref()
                .map(|ast| {
                    ast.statements
                        .iter()
                        .filter_map(|stmt| match stmt {
                            Stmt::Protocol { name, span, .. }
                                if *span == *enclosing_span
                                    || protocol_name.as_deref() == Some(name.as_str()) =>
                            {
                                Some(*span)
                            }
                            Stmt::Extend { protocol, span, .. }
                                if *span == *enclosing_span
                                    || (protocol_name.is_some()
                                        && protocol.as_ref().and_then(type_expr_head_name)
                                            == *protocol_name) =>
                            {
                                Some(*span)
                            }
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_else(|| vec![*enclosing_span]);
            for (i, tok) in nt.iter().enumerate() {
                if tok.kind != TokenKind::Ident
                    || &source[tok.span.start..tok.span.end] != assoc_name
                {
                    continue;
                }
                if !matching_spans
                    .iter()
                    .any(|s| s.start <= tok.span.start && tok.span.end <= s.end)
                {
                    continue;
                }
                let is_self_proj = i >= 2
                    && nt[i - 1].kind == TokenKind::Dot
                    && nt[i - 2].kind == TokenKind::Ident
                    && &source[nt[i - 2].span.start..nt[i - 2].span.end] == "Self";
                let is_type_decl = i >= 1
                    && nt[i - 1].kind == TokenKind::Ident
                    && &source[nt[i - 1].span.start..nt[i - 1].span.end] == "type";
                if is_self_proj || is_type_decl {
                    out.push(location_from_span(path, source, tok.span));
                }
            }
        }
        NavTarget::ContextParam { .. } | NavTarget::CallArgLabel { .. } => {}
        NavTarget::LocalSymbol(name) => {
            for (i, tok) in nt.iter().enumerate() {
                if tok.kind != TokenKind::Ident || &source[tok.span.start..tok.span.end] != name {
                    continue;
                }
                if at_module_chain_at(source, &nt, i).is_some() {
                    continue;
                }
                let prev_is_dot = i
                    .checked_sub(1)
                    .is_some_and(|p| nt[p].kind == TokenKind::Dot);
                if !prev_is_dot && !is_call_arg_label_span(tree, tok.span) {
                    out.push(location_from_span(path, source, tok.span));
                }
            }
        }
    }
}

// For a reference inside a string, resolve declarations in the interpolation
// first. Parsing only that fragment keeps lookup independent of the file size.
fn local_declaration(tree: &SyntaxTree, name: &str, offset: usize) -> Option<Span> {
    if let Some((_, interp)) = crate::strings::interpolation_at(tree, offset) {
        let start = interp.inner_start;
        let fragment = SyntaxTree::parse(&tree.source[start..interp.inner_end]);
        if let Some(span) = local_declaration(&fragment, name, offset - start) {
            return Some(Span { start: start + span.start, end: start + span.end });
        }
    }
    find_local_decl_span_in_stmts(tree, &tree.ast.as_ref()?.statements, name, offset, false)
}

pub(crate) fn find_references(
    provider: &impl ProjectTreeProvider,
    path: &str,
    byte_offset: usize,
) -> Vec<NavigationLocation> {
    let Some((current_module, tree)) = provider.open_tree(path) else {
        return Vec::new();
    };
    let projection = interpolation_tree(tree, byte_offset);
    let Some((target, origin_span)) = classify_target(projection.as_ref().unwrap_or(tree), current_module, byte_offset) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    match &target {
        NavTarget::AssociatedType { .. } => {
            collect_refs_in_tree(path, tree, current_module, &target, &mut out);
        }
        NavTarget::ContextParam {
            defining_module,
            owner_type,
            callable_name,
            exported,
            param_name,
            decl_span,
        } => {
            let resolved = ResolvedContextParam {
                def_path: path.to_string(),
                def_module: defining_module.clone(),
                owner_type: owner_type.clone(),
                callable_name: callable_name.clone(),
                exported: *exported,
                param_name: param_name.clone(),
                decl_span: *decl_span,
            };
            collect_context_param_body_refs(path, tree, &resolved, &mut out);
            collect_context_override_labels_in_tree(
                provider,
                path,
                tree,
                current_module,
                &resolved,
                &mut out,
            );
            if resolved.exported {
                for p in provider.all_project_paths() {
                    if p == path {
                        continue;
                    }
                    if provider.open_tree(&p).is_none()
                        && let Some((_, src)) = provider.module_source(&p)
                        && (!src.contains(&resolved.param_name)
                            || !src.contains(&resolved.callable_name))
                    {
                        continue;
                    }
                    with_tree(provider, &p, |cmod, t| {
                        collect_context_override_labels_in_tree(
                            provider,
                            &p,
                            t,
                            cmod,
                            &resolved,
                            &mut out,
                        );
                    });
                }
            }
        }
        NavTarget::CallArgLabel { callee, label } => {
            let active_tree = projection.as_ref().unwrap_or(tree);
            let Some(resolved) = resolve_context_param_from_call_label(
                provider,
                path,
                active_tree,
                current_module,
                callee,
                label,
            ) else {
                return Vec::new();
            };
            if resolved.def_path == path {
                collect_context_param_body_refs(path, tree, &resolved, &mut out);
                collect_context_override_labels_in_tree(
                    provider,
                    path,
                    tree,
                    current_module,
                    &resolved,
                    &mut out,
                );
            } else {
                with_tree(provider, &resolved.def_path, |cmod, def_tree| {
                    collect_context_param_body_refs(&resolved.def_path, def_tree, &resolved, &mut out);
                    collect_context_override_labels_in_tree(
                        provider,
                        &resolved.def_path,
                        def_tree,
                        cmod,
                        &resolved,
                        &mut out,
                    );
                });
                collect_context_override_labels_in_tree(
                    provider,
                    path,
                    tree,
                    current_module,
                    &resolved,
                    &mut out,
                );
            }
            if resolved.exported {
                for p in provider.all_project_paths() {
                    if p == path || p == resolved.def_path {
                        continue;
                    }
                    if provider.open_tree(&p).is_none()
                        && let Some((_, src)) = provider.module_source(&p)
                        && (!src.contains(&resolved.param_name)
                            || !src.contains(&resolved.callable_name))
                    {
                        continue;
                    }
                    with_tree(provider, &p, |cmod, t| {
                        collect_context_override_labels_in_tree(
                            provider,
                            &p,
                            t,
                            cmod,
                            &resolved,
                            &mut out,
                        );
                    });
                }
            }
        }
        NavTarget::LocalSymbol(name) => {
            collect_refs_in_tree(path, tree, current_module, &target, &mut out);
            if let Some(decl) = local_declaration(tree, name, origin_span.start) {
                out.retain(|loc| local_declaration(tree, name, loc.span.start) == Some(decl));
            }
        }
        NavTarget::Module(target_mod) => {
            let leaf = target_mod.rsplit('.').next().unwrap_or(target_mod.as_str());
            for p in provider.all_project_paths() {
                if p != path
                    && provider.open_tree(&p).is_none()
                    && let Some((_, src)) = provider.module_source(&p)
                    && !src.contains(leaf)
                {
                    continue;
                }
                with_tree(provider, &p, |cmod, t| {
                    collect_refs_in_tree(&p, t, cmod, &target, &mut out);
                });
            }
        }
        NavTarget::ModuleMember { member, .. }
        | NavTarget::MemberMethod { method: member, .. } => {
            for p in provider.all_project_paths() {
                if p != path
                    && provider.open_tree(&p).is_none()
                    && let Some((_, src)) = provider.module_source(&p)
                    && !src.contains(member.as_str())
                {
                    continue;
                }
                with_tree(provider, &p, |cmod, t| {
                    collect_refs_in_tree(&p, t, cmod, &target, &mut out);
                });
            }
        }
    }

    // Remove the exact token under the cursor so every returned location is a real jump target.
    out.retain(|loc| !(loc.path == path && loc.span == origin_span));
    out.sort_by(|a, b| a.path.cmp(&b.path).then(a.span.start.cmp(&b.span.start)));
    out.dedup_by(|a, b| a.path == b.path && a.span == b.span);
    out
}

fn is_valid_rename_ident(new_name: &str) -> bool {
    if new_name.is_empty() || NAV_IGNORED_KEYWORDS.contains(&new_name) {
        return false;
    }
    let tokens: Vec<_> = hiraku_script::lex::tokenize(new_name).collect();
    tokens.len() == 1
        && tokens[0].kind == TokenKind::Ident
        && tokens[0].len as usize == new_name.len()
}

/// Computes project-wide rename edits for the symbol under `(path, byte_offset)`.
///
/// Rejects invalid identifier spellings, keywords, `@module` references, and read-only
/// `builtin://` symbols without a project-owned declaration.
pub(crate) fn rename_symbol(
    provider: &impl ProjectTreeProvider,
    path: &str,
    byte_offset: usize,
    new_name: &str,
) -> Option<BTreeMap<String, Vec<TextEdit>>> {
    if is_builtin_uri(path) || !is_valid_rename_ident(new_name) {
        return None;
    }
    let (current_module, tree) = provider.open_tree(path)?;
    let projection = interpolation_tree(tree, byte_offset);
    let active_tree = projection.as_ref().unwrap_or(tree);
    let (target, origin_span) = classify_target(active_tree, current_module, byte_offset)?;

    match &target {
        NavTarget::Module(_) => return None,
        NavTarget::ModuleMember {
            canonical_module, ..
        } => {
            let target_path = provider.resolve_module_path(canonical_module)?;
            if is_builtin_uri(&target_path) {
                return None;
            }
        }
        NavTarget::ContextParam { .. } => {}
        NavTarget::CallArgLabel { callee, label } => {
            let resolved = resolve_context_param_from_call_label(
                provider,
                path,
                active_tree,
                current_module,
                callee,
                label,
            )?;
            if is_builtin_uri(&resolved.def_path) {
                return None;
            }
        }
        NavTarget::LocalSymbol(name) => {
            let has_local_decl = if active_tree.ast.is_some() {
                local_declaration(active_tree, name, origin_span.start).is_some()
                    || find_top_level_decl_span(active_tree, name, false).is_some()
            } else {
                find_token_top_level_decl_span(active_tree, name).is_some()
            };
            if !has_local_decl {
                return None;
            }
        }
        NavTarget::MemberMethod { .. } => {
            if let Some(def) = goto_definition(provider, path, byte_offset)
                && is_builtin_uri(&def.path)
            {
                return None;
            }
        }
        NavTarget::AssociatedType { protocol_name, .. } => {
            if let Some(proto) = protocol_name
                && find_top_level_decl_span(active_tree, proto, false).is_none()
            {
                return None;
            }
        }
    }

    let mut edits_by_file: BTreeMap<String, Vec<TextEdit>> = BTreeMap::new();
    edits_by_file
        .entry(path.to_string())
        .or_default()
        .push(TextEdit {
            span: origin_span,
            new_text: new_name.to_string(),
        });

    for loc in find_references(provider, path, byte_offset) {
        if is_builtin_uri(&loc.path) {
            continue;
        }
        edits_by_file.entry(loc.path).or_default().push(TextEdit {
            span: loc.span,
            new_text: new_name.to_string(),
        });
    }

    for edits in edits_by_file.values_mut() {
        edits.sort_by_key(|e| (e.span.start, e.span.end));
        edits.dedup_by(|a, b| a.span == b.span);
    }
    Some(edits_by_file)
}
