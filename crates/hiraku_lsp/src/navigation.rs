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
            // `let alias = @mod`
            if i + 3 < nt.len()
                && nt[i + 1].kind == TokenKind::Ident
                && nt[i + 2].kind == TokenKind::Eq
                && nt[i + 3].kind == TokenKind::At
                && let Some((_, end, _, raw_ref)) = at_module_chain_at(source, nt, i + 3)
            {
                let alias = &source[nt[i + 1].span.start..nt[i + 1].span.end];
                out.aliases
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
                    let resolved = if nt[rhs].kind == TokenKind::At {
                        at_module_chain_at(source, nt, rhs)
                            .map(|(_, _, _, raw)| resolve_module_ref(current_module, &raw))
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
        ExprKind::If { then_block, else_block: Some(other), .. } => {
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
    // 1. Check enclosing compound statements first (innermost scope wins).
    if let Some((stmt, (inner, parameters))) = stmts
        .iter()
        .find_map(|stmt| crate::scope::nested_at(stmt, cursor_offset).map(|n| (stmt, n)))
    {
        let child_in_extend = matches!(stmt, Stmt::Extend { .. });
        if let Some(found) =
            find_local_decl_span_in_stmts(tree, inner, name, cursor_offset, child_in_extend)
        {
            return Some(found);
        }
        if let Some(param) = parameters.iter().find(|param| param.name == name) {
            return Some(ident_span_in_range(tree, param.span, name));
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
    /// A file-local or built-in global symbol (local variable, param, fn/struct/enum/type).
    LocalSymbol(String),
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
                if !prev_is_dot {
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
