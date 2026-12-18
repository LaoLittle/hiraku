//! Transport-independent completion for unsaved, potentially incomplete source.
//!
//! This deliberately uses the compiler's lossless tokens rather than a second
//! lexer. The recovery index understands declaration scopes, but does not claim
//! to infer receiver types or to replace the compiler's type checker. Embedders
//! supply their own public API catalogue; there is no engine dependency here.
use hiraku_script::{
    Stmt, TypeExprKind,
    cst::{SyntaxToken, SyntaxTree},
    lex::{LiteralKind, TokenKind},
    span::Span,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionKind {
    Function,
    Variable,
    Type,
    Module,
    Keyword,
    Field,
}

/// A single UTF-8 byte-span text edit attached to a completion item (e.g. Auto-Import).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    pub span: Span,
    pub new_text: String,
}

/// A public project or host symbol. Qualified names such as `ui.open` produce
/// member completions after `ui.` or `@module.` and unqualified ones via
/// `let .{ member } = @module`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionSymbol {
    pub name: String,
    pub detail: String,
    pub kind: CompletionKind,
    /// Automatically extracted documentation from `///` or `/** ... */` comments.
    pub documentation: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    /// Plain text, not LSP snippet syntax. Existing call arguments are preserved.
    pub insert_text: String,
    pub detail: String,
    pub kind: CompletionKind,
    /// UTF-8 byte range in the exact source passed to [`complete`].
    pub replacement: Span,
    /// Optional auxiliary edits applied atomically alongside `replacement` (e.g. inserting
    /// or merging a `let .{ symbol } = @module` import at the top of the file).
    pub additional_edits: Vec<TextEdit>,
}

/// Public declarations from a project module or script standard library. Only
/// syntactically valid modules contribute exports; local scopes never escape.
/// This performs no IO, compilation, linking, or execution of script code.
pub fn exported_symbols(source: &str) -> Vec<CompletionSymbol> {
    exported_symbols_for_module(None, source)
}

/// Public declarations from a project module whose canonical name is derived
/// from its file path (e.g. `trial.helpers`).
pub fn exported_symbols_for_module(module: Option<&str>, source: &str) -> Vec<CompletionSymbol> {
    let tree = SyntaxTree::parse(source);
    exported_symbols_from_tree(module, &tree)
}

/// Public declarations extracted from an already-parsed [`SyntaxTree`] without re-parsing.
///
/// Automatically extracts preceding `///` and `/** ... */` doc comments for functions, globals,
/// types, and `extend` methods.
pub fn exported_symbols_from_tree(module: Option<&str>, tree: &SyntaxTree) -> Vec<CompletionSymbol> {
    extract_symbols_from_tree(module, tree, false)
}

/// All top-level and `extend` declarations from a standard library `.hks` source (including
/// prelude items without a `global` keyword such as `panic`, `todo`, `Optional`, and primitive
/// conversion methods), with automatically extracted doc comments.
pub fn stdlib_symbols_from_tree(module: Option<&str>, tree: &SyntaxTree) -> Vec<CompletionSymbol> {
    extract_symbols_from_tree(module, tree, true)
}

/// Symbols and automatically extracted documentation from the bundled HKS core standard library
/// (`std/core.hks`).
pub fn core_stdlib_symbols() -> Vec<CompletionSymbol> {
    let tree = SyntaxTree::parse(hiraku_script::CORE_STDLIB_SOURCE);
    stdlib_symbols_from_tree(None, &tree)
}

fn format_header_detail(source: &str, start: usize, end: usize) -> String {
    let end = end.min(source.len()).max(start.min(source.len()));
    let start = start.min(end);
    source[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_symbols_from_tree(
    module: Option<&str>,
    tree: &SyntaxTree,
    include_non_exported: bool,
) -> Vec<CompletionSymbol> {
    let source = tree.source.as_ref();
    let Some(ast) = &tree.ast else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let qualify = |base: &str| {
        module.map_or_else(|| base.to_string(), |prefix| format!("{prefix}.{base}"))
    };

    for statement in &ast.statements {
        match statement {
            Stmt::Function {
                exported,
                name,
                span,
                body,
                ..
            } if *exported || include_non_exported => {
                out.push(CompletionSymbol {
                    name: qualify(name),
                    kind: CompletionKind::Function,
                    detail: format_header_detail(source, span.start, body.span.start),
                    documentation: crate::hover::extract_doc_comment(
                        source,
                        &tree.tokens,
                        span.start,
                    ),
                });
            }
            Stmt::Global {
                name, span, value, ..
            } => {
                let end = value.as_ref().map_or(span.end, |v| v.span.start);
                out.push(CompletionSymbol {
                    name: qualify(name),
                    kind: CompletionKind::Variable,
                    detail: format_header_detail(source, span.start, end),
                    documentation: crate::hover::extract_doc_comment(
                        source,
                        &tree.tokens,
                        span.start,
                    ),
                });
            }
            Stmt::Struct {
                exported,
                name,
                span,
                ty,
                ..
            } if *exported || include_non_exported => {
                out.push(CompletionSymbol {
                    name: qualify(name),
                    kind: CompletionKind::Type,
                    detail: format_header_detail(source, span.start, ty.span.end),
                    documentation: crate::hover::extract_doc_comment(
                        source,
                        &tree.tokens,
                        span.start,
                    ),
                });
            }
            Stmt::TypeAlias {
                exported,
                name,
                span,
                ty,
                ..
            } if *exported || include_non_exported => {
                out.push(CompletionSymbol {
                    name: qualify(name),
                    kind: CompletionKind::Type,
                    detail: format_header_detail(source, span.start, ty.span.end),
                    documentation: crate::hover::extract_doc_comment(
                        source,
                        &tree.tokens,
                        span.start,
                    ),
                });
            }
            Stmt::Enum {
                exported,
                name,
                span,
                ..
            } if *exported || include_non_exported => {
                let header_end = source[span.start..span.end]
                    .find('{')
                    .map_or(span.end, |rel| span.start + rel);
                out.push(CompletionSymbol {
                    name: qualify(name),
                    kind: CompletionKind::Type,
                    detail: format_header_detail(source, span.start, header_end),
                    documentation: crate::hover::extract_doc_comment(
                        source,
                        &tree.tokens,
                        span.start,
                    ),
                });
            }
            Stmt::Protocol { name, span, .. } if include_non_exported => {
                let header_end = source[span.start..span.end]
                    .find('{')
                    .map_or(span.end, |rel| span.start + rel);
                out.push(CompletionSymbol {
                    name: qualify(name),
                    kind: CompletionKind::Type,
                    detail: format_header_detail(source, span.start, header_end),
                    documentation: crate::hover::extract_doc_comment(
                        source,
                        &tree.tokens,
                        span.start,
                    ),
                });
            }
            Stmt::Extend {
                target,
                protocol: None,
                methods,
                ..
            } => {
                let target_name = match &target.kind {
                    TypeExprKind::Named(name) | TypeExprKind::Applied { name, .. } => name.as_str(),
                    _ => continue,
                };
                for m in methods {
                    let Stmt::Function {
                        exported,
                        name,
                        span,
                        body,
                        ..
                    } = m
                    else {
                        continue;
                    };
                    if !*exported && !include_non_exported {
                        continue;
                    }
                    let member_name = format!("{target_name}.{name}");
                    out.push(CompletionSymbol {
                        name: qualify(&member_name),
                        kind: CompletionKind::Function,
                        detail: format_header_detail(source, span.start, body.span.start),
                        documentation: crate::hover::extract_doc_comment(
                            source,
                            &tree.tokens,
                            span.start,
                        ),
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// Complete at a UTF-8 byte cursor. Invalid offsets and string/comment interiors
/// return no candidates. This is safe to call for unfinished documents.
pub fn complete(
    source: &str,
    byte_offset: usize,
    symbols: &[CompletionSymbol],
) -> Vec<CompletionItem> {
    complete_tree(&SyntaxTree::parse(source), byte_offset, symbols)
}

/// As [`complete`], reusing a document already parsed by the editor or server.
pub fn complete_tree(
    tree: &SyntaxTree,
    byte_offset: usize,
    symbols: &[CompletionSymbol],
) -> Vec<CompletionItem> {
    complete_tree_in_module(tree, byte_offset, symbols, None)
}

/// Resolves a `@path` module reference (without leading `@`) relative to `current_module`.
///
/// Examples:
/// - `current_module = Some("scripts.book")`, `raw_ref = "state"` -> `"scripts.state"`
/// - `current_module = Some("scripts.book")`, `raw_ref = "root.ui.menu"` -> `"ui.menu"`
/// - `current_module = Some("scripts.ch01.adv01")`, `raw_ref = "super.state"` -> `"scripts.state"`
pub fn resolve_module_ref(current_module: Option<&str>, raw_ref: &str) -> String {
    if let Some(rest) = raw_ref.strip_prefix("root.") {
        return rest.to_owned();
    }
    if raw_ref == "root" {
        return String::new();
    }
    let mut base: Vec<&str> = current_module
        .map(|m| {
            let mut parts: Vec<&str> = m.split('.').filter(|s| !s.is_empty()).collect();
            parts.pop(); // drop leaf module name to get enclosing directory
            parts
        })
        .unwrap_or_default();

    let mut rest = raw_ref;
    loop {
        if let Some(after) = rest.strip_prefix("super.") {
            base.pop();
            rest = after;
        } else if rest == "super" {
            base.pop();
            rest = "";
            break;
        } else {
            break;
        }
    }
    for seg in rest.split('.').filter(|s| !s.is_empty()) {
        base.push(seg);
    }
    base.join(".")
}

/// Formats the cleanest relative `@...` path (without leading `@`) from `current_module` to `target_module`.
///
/// Examples:
/// - `scripts.book` -> `scripts.state` => `"state"`
/// - `scripts.book` -> `scripts.ch01.adv01` => `"ch01.adv01"`
/// - `scripts.book` -> `ui.menu` => `"root.ui.menu"`
/// - `startup` -> `scripts.state` => `"scripts.state"`
pub fn format_relative_module_ref(current_module: Option<&str>, target_module: &str) -> String {
    let from_dir: Vec<&str> = current_module
        .map(|m| {
            let mut parts: Vec<&str> = m.split('.').filter(|s| !s.is_empty()).collect();
            parts.pop();
            parts
        })
        .unwrap_or_default();
    let target_parts: Vec<&str> = target_module
        .split('.')
        .filter(|s| !s.is_empty())
        .collect();
    if target_parts.is_empty() {
        return String::new();
    }
    if target_parts.len() > from_dir.len() && target_parts[..from_dir.len()] == from_dir[..] {
        return target_parts[from_dir.len()..].join(".");
    }
    if from_dir.is_empty() {
        target_parts.join(".")
    } else {
        format!("root.{}", target_parts.join("."))
    }
}

/// Context-aware completion supporting relative `@module` resolution, `let .{ | } = @mod`
/// destructuring member completion, and Auto-Import of exported project symbols.
pub fn complete_tree_in_module(
    tree: &SyntaxTree,
    byte_offset: usize,
    symbols: &[CompletionSymbol],
    current_module: Option<&str>,
) -> Vec<CompletionItem> {
    let source = tree.source.as_ref();
    if byte_offset > source.len() || !source.is_char_boundary(byte_offset) {
        return Vec::new();
    }
    let Some(replacement) = replacement(tree, byte_offset) else {
        return Vec::new();
    };
    let prefix = &source[replacement.start..byte_offset];
    let tokens: Vec<_> = tree
        .tokens
        .iter()
        .filter(|token| !trivia(token.kind))
        .collect();
    let before = tokens.partition_point(|token| token.span.end <= replacement.start);

    // 1. `@module.path` completion (relative to `current_module`, plus `@root.` / `@super.`).
    if let Some(at_path) = at_module_prefix(tree, &tokens, before) {
        let mut candidates = BTreeMap::new();
        if at_path.is_empty() {
            for anchor in ["root", "super"] {
                add(
                    &mut candidates,
                    anchor,
                    CompletionKind::Keyword,
                    "module anchor",
                    prefix,
                    replacement,
                );
            }
            let base_prefix = resolve_module_ref(current_module, "");
            let dot_prefix = (!base_prefix.is_empty()).then(|| format!("{base_prefix}."));
            for symbol in symbols {
                if !symbol.name.contains('.') {
                    continue;
                }
                if let Some(dp) = &dot_prefix {
                    if let Some(rest) = symbol.name.strip_prefix(dp.as_str()) {
                        add_path(&mut candidates, rest, symbol, prefix, replacement);
                    }
                } else {
                    add_path(&mut candidates, &symbol.name, symbol, prefix, replacement);
                }
            }
        } else {
            let resolved = resolve_module_ref(current_module, &at_path);
            if resolved.is_empty() {
                for symbol in symbols {
                    if symbol.name.contains('.') {
                        add_path(&mut candidates, &symbol.name, symbol, prefix, replacement);
                    }
                }
            } else {
                let dot_prefix = format!("{resolved}.");
                for symbol in symbols {
                    if let Some(rest) = symbol.name.strip_prefix(&dot_prefix) {
                        add_path(&mut candidates, rest, symbol, prefix, replacement);
                    }
                }
            }
        }
        return candidates.into_values().collect();
    }

    let bindings = module_bindings(tree, &tokens, byte_offset, current_module);

    // 2. Destructuring import completion: `let .{ | } = @mod`, `let .{ a, | } = @mod`, `let .{ | } = alias`
    if let Some(ctx) = destructuring_import_context(
        tree,
        &tokens,
        before,
        replacement,
        &bindings,
        current_module,
    ) {
        let mut candidates = BTreeMap::new();
        let mod_dot = format!("{}.", ctx.target_module);
        for symbol in symbols {
            let Some(member) = symbol.name.strip_prefix(&mod_dot) else {
                continue;
            };
            if member.is_empty() || member == "__module__" || member.contains('.') {
                continue;
            }
            if ctx.already_imported.contains(member) {
                continue;
            }
            add(
                &mut candidates,
                member,
                symbol.kind,
                &symbol.detail,
                prefix,
                replacement,
            );
        }
        return candidates.into_values().collect();
    }

    let raw_qualifier = qualifier(tree, &tokens, before);
    // A leading-dot expression needs a contextual receiver type. Do not offer
    // arbitrary root functions as enum variants or static methods.
    if raw_qualifier.as_deref() == Some("") {
        return Vec::new();
    }
    // A declaration's name is being written, not a reference to an existing one.
    if raw_qualifier.is_none()
        && before > 0
        && declaration_kind(tree.token_text(tokens[before - 1])).is_some()
    {
        return Vec::new();
    }

    let implicit_receiver =
        enclosing_implicit_receiver_type(tree, &tokens, byte_offset, symbols);

    let qualifier = raw_qualifier.map(|q| {
        if q == "self"
            && let Some(recv) = &implicit_receiver
        {
            return recv.clone();
        }
        if let Some((first, rest)) = q.split_once('.') {
            if first == "self"
                && let Some(recv) = &implicit_receiver
            {
                return format!("{recv}.{rest}");
            }
            if let Some(target) = bindings.aliases.get(first) {
                return format!("{target}.{rest}");
            }
        } else if let Some(target) = bindings.aliases.get(&q) {
            return target.clone();
        }
        q
    });

    let mut candidates = BTreeMap::new();
    if let Some(qualifier) = &qualifier {
        let qualifier_dot = format!("{qualifier}.");
        for symbol in symbols {
            if let Some(name) = symbol.name.strip_prefix(&qualifier_dot) {
                add_path(&mut candidates, name, symbol, prefix, replacement);
            }
        }
        collect_local_type_members(tree, qualifier, &mut candidates, prefix, replacement);
    } else {
        if let Some(receiver_type) = &implicit_receiver {
            add(
                &mut candidates,
                "self",
                CompletionKind::Variable,
                receiver_type,
                prefix,
                replacement,
            );
            let recv_dot = format!("{receiver_type}.");
            for symbol in symbols {
                if let Some(member) = symbol.name.strip_prefix(&recv_dot) {
                    add_path(&mut candidates, member, symbol, prefix, replacement);
                }
            }
            collect_local_type_members(tree, receiver_type, &mut candidates, prefix, replacement);
        }
        let destructured_lookup: Vec<(&str, String)> = bindings
            .destructured
            .iter()
            .map(|(local_name, target_mod)| {
                (local_name.as_str(), format!("{target_mod}.{local_name}"))
            })
            .collect();
        for symbol in symbols {
            // Do not pollute unqualified completions with project module root segments
            // (modules are referenced via `@mod` or imported via `let`).
            if symbol.kind == CompletionKind::Module {
                continue;
            }
            add_path(&mut candidates, &symbol.name, symbol, prefix, replacement);
            for (local_name, qualified) in &destructured_lookup {
                if symbol.name == *qualified {
                    add(
                        &mut candidates,
                        local_name,
                        symbol.kind,
                        &symbol.detail,
                        prefix,
                        replacement,
                    );
                }
            }
        }
    }

    let mut auto_imports: Vec<CompletionItem> = Vec::new();
    if qualifier.is_none() {
        for (local_name, target_mod) in &bindings.destructured {
            if !candidates.contains_key(local_name) {
                add(
                    &mut candidates,
                    local_name,
                    CompletionKind::Variable,
                    &format!("from @{target_mod}"),
                    prefix,
                    replacement,
                );
            }
        }
        for keyword in KEYWORDS {
            add(
                &mut candidates,
                keyword,
                CompletionKind::Keyword,
                "keyword",
                prefix,
                replacement,
            );
        }
        for ty in TYPES {
            add(
                &mut candidates,
                ty,
                CompletionKind::Type,
                "standard type",
                prefix,
                replacement,
            );
        }
        for declaration in declarations(tree, &tokens, byte_offset) {
            add(
                &mut candidates,
                &declaration.name,
                declaration.kind,
                &declaration.detail,
                prefix,
                replacement,
            );
        }

        // 3. Auto-Import candidates from other project modules when the user has typed a prefix.
        if !prefix.is_empty() {
            auto_imports = collect_auto_import_candidates(
                tree,
                &tokens,
                symbols,
                &bindings,
                &candidates,
                current_module,
                prefix,
                replacement,
            );
        }
    }

    let mut out: Vec<CompletionItem> = candidates.into_values().collect();
    out.extend(auto_imports);
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum EnclosingBlockKind {
    ControlFlow,
    TypeOrFunctionDecl,
    TrailingCall(Option<String>),
}

/// Resolves the implicit receiver type name (e.g. `"ChoiceBuilder"` or `"Builder"`) when
/// `byte_offset` lies directly inside a receiver-lambda trailing block (skipping control-flow
/// blocks like `if`/`while`, and stopping at non-receiver closures to preserve isolation).
pub(crate) fn enclosing_implicit_receiver_type(
    tree: &SyntaxTree,
    tokens: &[&SyntaxToken],
    byte_offset: usize,
    symbols: &[CompletionSymbol],
) -> Option<String> {
    let before = tokens.partition_point(|token| token.span.start < byte_offset);
    let mut stack: Vec<EnclosingBlockKind> = Vec::new();
    for (idx, token) in tokens[..before].iter().enumerate() {
        match token.kind {
            TokenKind::OpenBrace => {
                stack.push(classify_open_brace(tree, tokens, idx));
            }
            TokenKind::CloseBrace => {
                stack.pop();
            }
            _ => {}
        }
    }
    for frame in stack.iter().rev() {
        match frame {
            EnclosingBlockKind::ControlFlow => continue,
            EnclosingBlockKind::TypeOrFunctionDecl => return None,
            EnclosingBlockKind::TrailingCall(Some(callee)) => {
                return trailing_receiver_type_for_callee(tree, callee, symbols);
            }
            EnclosingBlockKind::TrailingCall(None) => return None,
        }
    }
    None
}

fn classify_open_brace(
    tree: &SyntaxTree,
    tokens: &[&SyntaxToken],
    open_idx: usize,
) -> EnclosingBlockKind {
    let Some(mut prev) = open_idx.checked_sub(1) else {
        return EnclosingBlockKind::TrailingCall(None);
    };
    // Record literal `.{ ... }`
    if tokens[prev].kind == TokenKind::Dot {
        return EnclosingBlockKind::TrailingCall(None);
    }
    // Check if the brace opens a control-flow or declaration header by walking back to the start
    // of the statement/header on this brace depth.
    let mut scan = prev;
    let mut paren_depth = 0usize;
    let mut saw_return_arrow = false;
    loop {
        match tokens[scan].kind {
            TokenKind::CloseParen => paren_depth += 1,
            TokenKind::OpenParen => paren_depth = paren_depth.saturating_sub(1),
            TokenKind::Gt if paren_depth == 0 && scan > 0 && tokens[scan - 1].kind == TokenKind::Minus => {
                saw_return_arrow = true;
            }
            TokenKind::OpenBrace | TokenKind::CloseBrace | TokenKind::Semi if paren_depth == 0 => {
                break;
            }
            TokenKind::Ident if paren_depth == 0 => {
                let word = tree.token_text(tokens[scan]);
                match word {
                    "if" | "else" | "while" | "when" => return EnclosingBlockKind::ControlFlow,
                    "fn" | "struct" | "enum" | "extend" | "protocol" => {
                        return EnclosingBlockKind::TypeOrFunctionDecl;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        if scan == 0 {
            break;
        }
        scan -= 1;
    }
    if saw_return_arrow {
        return EnclosingBlockKind::TypeOrFunctionDecl;
    }
    // Skip balanced call argument list `callee(...) {`
    if tokens[prev].kind == TokenKind::CloseParen {
        let mut depth = 1usize;
        while prev > 0 && depth > 0 {
            prev -= 1;
            match tokens[prev].kind {
                TokenKind::CloseParen => depth += 1,
                TokenKind::OpenParen => depth -= 1,
                _ => {}
            }
        }
        if depth != 0 || prev == 0 {
            return EnclosingBlockKind::TrailingCall(None);
        }
        prev -= 1;
    }
    if tokens[prev].kind == TokenKind::Ident {
        let word = tree.token_text(tokens[prev]);
        if matches!(word, "if" | "else" | "while" | "when") {
            return EnclosingBlockKind::ControlFlow;
        }
        return EnclosingBlockKind::TrailingCall(Some(word.to_string()));
    }
    EnclosingBlockKind::TrailingCall(None)
}

fn type_expr_head(ty: &hiraku_script::TypeExpr) -> Option<String> {
    match &ty.kind {
        TypeExprKind::Named(name) | TypeExprKind::Applied { name, .. } => Some(name.clone()),
        TypeExprKind::Member { name, .. } => Some(name.clone()),
        TypeExprKind::Nullable(inner) => type_expr_head(inner),
        _ => None,
    }
}

fn extract_receiver_type_from_detail(detail: &str) -> Option<String> {
    // Extract the outer parameter list of `fn name(...) -> Ret`.
    let open = detail.find('(')?;
    let bytes = detail.as_bytes();
    let mut depth = 0usize;
    let mut close = None;
    for (idx, &b) in bytes[open..].iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    close = Some(open + idx);
                    break;
                }
            }
            _ => {}
        }
    }
    let params = &detail[open + 1..close?];
    // Split top-level parameters by comma and inspect the last parameter.
    let mut last_start = 0usize;
    let mut pdepth = 0usize;
    let mut adepth = 0usize;
    for (idx, ch) in params.char_indices() {
        match ch {
            '(' => pdepth += 1,
            ')' => pdepth = pdepth.saturating_sub(1),
            '<' => adepth += 1,
            '>' => adepth = adepth.saturating_sub(1),
            ',' if pdepth == 0 && adepth == 0 => last_start = idx + 1,
            _ => {}
        }
    }
    let last_param = params[last_start..].trim();
    // Strip optional `paramName:` label.
    let ty_part = last_param
        .split_once(':')
        .map_or(last_param, |(_, rhs)| rhs.trim());
    // Look for `ReceiverType.(...) -> ...`.
    let (recv_part, rest) = ty_part.split_once(".(")?;
    if !rest.contains("->") {
        return None;
    }
    let head = recv_part.trim().split('<').next()?.rsplit('.').next()?.trim();
    if head.is_empty()
        || !head
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    Some(head.to_string())
}

fn trailing_receiver_type_for_callee(
    tree: &SyntaxTree,
    callee: &str,
    symbols: &[CompletionSymbol],
) -> Option<String> {
    if let Some(ast) = &tree.ast {
        for stmt in &ast.statements {
            if let Stmt::Function {
                name, parameters, ..
            } = stmt
                && name == callee
                && let Some(last) = parameters.last()
                && let Some(ty) = &last.ty
                && let TypeExprKind::Function {
                    receiver: Some(recv),
                    ..
                } = &ty.kind
            {
                return type_expr_head(recv);
            }
        }
    }
    for symbol in symbols {
        if symbol.name == callee
            && let Some(recv) = extract_receiver_type_from_detail(&symbol.detail)
        {
            return Some(recv);
        }
    }
    None
}

fn collect_local_type_members(
    tree: &SyntaxTree,
    type_name: &str,
    candidates: &mut BTreeMap<String, CompletionItem>,
    prefix: &str,
    replacement: Span,
) {
    let Some(ast) = &tree.ast else {
        return;
    };
    let source = tree.source.as_ref();
    for stmt in &ast.statements {
        match stmt {
            Stmt::Struct { name, ty, .. } if name == type_name => {
                if let TypeExprKind::Record(fields) = &ty.kind {
                    for field in fields {
                        let detail = format_header_detail(source, field.span.start, field.span.end);
                        add(
                            candidates,
                            &field.name,
                            CompletionKind::Field,
                            &detail,
                            prefix,
                            replacement,
                        );
                    }
                }
            }
            Stmt::Extend {
                target, methods, ..
            } if type_expr_head(target).as_deref() == Some(type_name) => {
                for method in methods {
                    if let Stmt::Function {
                        name, span, body, ..
                    } = method
                    {
                        let detail = format_header_detail(source, span.start, body.span.start);
                        add(
                            candidates,
                            name,
                            CompletionKind::Function,
                            &detail,
                            prefix,
                            replacement,
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

const KEYWORDS: &[&str] = &[
    "as", "break", "continue", "else", "enum", "extend", "false", "fn", "global", "if", "let",
    "null", "protocol", "return", "self", "struct", "true", "type", "var", "when", "while",
];
const TYPES: &[&str] = &[
    "Any",
    "Bool",
    "Duration",
    "Float",
    "Fn",
    "Int",
    "List",
    "Map",
    "Module",
    "Never",
    "Optional",
    "Result",
    "Self",
    "String",
    "TextTemplate",
    "UInt",
    "UiNode",
    "Unit",
];

fn trivia(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Whitespace
            | TokenKind::NewLine
            | TokenKind::LineComment { .. }
            | TokenKind::BlockComment { .. }
    )
}

fn replacement(tree: &SyntaxTree, cursor: usize) -> Option<Span> {
    // Prefer an identifier touching the cursor on the left. Token starts and
    // ends are valid edit boundaries, including immediately before `(`.
    let mut result = Span {
        start: cursor,
        end: cursor,
    };
    // Binary search to the first token whose `span.end >= cursor` (O(log T)).
    let first = tree.tokens.partition_point(|token| token.span.end < cursor);
    for token in &tree.tokens[first..] {
        if token.span.start > cursor {
            break;
        }
        let inside = token.span.start < cursor && cursor < token.span.end;
        let at_end = token.span.end == cursor;
        let blocked = match token.kind {
            TokenKind::LineComment { .. } => inside || at_end,
            TokenKind::BlockComment { terminated, .. } => inside || at_end && !terminated,
            TokenKind::Literal { kind, .. } => {
                inside
                    || at_end
                        && matches!(
                            kind,
                            LiteralKind::Str { terminated: false }
                                | LiteralKind::Char { terminated: false }
                                | LiteralKind::Byte { terminated: false }
                        )
            }
            _ => false,
        };
        if blocked {
            return None;
        }
        if token.kind == TokenKind::Ident && token.span.start <= cursor && cursor <= token.span.end
        {
            result = token.span;
        }
    }
    Some(result)
}

fn qualifier(tree: &SyntaxTree, tokens: &[&SyntaxToken], before: usize) -> Option<String> {
    let mut i = before;
    if i == 0 || tokens[i - 1].kind != TokenKind::Dot {
        return None;
    }
    // Check for fluent call chain ending right before the dot:
    // e.g. `char("hero").` or `char("hero").pose("smile").` or `audio.playBgm("x").`
    if i >= 2 && tokens[i - 2].kind == TokenKind::CloseParen {
        if let Some(root_call) = fluent_chain_root(tree, tokens, i - 2) {
            return Some(root_call);
        }
        return Some(String::new());
    }
    let mut segments = Vec::new();
    loop {
        i -= 1; // dot
        if i == 0 || tokens[i - 1].kind != TokenKind::Ident {
            return Some(String::new());
        }
        i -= 1;
        segments.push(tree.token_text(tokens[i]));
        if i == 0 || tokens[i - 1].kind != TokenKind::Dot {
            break;
        }
    }
    segments.reverse();
    Some(segments.join("."))
}

/// Walks backwards from a closing `)` across any fluent `.method(...)` chain to find the
/// originating constructor/function path (e.g. `char`, `bg`, `Column`, `audio.bgm`).
fn fluent_chain_root(
    tree: &SyntaxTree,
    tokens: &[&SyntaxToken],
    mut close_paren_idx: usize,
) -> Option<String> {
    let mut last_call_path: Option<String> = None;
    loop {
        if tokens.get(close_paren_idx)?.kind != TokenKind::CloseParen {
            return last_call_path;
        }
        // Match balanced `(...)` backwards.
        let mut depth = 1usize;
        let mut idx = close_paren_idx;
        while depth > 0 {
            if idx == 0 {
                return last_call_path;
            }
            idx -= 1;
            match tokens[idx].kind {
                TokenKind::CloseParen => depth += 1,
                TokenKind::OpenParen => depth -= 1,
                _ => {}
            }
        }
        // Expect an identifier immediately before `(`.
        if idx == 0 || tokens[idx - 1].kind != TokenKind::Ident {
            return last_call_path;
        }
        let mut name_idx = idx - 1;
        let mut segments = vec![tree.token_text(tokens[name_idx])];
        // Collect preceding `.ident` path segments (e.g. `ui.button` or `audio.bgm`),
        // or if preceded by `).`, continue walking to the root constructor of the chain!
        while name_idx >= 2 && tokens[name_idx - 1].kind == TokenKind::Dot {
            if tokens[name_idx - 2].kind == TokenKind::CloseParen {
                // Chain continues before `.method(...)`!
                close_paren_idx = name_idx - 2;
                segments.reverse();
                last_call_path = Some(segments.join("."));
                break;
            } else if tokens[name_idx - 2].kind == TokenKind::Ident {
                name_idx -= 2;
                segments.push(tree.token_text(tokens[name_idx]));
            } else {
                break;
            }
        }
        if name_idx >= 2
            && tokens[name_idx - 1].kind == TokenKind::Dot
            && tokens[name_idx - 2].kind == TokenKind::CloseParen
        {
            continue;
        }
        segments.reverse();
        return Some(segments.join("."));
    }
}

fn add_path(
    candidates: &mut BTreeMap<String, CompletionItem>,
    name: &str,
    symbol: &CompletionSymbol,
    prefix: &str,
    replacement: Span,
) {
    if let Some((module, _)) = name.split_once('.') {
        // Do not replace a bare prefix with an entire qualified call. Complete
        // one segment at a time, matching how member selectors are parsed.
        add(
            candidates,
            module,
            CompletionKind::Module,
            "module",
            prefix,
            replacement,
        );
    } else {
        add(
            candidates,
            name,
            symbol.kind,
            &symbol.detail,
            prefix,
            replacement,
        );
    }
}

fn add(
    candidates: &mut BTreeMap<String, CompletionItem>,
    name: &str,
    kind: CompletionKind,
    detail: &str,
    prefix: &str,
    replacement: Span,
) {
    if name.starts_with(prefix) && !name.is_empty() {
        if kind == CompletionKind::Module
            && candidates
                .get(name)
                .is_some_and(|item| item.kind != CompletionKind::Module)
        {
            // A path prefix may be a type with associated functions. Preserve
            // the actual type/function catalogue entry instead of replacing its
            // documentation with a generated "module" placeholder.
            return;
        }
        candidates.insert(
            name.into(),
            CompletionItem {
                label: name.into(),
                insert_text: name.into(),
                detail: detail.into(),
                kind,
                replacement,
                additional_edits: Vec::new(),
            },
        );
    }
}

fn at_module_prefix(
    tree: &SyntaxTree,
    tokens: &[&SyntaxToken],
    before: usize,
) -> Option<String> {
    if before == 0 {
        return None;
    }
    if tokens[before - 1].kind == TokenKind::At {
        return Some(String::new());
    }
    if tokens[before - 1].kind != TokenKind::Dot {
        return None;
    }
    let mut i = before;
    let mut segments = Vec::new();
    loop {
        i -= 1; // dot
        if i == 0 || tokens[i - 1].kind != TokenKind::Ident {
            return None;
        }
        i -= 1;
        segments.push(tree.token_text(tokens[i]));
        if i > 0 && tokens[i - 1].kind == TokenKind::At {
            segments.reverse();
            return Some(segments.join("."));
        }
        if i == 0 || tokens[i - 1].kind != TokenKind::Dot {
            return None;
        }
    }
}

#[derive(Clone, Debug)]
struct DestructuredImportSpan {
    canonical_module: String,
    open_brace_end: usize,
    close_brace_start: usize,
    has_members: bool,
    last_member_end: usize,
}

#[derive(Default)]
struct ModuleBindings {
    aliases: BTreeMap<String, String>,
    destructured: Vec<(String, String)>,
    top_level_destructured_imports: Vec<DestructuredImportSpan>,
    /// Byte end of the last top-level `let ... = @...` import statement in the file (if any).
    last_top_level_import_end: Option<usize>,
}

struct DestructuringContext<'a> {
    target_module: String,
    already_imported: BTreeSet<&'a str>,
}

fn parse_raw_at_path_tokens(
    tree: &SyntaxTree,
    tokens: &[&SyntaxToken],
    at_idx: usize,
) -> Option<(String, usize)> {
    if tokens.get(at_idx)?.kind != TokenKind::At {
        return None;
    }
    let mut segments = Vec::new();
    let mut i = at_idx + 1;
    let mut last_end = tokens[at_idx].span.end;
    while i < tokens.len() && tokens[i].kind == TokenKind::Ident {
        segments.push(tree.token_text(tokens[i]));
        last_end = tokens[i].span.end;
        if i + 1 < tokens.len()
            && tokens[i + 1].kind == TokenKind::Dot
            && !tree.source[tokens[i].span.end..tokens[i + 1].span.start].contains('\n')
        {
            i += 2;
        } else {
            break;
        }
    }
    if segments.is_empty() {
        return None;
    }
    Some((segments.join("."), last_end))
}

fn destructuring_import_context<'a>(
    tree: &'a SyntaxTree,
    tokens: &[&'a SyntaxToken],
    before: usize,
    replacement: Span,
    bindings: &ModuleBindings,
    current_module: Option<&str>,
) -> Option<DestructuringContext<'a>> {
    // Walk backwards from `before` across identifiers and commas to find `{` preceded by `let .`.
    let mut i = before;
    let open_idx = loop {
        if i == 0 {
            return None;
        }
        i -= 1;
        match tokens[i].kind {
            TokenKind::OpenBrace => break i,
            TokenKind::Ident | TokenKind::Comma => continue,
            _ => return None,
        }
    };
    if open_idx < 2
        || tokens[open_idx - 1].kind != TokenKind::Dot
        || tokens[open_idx - 2].kind != TokenKind::Ident
        || tree.token_text(tokens[open_idx - 2]) != "let"
    {
        return None;
    }

    // Walk forward from `open_idx + 1` to find the matching `}`.
    let mut close_idx = open_idx + 1;
    let mut already_imported: BTreeSet<&'a str> = BTreeSet::new();
    while close_idx < tokens.len() && tokens[close_idx].kind != TokenKind::CloseBrace {
        let tok = tokens[close_idx];
        match tok.kind {
            TokenKind::Ident => {
                // Do not exclude the identifier currently being typed at `replacement`.
                if tok.span != replacement {
                    already_imported.insert(tree.token_text(tok));
                }
            }
            TokenKind::Comma => {}
            _ => return None,
        }
        close_idx += 1;
    }
    if close_idx + 2 >= tokens.len()
        || tokens[close_idx].kind != TokenKind::CloseBrace
        || tokens[close_idx + 1].kind != TokenKind::Eq
    {
        return None;
    }

    let target_module = if tokens[close_idx + 2].kind == TokenKind::At {
        let (raw_path, _) = parse_raw_at_path_tokens(tree, tokens, close_idx + 2)?;
        resolve_module_ref(current_module, &raw_path)
    } else if tokens[close_idx + 2].kind == TokenKind::Ident {
        let alias = tree.token_text(tokens[close_idx + 2]);
        bindings.aliases.get(alias)?.clone()
    } else {
        return None;
    };

    if target_module.is_empty() {
        return None;
    }
    Some(DestructuringContext {
        target_module,
        already_imported,
    })
}

fn module_bindings(
    tree: &SyntaxTree,
    tokens: &[&SyntaxToken],
    cursor: usize,
    current_module: Option<&str>,
) -> ModuleBindings {
    let mut out = ModuleBindings::default();
    let mut scopes = vec![(0usize, tree.source.len())];
    let mut stack = vec![0usize];
    let mut token_scope = Vec::with_capacity(tokens.len());
    for token in tokens {
        token_scope.push(*stack.last().expect("root scope"));
        if token.kind == TokenKind::OpenBrace {
            let id = scopes.len();
            scopes.push((token.span.end, tree.source.len()));
            stack.push(id);
        } else if token.kind == TokenKind::CloseBrace && stack.len() > 1 {
            let id = stack.pop().expect("nested scope");
            scopes[id].1 = token.span.start;
        }
    }
    let mut i = 0;
    while i < tokens.len() {
        let scope_id = token_scope[i];
        let (s_start, s_end) = scopes[scope_id];
        let is_top_level = scope_id == 0;
        let in_scope = s_start <= cursor && cursor <= s_end && tokens[i].span.start < cursor;
        if tree.token_text(tokens[i]) == "let" {
            // Pattern 1: `let alias = @mod.path`
            if i + 3 < tokens.len()
                && tokens[i + 1].kind == TokenKind::Ident
                && tokens[i + 2].kind == TokenKind::Eq
                && tokens[i + 3].kind == TokenKind::At
                && let Some((raw_path, stmt_end)) = parse_raw_at_path_tokens(tree, tokens, i + 3)
            {
                let mod_path = resolve_module_ref(current_module, &raw_path);
                if in_scope {
                    let alias = tree.token_text(tokens[i + 1]).to_owned();
                    out.aliases.insert(alias, mod_path);
                }
                if is_top_level && stmt_end <= cursor {
                    out.last_top_level_import_end = Some(
                        out.last_top_level_import_end
                            .map_or(stmt_end, |prev| prev.max(stmt_end)),
                    );
                }
            }
            // Pattern 2: `let .{ a, b } = @mod.path`
            else if i + 3 < tokens.len()
                && tokens[i + 1].kind == TokenKind::Dot
                && tokens[i + 2].kind == TokenKind::OpenBrace
            {
                let open_brace_end = tokens[i + 2].span.end;
                let mut names = Vec::new();
                let mut last_member_end = open_brace_end;
                let mut j = i + 3;
                while j < tokens.len() && tokens[j].kind != TokenKind::CloseBrace {
                    if tokens[j].kind == TokenKind::Ident {
                        names.push(tree.token_text(tokens[j]).to_owned());
                        last_member_end = tokens[j].span.end;
                    }
                    j += 1;
                }
                if j + 2 < tokens.len()
                    && tokens[j].kind == TokenKind::CloseBrace
                    && tokens[j + 1].kind == TokenKind::Eq
                    && tokens[j + 2].kind == TokenKind::At
                    && let Some((raw_path, stmt_end)) =
                        parse_raw_at_path_tokens(tree, tokens, j + 2)
                {
                    let mod_path = resolve_module_ref(current_module, &raw_path);
                    if in_scope && tokens[j + 2].span.start < cursor {
                        for n in &names {
                            out.destructured.push((n.clone(), mod_path.clone()));
                        }
                    }
                    if is_top_level && stmt_end <= cursor {
                        out.top_level_destructured_imports.push(DestructuredImportSpan {
                            canonical_module: mod_path,
                            open_brace_end,
                            close_brace_start: tokens[j].span.start,
                            has_members: !names.is_empty(),
                            last_member_end,
                        });
                        out.last_top_level_import_end = Some(
                            out.last_top_level_import_end
                                .map_or(stmt_end, |prev| prev.max(stmt_end)),
                        );
                    }
                }
            }
        }
        i += 1;
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn collect_auto_import_candidates(
    tree: &SyntaxTree,
    _tokens: &[&SyntaxToken],
    symbols: &[CompletionSymbol],
    bindings: &ModuleBindings,
    existing_candidates: &BTreeMap<String, CompletionItem>,
    current_module: Option<&str>,
    prefix: &str,
    replacement: Span,
) -> Vec<CompletionItem> {
    // Identify real project modules via their sentinel `{mod}.__module__` entry so built-in
    // host namespaces (`story.goto`, `char.pose`, `ui.open`) are never suggested as auto-imports.
    let project_modules: BTreeSet<&str> = symbols
        .iter()
        .filter_map(|s| s.name.strip_suffix(".__module__"))
        .collect();
    if project_modules.is_empty() {
        return Vec::new();
    }

    let source = tree.source.as_ref();
    let default_insert_offset = top_level_import_insert_offset(source, bindings, replacement.start);
    let mut results: BTreeMap<(String, String), CompletionItem> = BTreeMap::new();

    for symbol in symbols {
        if symbol.kind == CompletionKind::Module {
            continue;
        }
        let Some((target_module, member_name)) = symbol.name.rsplit_once('.') else {
            continue;
        };
        if member_name.is_empty()
            || member_name == "__module__"
            || !member_name.starts_with(prefix)
        {
            continue;
        }
        if !project_modules.contains(target_module) {
            continue;
        }
        if current_module == Some(target_module) {
            continue;
        }
        // Skip if already in scope (local declaration, host API, or already imported).
        if existing_candidates.contains_key(member_name) {
            continue;
        }

        let rel_ref = format_relative_module_ref(current_module, target_module);
        let edit = if let Some(existing_import) = bindings
            .top_level_destructured_imports
            .iter()
            .find(|imp| imp.canonical_module == target_module)
        {
            if existing_import.has_members {
                TextEdit {
                    span: Span::new_with_end(
                        existing_import.last_member_end,
                        existing_import.last_member_end,
                    ),
                    new_text: format!(", {member_name}"),
                }
            } else {
                TextEdit {
                    span: Span::new_with_end(
                        existing_import.open_brace_end,
                        existing_import.close_brace_start,
                    ),
                    new_text: format!(" {member_name} "),
                }
            }
        } else {
            let needs_leading_nl = default_insert_offset > 0
                && !source[..default_insert_offset].ends_with('\n');
            let new_text = if needs_leading_nl {
                format!("\nlet .{{ {member_name} }} = @{rel_ref}\n")
            } else {
                format!("let .{{ {member_name} }} = @{rel_ref}\n")
            };
            TextEdit {
                span: Span::new_with_end(default_insert_offset, default_insert_offset),
                new_text,
            }
        };

        let detail = if symbol.detail.is_empty() {
            format!("auto-import from @{rel_ref}")
        } else {
            format!("auto-import @{rel_ref} · {}", symbol.detail)
        };
        results.insert(
            (member_name.to_string(), target_module.to_string()),
            CompletionItem {
                label: member_name.to_string(),
                insert_text: member_name.to_string(),
                detail,
                kind: symbol.kind,
                replacement,
                additional_edits: vec![edit],
            },
        );
    }

    results.into_values().collect()
}

/// Computes the byte offset where a new `let .{ ... } = @...` import should be inserted:
/// right after the last existing top-level import line, or after leading `//` header comments.
fn top_level_import_insert_offset(
    source: &str,
    bindings: &ModuleBindings,
    cursor_limit: usize,
) -> usize {
    if let Some(last_end) = bindings.last_top_level_import_end {
        let mut pos = last_end.min(source.len());
        if let Some(rel_nl) = source[pos..].find('\n') {
            pos += rel_nl + 1;
        } else {
            pos = source.len();
        }
        return pos.min(cursor_limit);
    }
    // Skip leading `//` comment lines and blank lines at the top of the file.
    let mut offset = 0usize;
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with("//") || trimmed.is_empty() {
            if offset + line.len() <= cursor_limit {
                offset += line.len();
                continue;
            }
        }
        break;
    }
    offset.min(cursor_limit)
}

fn declaration_kind(keyword: &str) -> Option<CompletionKind> {
    match keyword {
        "let" | "var" => Some(CompletionKind::Variable),
        "fn" => Some(CompletionKind::Function),
        "enum" | "struct" | "type" | "protocol" => Some(CompletionKind::Type),
        _ => None,
    }
}

struct Scope {
    start: usize,
    end: usize,
    depth: usize,
}
impl Scope {
    fn contains(&self, cursor: usize) -> bool {
        self.start <= cursor && cursor <= self.end
    }
}

/// Recovery deliberately indexes only declarations, not arbitrary identifiers:
/// strings, other functions' locals, record keys, and uses are never candidates.
fn declarations(
    tree: &SyntaxTree,
    tokens: &[&SyntaxToken],
    cursor: usize,
) -> Vec<CompletionSymbol> {
    let mut scopes = vec![Scope {
        start: 0,
        end: tree.source.len(),
        depth: 0,
    }];
    let mut current = vec![0];
    let mut token_scope = Vec::with_capacity(tokens.len());
    let mut brace_scope = BTreeMap::new();
    let mut pairs = BTreeMap::new();
    let mut delimiters = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        token_scope.push(*current.last().expect("root scope remains"));
        if token.kind == TokenKind::OpenBrace {
            let id = scopes.len();
            scopes.push(Scope {
                start: token.span.end,
                end: tree.source.len(),
                depth: current.len(),
            });
            current.push(id);
            brace_scope.insert(i, id);
        } else if token.kind == TokenKind::CloseBrace && current.len() > 1 {
            let id = current.pop().expect("nested scope exists");
            scopes[id].end = token.span.start;
        }
        match token.kind {
            TokenKind::OpenParen | TokenKind::OpenBracket | TokenKind::OpenBrace => {
                delimiters.push((token.kind, i));
            }
            TokenKind::CloseParen | TokenKind::CloseBracket | TokenKind::CloseBrace => {
                if let Some((opening, index)) = delimiters.last().copied()
                    && matches!(
                        (opening, token.kind),
                        (TokenKind::OpenParen, TokenKind::CloseParen)
                            | (TokenKind::OpenBracket, TokenKind::CloseBracket)
                            | (TokenKind::OpenBrace, TokenKind::CloseBrace)
                    )
                {
                    delimiters.pop();
                    pairs.insert(index, i);
                }
            }
            _ => {}
        }
    }
    let mut result = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        let scope = &scopes[token_scope[i]];
        if !scope.contains(cursor) {
            continue;
        }
        let Some(kind) = declaration_kind(tree.token_text(token)) else {
            continue;
        };
        let Some(name) = tokens
            .get(i + 1)
            .filter(|name| name.kind == TokenKind::Ident)
        else {
            continue;
        };
        let text = tree.token_text(name);
        if KEYWORDS.contains(&text) {
            continue;
        }
        if kind == CompletionKind::Variable
            && (name.span.end >= cursor
                || !binding_initialized(tree, tokens, i + 2, cursor, &pairs))
        {
            continue;
        }
        let end = tokens[i + 2..]
            .iter()
            .find(|next| {
                matches!(
                    next.kind,
                    TokenKind::Eq | TokenKind::Semi | TokenKind::OpenBrace
                ) || tree.source[name.span.end..next.span.start].contains('\n')
            })
            .map_or(name.span.end, |next| next.span.start);
        let detail = tree.source[token.span.start..end]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        result.push((
            scope.depth,
            name.span.start,
            CompletionSymbol {
                name: text.into(),
                kind,
                detail,
                documentation: None,
            },
        ));

        if kind != CompletionKind::Function {
            continue;
        }
        let Some(open) = (i + 2..tokens.len()).find(|&index| {
            matches!(
                tokens[index].kind,
                TokenKind::OpenParen | TokenKind::OpenBrace | TokenKind::Semi
            )
        }) else {
            continue;
        };
        if tokens[open].kind != TokenKind::OpenParen {
            continue;
        }
        let Some(&close) = pairs.get(&open) else {
            continue;
        };
        let Some(body) = (close + 1..tokens.len()).find(|&index| {
            matches!(tokens[index].kind, TokenKind::OpenBrace | TokenKind::Semi)
                || declaration_kind(tree.token_text(tokens[index])).is_some()
        }) else {
            continue;
        };
        let Some(&body_scope) = brace_scope.get(&body) else {
            continue;
        };
        if scopes[body_scope].contains(cursor) {
            for parameter in parameters(tree, tokens, open + 1, close, &pairs) {
                result.push((scopes[body_scope].depth, tokens[body].span.start, parameter));
            }
        }
    }
    // Kotlin-style lambda parameters belong to their brace scope, not its parent.
    for (&open, &id) in &brace_scope {
        if !scopes[id].contains(cursor) {
            continue;
        }
        let end = pairs.get(&open).copied().unwrap_or(tokens.len());
        let mut arrow = open + 1;
        while arrow + 1 < end {
            if tokens[arrow].kind == TokenKind::Minus && tokens[arrow + 1].kind == TokenKind::Gt {
                for parameter in parameters(tree, tokens, open + 1, arrow, &pairs) {
                    result.push((scopes[id].depth, tokens[open].span.start, parameter));
                }
                break;
            }
            if matches!(
                tokens[arrow].kind,
                TokenKind::Eq | TokenKind::Semi | TokenKind::OpenBrace
            ) || declaration_kind(tree.token_text(tokens[arrow])).is_some()
            {
                break;
            }
            if let Some(&close) = pairs.get(&arrow) {
                arrow = close;
            }
            arrow += 1;
        }
    }
    // Insertion order makes the nearest scope win over outer declarations.
    result.sort_by_key(|(depth, position, _)| (*depth, *position));
    result.into_iter().map(|(_, _, symbol)| symbol).collect()
}

fn binding_initialized(
    tree: &SyntaxTree,
    tokens: &[&SyntaxToken],
    start: usize,
    cursor: usize,
    pairs: &BTreeMap<usize, usize>,
) -> bool {
    let mut previous_end = tokens[start - 1].span.end;
    let mut i = start;
    while i < tokens.len() && tokens[i].span.start < cursor {
        let token = tokens[i];
        if tree.source[previous_end..token.span.start].contains('\n')
            || matches!(token.kind, TokenKind::Semi | TokenKind::CloseBrace)
        {
            return true;
        }
        if token.span.end >= cursor {
            return false;
        }
        if let Some(&close) = pairs.get(&i) {
            // Captured names also cannot refer to the binding currently being
            // initialized. Skip complete tuple/list/lambda initializers.
            if tokens[close].span.end >= cursor {
                return false;
            }
            i = close;
        } else if matches!(
            token.kind,
            TokenKind::OpenBrace | TokenKind::OpenParen | TokenKind::OpenBracket
        ) {
            return false;
        }
        previous_end = tokens[i].span.end;
        i += 1;
    }
    tree.source[previous_end..cursor].contains('\n')
}

fn parameters(
    tree: &SyntaxTree,
    tokens: &[&SyntaxToken],
    start: usize,
    end: usize,
    pairs: &BTreeMap<usize, usize>,
) -> Vec<CompletionSymbol> {
    let mut result = Vec::new();
    let mut segment = start;
    let mut i = start;
    let mut angles = 0usize;
    while i <= end {
        let at_end = i == end;
        if at_end || tokens[i].kind == TokenKind::Comma && angles == 0 {
            if segment < i && tokens[segment].kind == TokenKind::Ident {
                let name = tree.token_text(tokens[segment]);
                let has_type = segment + 1 < i && tokens[segment + 1].kind == TokenKind::Colon;
                if !KEYWORDS.contains(&name) && (has_type || segment + 1 == i) {
                    result.push(CompletionSymbol {
                        name: name.into(),
                        kind: CompletionKind::Variable,
                        detail: format!(
                            "parameter {}",
                            tree.source[tokens[segment].span.start..tokens[i - 1].span.end].trim()
                        ),
                        documentation: None,
                    });
                }
            }
            segment = i + 1;
        } else {
            match tokens[i].kind {
                TokenKind::Lt => angles += 1,
                TokenKind::Gt => angles = angles.saturating_sub(1),
                _ => {}
            }
            if let Some(&close) = pairs.get(&i) {
                i = close;
            }
        }
        i += 1;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_marker(source: &str) -> Vec<CompletionItem> {
        let cursor = source.find('|').expect("cursor marker");
        complete(&source.replacen('|', "", 1), cursor, &[])
    }
    fn names(items: &[CompletionItem]) -> Vec<&str> {
        items.iter().map(|item| item.label.as_str()).collect()
    }
    fn api() -> Vec<CompletionSymbol> {
        ["ui.open", "ui.widgets.button", "ui.widgets.text"]
            .map(|name| CompletionSymbol {
                name: name.into(),
                kind: CompletionKind::Function,
                detail: format!("fn {name}() -> Unit"),
                documentation: None,
            })
            .into()
    }

    #[test]
    fn unfinished_source_preserves_scope_and_forward_function_declarations() {
        let items = at_marker(
            "let alice = 1\nfn greet() {}\nfn elsewhere() { let bob = 2 }\nif true {\n let carol = 3\n |\n",
        );
        let labels = names(&items);
        assert!(labels.contains(&"alice"));
        assert!(labels.contains(&"carol"));
        assert!(labels.contains(&"greet"));
        assert!(!labels.contains(&"bob"));
        assert!(names(&at_marker("gre|\nfn greet() {} ")).contains(&"greet"));
        assert!(!names(&at_marker("al|\nlet alice = 1")).contains(&"alice"));
    }

    #[test]
    fn nearest_scope_wins_and_closed_blocks_do_not_leak() {
        let items = at_marker("let alice: String = \"name\"\nif true { let alice: Int = 1\n al| }");
        assert_eq!(items[0].detail, "let alice: Int");
        let items = at_marker("let alice: String = \"name\"\nif true { let alice: Int = 1 }\nal|");
        assert_eq!(items[0].detail, "let alice: String");
        assert!(!names(&at_marker("if true { let bob = 1 }\nbo|")).contains(&"bob"));
    }

    #[test]
    fn unicode_replacements_are_valid_and_replace_the_whole_identifier() {
        let source = "let 名前 = 1\n名|前";
        let items = at_marker(source);
        assert_eq!(names(&items), ["名前"]);
        let text = source.replace('|', "");
        assert_eq!(&text[items[0].replacement.range()], "名前");
        assert!(complete(&text, text.find('名').expect("unicode") + 1, &[]).is_empty());
        assert!(complete(&text, text.len() + 1, &[]).is_empty());
    }

    #[test]
    fn repeated_calls_are_deterministic_and_do_not_mutate_source() {
        let source = "global let alice = 1\nfn bob(value: Int) {\n";
        assert_eq!(
            complete(source, source.len(), &api()),
            complete(source, source.len(), &api())
        );
    }

    #[test]
    fn exported_project_symbols_do_not_leak_private_or_nested_bindings() {
        let symbols = exported_symbols(
            "global fn greet(alice: String) { let bob = alice }\nglobal let score: Int = 1\nfn private() {}\nlet local = 2\nglobal struct Player { name: String }",
        );
        let labels: Vec<_> = symbols.iter().map(|symbol| symbol.name.as_str()).collect();
        assert_eq!(labels, ["greet", "score", "Player"]);
        assert!(symbols[0].detail.contains("greet(alice: String)"));
        assert!(!symbols[0].detail.contains("bob"));
        assert!(exported_symbols("global fn unfinished(").is_empty());
        let symbols =
            exported_symbols_for_module(Some("trial.helpers"), "global fn answer() { 42 }");
        assert_eq!(symbols[0].name, "trial.helpers.answer");
    }

    #[test]
    fn completes_at_module_paths_and_first_class_module_bindings() {
        let mut symbols = exported_symbols_for_module(
            Some("trial.helpers"),
            "global fn answer() -> Int { 42 }\nglobal let limit: Int = 3",
        );
        symbols.extend(api());

        let at_root = {
            let src = "story.goto(@|)";
            let cur = src.find('|').unwrap();
            complete(&src.replacen('|', "", 1), cur, &symbols)
        };
        let root_labels = names(&at_root);
        assert!(root_labels.contains(&"root"));
        assert!(root_labels.contains(&"super"));
        assert!(root_labels.contains(&"trial"));

        let at_sub = {
            let src = "story.goto(@trial.|)";
            let cur = src.find('|').unwrap();
            complete(&src.replacen('|', "", 1), cur, &symbols)
        };
        assert_eq!(names(&at_sub), ["helpers"]);

        let via_alias = {
            let src = "let h = @trial.helpers\nh.|";
            let cur = src.find('|').unwrap();
            complete(&src.replacen('|', "", 1), cur, &symbols)
        };
        assert_eq!(names(&via_alias), ["answer", "limit"]);

        let via_destructure = {
            let src = "let .{ answer } = @trial.helpers\nans|";
            let cur = src.find('|').unwrap();
            complete(&src.replacen('|', "", 1), cur, &symbols)
        };
        assert!(names(&via_destructure).contains(&"answer"));
    }

    #[test]
    fn completes_fluent_call_chains() {
        let symbols = vec![
            CompletionSymbol {
                name: "char.pose".into(),
                detail: "fn pose(name: String)".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "char.at".into(),
                detail: "fn at(x: Float, y: Float)".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
            CompletionSymbol {
                name: "char.scale".into(),
                detail: "fn scale(factor: Float)".into(),
                kind: CompletionKind::Function,
                documentation: None,
            },
        ];

        let direct = {
            let src = "char(\"hero\").|";
            let cur = src.find('|').unwrap();
            complete(&src.replacen('|', "", 1), cur, &symbols)
        };
        assert_eq!(names(&direct), ["at", "pose", "scale"]);

        let chained = {
            let src = "char(\"hero\").pose(\"smile\").sc|";
            let cur = src.find('|').unwrap();
            complete(&src.replacen('|', "", 1), cur, &symbols)
        };
        assert_eq!(names(&chained), ["scale"]);
    }

    #[test]
    fn completes_and_hovers_implicit_receiver_members_with_isolation() {
        let symbols = vec![
            CompletionSymbol {
                name: "choice".into(),
                detail: "fn choice(TextTemplate, ChoiceBuilder.() -> ()) -> Int".into(),
                kind: CompletionKind::Function,
                documentation: Some("Present a player choice.".into()),
            },
            CompletionSymbol {
                name: "ChoiceBuilder.option".into(),
                detail: "fn ChoiceBuilder.option(TextTemplate) -> OptionBuilder".into(),
                kind: CompletionKind::Function,
                documentation: Some("Declare a choice option.".into()),
            },
        ];

        // Inside `choice("...") { op| }` -> suggests `option`.
        let inside_choice = {
            let src = "choice(\"Where?\") { op| }";
            let cur = src.find('|').unwrap();
            complete(&src.replacen('|', "", 1), cur, &symbols)
        };
        assert!(
            names(&inside_choice).contains(&"option"),
            "expected `option` inside choice block, got: {:?}",
            names(&inside_choice)
        );

        // Inside `choice { if flag { op| } }` -> still suggests `option`.
        let inside_if = {
            let src = "choice { if flag { op| } }";
            let cur = src.find('|').unwrap();
            complete(&src.replacen('|', "", 1), cur, &symbols)
        };
        assert!(
            names(&inside_if).contains(&"option"),
            "expected `option` inside control-flow within choice, got: {:?}",
            names(&inside_if)
        );

        // Inside `choice { option("A") { op| } }` -> does NOT leak `option` into non-receiver body.
        let inside_option_body = {
            let src = "choice { option(\"A\") { op| } }";
            let cur = src.find('|').unwrap();
            complete(&src.replacen('|', "", 1), cur, &symbols)
        };
        assert!(
            !names(&inside_option_body).contains(&"option"),
            "must NOT leak `option` into option body, got: {:?}",
            names(&inside_option_body)
        );

        // Inside `choice { option("A").enable(true) { op| } }` -> also isolated from outer `ChoiceBuilder`.
        let inside_chained_option_body = {
            let src = "choice { option(\"A\").enable(true) { op| } }";
            let cur = src.find('|').unwrap();
            complete(&src.replacen('|', "", 1), cur, &symbols)
        };
        assert!(
            !names(&inside_chained_option_body).contains(&"option"),
            "must NOT leak `option` into chained option body, got: {:?}",
            names(&inside_chained_option_body)
        );

        // Hover on `option` inside `choice { option("A") {} }` resolves `ChoiceBuilder.option`.
        let src = "choice { option(\"A\") {} }";
        let tree = SyntaxTree::parse(src);
        let opt_offset = src.find("option").unwrap() + 2;
        let hover = crate::hover::hover_in_tree(&tree, opt_offset, &symbols, None)
            .expect("expected hover info for implicit receiver method `option`");
        assert!(
            hover.signature.contains("ChoiceBuilder.option"),
            "unexpected hover signature: {}",
            hover.signature
        );
        assert_eq!(hover.documentation.as_deref(), Some("Declare a choice option."));
    }
}
