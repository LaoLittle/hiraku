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
/// (`std/core.hks`) and built-in standard library modules (`std/testing.hks`).
pub fn core_stdlib_symbols() -> Vec<CompletionSymbol> {
    let core_tree = SyntaxTree::parse(hiraku_script::CORE_STDLIB_SOURCE);
    let mut symbols = stdlib_symbols_from_tree(None, &core_tree);
    let testing_tree = SyntaxTree::parse(hiraku_script::TESTING_STDLIB_SOURCE);
    symbols.extend(stdlib_symbols_from_tree(Some("std.testing"), &testing_tree));
    symbols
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
    if let Some((literal_span, interp)) = crate::strings::interpolation_at(tree, byte_offset) {
        let virtual_src =
            crate::strings::virtual_source_for_interpolation(source, literal_span, interp);
        let virtual_tree = SyntaxTree::parse(virtual_src);
        return complete_tree_in_module(&virtual_tree, byte_offset, symbols, current_module);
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

    // 0. `@:` built-in attribute completion (`@:|` or `@:ra|`).
    if before >= 2
        && tokens[before - 2].kind == TokenKind::At
        && tokens[before - 1].kind == TokenKind::Colon
        && tokens[before - 2].span.end == tokens[before - 1].span.start
        && tokens[before - 1].span.end == replacement.start
    {
        let mut candidates = BTreeMap::new();
        for spec in hiraku_script::BuiltinAttributeRegistry::all() {
            add(
                &mut candidates,
                spec.name,
                CompletionKind::Keyword,
                spec.signature,
                prefix,
                replacement,
            );
        }
        return candidates.into_values().collect();
    }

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

    let has_leading_dot = before > 0 && tokens[before - 1].kind == TokenKind::Dot;
    let chain = if has_leading_dot {
        extract_access_chain(tree, &tokens, before - 1)
    } else {
        None
    };
    // A leading-dot expression needs a contextual receiver type. Do not offer
    // arbitrary root functions as enum variants or static methods.
    if has_leading_dot && chain.as_ref().is_none_or(Vec::is_empty) {
        return Vec::new();
    }
    // A declaration's name is being written, not a reference to an existing one.
    if !has_leading_dot
        && before > 0
        && declaration_kind(tree.token_text(tokens[before - 1])).is_some()
    {
        return Vec::new();
    }

    let implicit_receiver =
        enclosing_implicit_receiver_type(tree, &tokens, byte_offset, symbols);

    let is_type_context = is_type_test_target_context(tree, &tokens, before, replacement.start);
    let is_qualified_type_context = has_leading_dot
        && before >= 2
        && tokens[before - 2].kind == TokenKind::Ident
        && is_type_test_target_context(tree, &tokens, before - 2, tokens[before - 2].span.start);

    let destructured_map: BTreeMap<String, String> = bindings.destructured.iter().cloned().collect();
    let mut candidates = BTreeMap::new();
    if let Some(steps) = chain {
        // A bare dot is not yet a valid member expression. Preserve every
        // offset while recovering the receiver and its lexical scope.
        let recovered = if tree.ast.is_none() && prefix.is_empty() {
            let mut draft = source.to_owned();
            draft.replace_range(tokens[before - 1].span.range(), " ");
            Some(SyntaxTree::parse(draft))
        } else {
            None
        };
        let tree = recovered.as_ref().unwrap_or(tree);
        // Evaluate lexical & smart-cast scope at the receiver before `.` so single-expression
        // `when` arms (`is MyStruct -> v.`) and `&&` conditions (`if v is MyStruct && v.`)
        // remain inside the narrowed expression span after blanking `.`.
        let scope_offset = tokens[before - 1].span.start;
        if steps.len() == 1 && matches!(&steps[0], ChainStep::Ident(n) if n == "Self") {
            collect_self_completions(
                tree,
                &tokens,
                scope_offset,
                &mut candidates,
                prefix,
                replacement,
            );
        }
        if let Some(resolved) = resolve_chain_receiver(
            tree,
            &steps,
            scope_offset,
            &bindings.aliases,
            &destructured_map,
            implicit_receiver.as_deref(),
            symbols,
        ) {
            match resolved {
                ResolvedReceiver::Type(type_name) => {
                    let dot = format!("{type_name}.");
                    for symbol in symbols {
                        if let Some(name) = symbol.name.strip_prefix(&dot) {
                            add_path(&mut candidates, name, symbol, prefix, replacement);
                        }
                    }
                    collect_local_type_members(tree, &type_name, &mut candidates, prefix, replacement);
                }
                ResolvedReceiver::Namespace(ns) => {
                    let dot = format!("{ns}.");
                    for symbol in symbols {
                        if is_qualified_type_context && symbol.kind != CompletionKind::Type {
                            continue;
                        }
                        if let Some(name) = symbol.name.strip_prefix(&dot) {
                            add_path(&mut candidates, name, symbol, prefix, replacement);
                        }
                    }
                    if !is_qualified_type_context {
                        collect_local_type_members(tree, &ns, &mut candidates, prefix, replacement);
                    }
                }
                ResolvedReceiver::InlineRecord(fields) => {
                    for (field_name, field_ty) in fields {
                        let detail = match field_ty {
                            Some(BindingType::Named(t)) => format!("{field_name}: {t}"),
                            Some(BindingType::Applied { name, .. }) => format!("{field_name}: {name}"),
                            Some(BindingType::Optional(_)) => format!("{field_name}: Optional"),
                            Some(BindingType::InlineRecord(_)) => format!("{field_name}: Record"),
                            Some(BindingType::Tuple(_)) => format!("{field_name}: Tuple"),
                            None => field_name.clone(),
                        };
                        add(
                            &mut candidates,
                            &field_name,
                            CompletionKind::Field,
                            &detail,
                            prefix,
                            replacement,
                        );
                    }
                }
            }
        }
    } else {
        if !is_type_context
            && let Some(receiver_type) = &implicit_receiver
        {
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
            if is_type_context {
                if symbol.kind == CompletionKind::Type && !symbol.name.contains('.') {
                    add(
                        &mut candidates,
                        &symbol.name,
                        symbol.kind,
                        &symbol.detail,
                        prefix,
                        replacement,
                    );
                }
            } else {
                add_path(&mut candidates, &symbol.name, symbol, prefix, replacement);
            }
            for (local_name, qualified) in &destructured_lookup {
                if symbol.name == *qualified
                    && (!is_type_context || symbol.kind == CompletionKind::Type)
                {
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
    if !has_leading_dot {
        if is_type_context {
            for (alias, target_mod) in &bindings.aliases {
                add(
                    &mut candidates,
                    alias,
                    CompletionKind::Module,
                    &format!("module @{target_mod}"),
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
                if declaration.kind == CompletionKind::Type {
                    add(
                        &mut candidates,
                        &declaration.name,
                        declaration.kind,
                        &declaration.detail,
                        prefix,
                        replacement,
                    );
                }
            }
            for tp in enclosing_type_parameters(tree, &tokens, byte_offset) {
                add(
                    &mut candidates,
                    &tp,
                    CompletionKind::Type,
                    "type parameter",
                    prefix,
                    replacement,
                );
            }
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
                auto_imports.retain(|item| item.kind == CompletionKind::Type);
            }
        } else {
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
            if let Some(ast) = &tree.ast {
                let destructured_map: BTreeMap<String, String> =
                    bindings.destructured.iter().cloned().collect();
                let resolved = crate::scope::resolved_binding_types_at(
                    &ast.statements,
                    tree.source.as_ref(),
                    byte_offset,
                    &|callee| lookup_callable_return_expr_str(symbols, &destructured_map, callee),
                );
                for pb in crate::scope::visible_pattern_bindings_at(&ast.statements, byte_offset) {
                    let kw = if pb.mutable { "var" } else { "let" };
                    let detail = match resolved.get(pb.name) {
                        Some((_, disp)) => format!("{kw} {}: {disp}", pb.name),
                        None => format!("{kw} {}", pb.name),
                    };
                    add(
                        &mut candidates,
                        pb.name,
                        CompletionKind::Variable,
                        &detail,
                        prefix,
                        replacement,
                    );
                }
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
    }

    let mut out: Vec<CompletionItem> = candidates.into_values().collect();
    if !has_leading_dot && !is_type_context {
        let label_items = collect_call_argument_label_completions(
            tree,
            source,
            &tokens,
            before,
            prefix,
            replacement,
            &bindings,
            implicit_receiver.as_deref(),
            symbols,
        );
        for item in label_items {
            if !out.iter().any(|existing| existing.label == item.label) {
                out.push(item);
            }
        }
    }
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
    let last_param = strip_param_attrs_and_default(params[last_start..].trim());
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

fn collect_self_completions(
    tree: &SyntaxTree,
    tokens: &[&SyntaxToken],
    byte_offset: usize,
    candidates: &mut BTreeMap<String, CompletionItem>,
    prefix: &str,
    replacement: Span,
) {
    let source = tree.source.as_ref();
    if let Some(ast) = &tree.ast {
        for stmt in &ast.statements {
            match stmt {
                Stmt::Protocol {
                    associated_types,
                    span,
                    ..
                } if span.start <= byte_offset && byte_offset <= span.end => {
                    for assoc in associated_types {
                        add(
                            candidates,
                            assoc,
                            CompletionKind::Type,
                            &format!("type {assoc}"),
                            prefix,
                            replacement,
                        );
                    }
                    return;
                }
                Stmt::Extend {
                    target,
                    protocol,
                    methods,
                    span,
                } if span.start <= byte_offset && byte_offset <= span.end => {
                    for member in methods {
                        if let Stmt::TypeAlias {
                            name,
                            ty,
                            span: alias_span,
                            ..
                        } = member
                        {
                            let detail =
                                format_header_detail(source, alias_span.start, ty.span.end);
                            add(
                                candidates,
                                name,
                                CompletionKind::Type,
                                &detail,
                                prefix,
                                replacement,
                            );
                        }
                    }
                    if let Some(proto_ty) = protocol
                        && let Some(proto_name) = type_expr_head(proto_ty)
                    {
                        for other in &ast.statements {
                            if let Stmt::Protocol {
                                name,
                                associated_types,
                                ..
                            } = other
                                && name == &proto_name
                            {
                                for assoc in associated_types {
                                    if !candidates.contains_key(assoc) {
                                        add(
                                            candidates,
                                            assoc,
                                            CompletionKind::Type,
                                            &format!("type {assoc}"),
                                            prefix,
                                            replacement,
                                        );
                                    }
                                }
                            }
                        }
                        for assoc in crate::builtins::core_protocol_associated_types(&proto_name) {
                            if !candidates.contains_key(assoc) {
                                add(
                                    candidates,
                                    assoc,
                                    CompletionKind::Type,
                                    &format!("type {assoc}"),
                                    prefix,
                                    replacement,
                                );
                            }
                        }
                    }
                    if let Some(owner) = type_expr_head(target) {
                        collect_local_type_members(tree, &owner, candidates, prefix, replacement);
                    }
                    return;
                }
                _ => {}
            }
        }
    }

    // Resilient token-level fallback for unfinished `protocol` / `extend` blocks
    // (e.g. typing `fn combine(self, rhs: Tag) -> Self.` before `{}`).
    let mut protocol_assocs: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut enclosing_proto: Option<&str> = None;
    let mut enclosing_block: Option<(usize, usize)> = None;

    let mut depth = 0usize;
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = tokens[i];
        if depth == 0
            && tok.kind == TokenKind::Ident
            && matches!(tree.token_text(tok), "protocol" | "extend")
        {
            let kw = tree.token_text(tok);
            let mut j = i + 1;
            let mut colon_proto: Option<&str> = None;
            let first_ident = tokens
                .get(j)
                .filter(|t| t.kind == TokenKind::Ident)
                .map(|t| tree.token_text(t));
            while j < tokens.len() && tokens[j].kind != TokenKind::OpenBrace {
                if kw == "extend"
                    && tokens[j].kind == TokenKind::Colon
                    && let Some(p_tok) = tokens.get(j + 1)
                    && p_tok.kind == TokenKind::Ident
                {
                    colon_proto = Some(tree.token_text(p_tok));
                }
                j += 1;
            }
            if j < tokens.len() && tokens[j].kind == TokenKind::OpenBrace {
                let open_idx = j;
                let open_end = tokens[open_idx].span.end;
                let mut b_depth = 1usize;
                let mut k = open_idx + 1;
                let mut local_types: Vec<&str> = Vec::new();
                while k < tokens.len() && b_depth > 0 {
                    match tokens[k].kind {
                        TokenKind::OpenBrace => b_depth += 1,
                        TokenKind::CloseBrace => b_depth -= 1,
                        TokenKind::Ident
                            if b_depth == 1
                                && tree.token_text(tokens[k]) == "type"
                                && tokens
                                    .get(k + 1)
                                    .is_some_and(|n| n.kind == TokenKind::Ident) =>
                        {
                            let assoc_name = tree.token_text(tokens[k + 1]);
                            if !KEYWORDS.contains(&assoc_name) {
                                local_types.push(assoc_name);
                            }
                        }
                        _ => {}
                    }
                    k += 1;
                }
                let close_end = if b_depth == 0 {
                    tokens[k - 1].span.end
                } else {
                    source.len()
                };
                if kw == "protocol"
                    && let Some(pname) = first_ident
                {
                    protocol_assocs.insert(pname, local_types);
                }
                if open_end <= byte_offset && byte_offset <= close_end {
                    enclosing_block = Some((open_idx + 1, k.saturating_sub(usize::from(b_depth == 0))));
                    enclosing_proto = if kw == "protocol" {
                        first_ident
                    } else {
                        colon_proto
                    };
                }
                i = k;
                continue;
            }
        }
        match tok.kind {
            TokenKind::OpenBrace => depth += 1,
            TokenKind::CloseBrace => depth = depth.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }

    if let Some((body_start, body_end)) = enclosing_block {
        let mut b_depth = 1usize;
        let mut idx = body_start;
        while idx < body_end {
            match tokens[idx].kind {
                TokenKind::OpenBrace => b_depth += 1,
                TokenKind::CloseBrace => b_depth = b_depth.saturating_sub(1),
                TokenKind::Ident
                    if b_depth == 1
                        && tree.token_text(tokens[idx]) == "type"
                        && tokens
                            .get(idx + 1)
                            .is_some_and(|n| n.kind == TokenKind::Ident) =>
                {
                    let name_tok = tokens[idx + 1];
                    let assoc = tree.token_text(name_tok);
                    if !KEYWORDS.contains(&assoc) {
                        let mut end = name_tok.span.end;
                        let mut m = idx + 2;
                        while m < body_end {
                            if matches!(
                                tokens[m].kind,
                                TokenKind::Semi | TokenKind::OpenBrace | TokenKind::CloseBrace
                            ) || source[tokens[m - 1].span.end..tokens[m].span.start]
                                .contains('\n')
                            {
                                break;
                            }
                            end = tokens[m].span.end;
                            m += 1;
                        }
                        let detail = format_header_detail(source, tokens[idx].span.start, end);
                        add(
                            candidates,
                            assoc,
                            CompletionKind::Type,
                            &detail,
                            prefix,
                            replacement,
                        );
                    }
                }
                _ => {}
            }
            idx += 1;
        }
    }

    if let Some(proto_name) = enclosing_proto {
        if let Some(list) = protocol_assocs.get(proto_name) {
            for assoc in list {
                if !candidates.contains_key(*assoc) {
                    add(
                        candidates,
                        assoc,
                        CompletionKind::Type,
                        &format!("type {assoc}"),
                        prefix,
                        replacement,
                    );
                }
            }
        }
        for assoc in crate::builtins::core_protocol_associated_types(proto_name) {
            if !candidates.contains_key(assoc) {
                add(
                    candidates,
                    assoc,
                    CompletionKind::Type,
                    &format!("type {assoc}"),
                    prefix,
                    replacement,
                );
            }
        }
    }
}

fn collect_local_type_members(
    tree: &SyntaxTree,
    type_name: &str,
    candidates: &mut BTreeMap<String, CompletionItem>,
    prefix: &str,
    replacement: Span,
) {
    let source = tree.source.as_ref();
    if let Some(ast) = &tree.ast {
        for stmt in &ast.statements {
            match stmt {
                Stmt::Struct { name, ty, .. } if name == type_name => {
                    if let TypeExprKind::Record(fields) = &ty.kind {
                        for field in fields {
                            let detail =
                                format_header_detail(source, field.span.start, field.span.end);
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
                        match method {
                            Stmt::Function {
                                name, span, body, ..
                            } => {
                                let detail =
                                    format_header_detail(source, span.start, body.span.start);
                                add(
                                    candidates,
                                    name,
                                    CompletionKind::Function,
                                    &detail,
                                    prefix,
                                    replacement,
                                );
                            }
                            Stmt::Property {
                                name,
                                ty,
                                instance: true,
                                ..
                            } => {
                                let ty_str = format_header_detail(source, ty.span.start, ty.span.end);
                                add(
                                    candidates,
                                    name,
                                    CompletionKind::Field,
                                    &format!("{name}: {ty_str}"),
                                    prefix,
                                    replacement,
                                );
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        return;
    }

    // Resilient token fallback when the file is temporarily unparseable (e.g. trailing `.`
    // right before the cursor while typing `player.`).
    let non_trivia: Vec<&SyntaxToken> = tree
        .tokens
        .iter()
        .filter(|t| !trivia(t.kind))
        .collect();
    let mut i = 0usize;
    while i < non_trivia.len() {
        if non_trivia[i].kind == TokenKind::Ident
            && tree.token_text(non_trivia[i]) == "struct"
            && i + 2 < non_trivia.len()
            && non_trivia[i + 1].kind == TokenKind::Ident
            && tree.token_text(non_trivia[i + 1]) == type_name
        {
            let mut j = i + 2;
            while j < non_trivia.len() && non_trivia[j].kind != TokenKind::OpenBrace {
                j += 1;
            }
            if j < non_trivia.len() && non_trivia[j].kind == TokenKind::OpenBrace {
                j += 1;
                let mut depth = 1usize;
                while j < non_trivia.len() && depth > 0 {
                    match non_trivia[j].kind {
                        TokenKind::OpenBrace => depth += 1,
                        TokenKind::CloseBrace => depth -= 1,
                        TokenKind::Ident
                            if depth == 1
                                && j + 2 < non_trivia.len()
                                && non_trivia[j + 1].kind == TokenKind::Colon =>
                        {
                            let fname = tree.token_text(non_trivia[j]);
                            let ty_start = non_trivia[j].span.start;
                            let mut ty_end = non_trivia[j + 2].span.end;
                            let mut k = j + 2;
                            while k < non_trivia.len()
                                && !matches!(
                                    non_trivia[k].kind,
                                    TokenKind::Comma | TokenKind::CloseBrace
                                )
                            {
                                ty_end = non_trivia[k].span.end;
                                k += 1;
                            }
                            let detail = format_header_detail(source, ty_start, ty_end);
                            add(
                                candidates,
                                fname,
                                CompletionKind::Field,
                                &detail,
                                prefix,
                                replacement,
                            );
                            j = k;
                            continue;
                        }
                        _ => {}
                    }
                    j += 1;
                }
                i = j;
                continue;
            }
        }
        if non_trivia[i].kind == TokenKind::Ident && tree.token_text(non_trivia[i]) == "extend" {
            // Support both `extend TypeName` and `extend<T> TypeName`.
            let mut target_idx = i + 1;
            if target_idx < non_trivia.len() && non_trivia[target_idx].kind == TokenKind::Lt {
                let mut g = 1usize;
                target_idx += 1;
                while target_idx < non_trivia.len() && g > 0 {
                    match non_trivia[target_idx].kind {
                        TokenKind::Lt => g += 1,
                        TokenKind::Gt => g -= 1,
                        _ => {}
                    }
                    target_idx += 1;
                }
            }
            if target_idx < non_trivia.len()
                && non_trivia[target_idx].kind == TokenKind::Ident
                && tree.token_text(non_trivia[target_idx]) == type_name
            {
                let mut j = target_idx + 1;
                while j < non_trivia.len() && non_trivia[j].kind != TokenKind::OpenBrace {
                    j += 1;
                }
                if j < non_trivia.len() && non_trivia[j].kind == TokenKind::OpenBrace {
                    j += 1;
                    let mut depth = 1usize;
                    while j < non_trivia.len() && depth > 0 {
                        match non_trivia[j].kind {
                            TokenKind::OpenBrace => depth += 1,
                            TokenKind::CloseBrace => depth -= 1,
                            TokenKind::Ident
                                if depth == 1
                                    && tree.token_text(non_trivia[j]) == "fn"
                                    && j + 1 < non_trivia.len()
                                    && non_trivia[j + 1].kind == TokenKind::Ident =>
                            {
                                let mname = tree.token_text(non_trivia[j + 1]);
                                let fn_start = if j > 0
                                    && non_trivia[j - 1].kind == TokenKind::Ident
                                    && tree.token_text(non_trivia[j - 1]) == "global"
                                {
                                    non_trivia[j - 1].span.start
                                } else {
                                    non_trivia[j].span.start
                                };
                                let mut k = j + 2;
                                let mut header_end = non_trivia[j + 1].span.end;
                                while k < non_trivia.len()
                                    && non_trivia[k].kind != TokenKind::OpenBrace
                                    && non_trivia[k].kind != TokenKind::CloseBrace
                                {
                                    header_end = non_trivia[k].span.end;
                                    k += 1;
                                }
                                let detail = format_header_detail(source, fn_start, header_end);
                                add(
                                    candidates,
                                    mname,
                                    CompletionKind::Function,
                                    &detail,
                                    prefix,
                                    replacement,
                                );
                            }
                            _ => {}
                        }
                        j += 1;
                    }
                    i = j;
                    continue;
                }
            }
        }
        i += 1;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ChainStep {
    Ident(String),
    Call(String),
    Conditional { end: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BindingType {
    Named(String),
    Applied {
        name: String,
        args: Vec<Option<BindingType>>,
    },
    Optional(Box<BindingType>),
    InlineRecord(Vec<(String, Option<BindingType>)>),
    Tuple(Vec<Option<BindingType>>),
}

impl BindingType {
    fn into_receiver(self) -> Option<ResolvedReceiver> {
        match self {
            Self::Named(t) | Self::Applied { name: t, .. } => Some(ResolvedReceiver::Type(t)),
            Self::Optional(inner) => inner.into_receiver(),
            Self::InlineRecord(fields) => Some(ResolvedReceiver::InlineRecord(fields)),
            Self::Tuple(_) => None,
        }
    }

    fn head_name(&self) -> Option<&str> {
        match self {
            Self::Named(t) | Self::Applied { name: t, .. } => Some(t.as_str()),
            Self::Optional(inner) => inner.head_name(),
            Self::InlineRecord(_) | Self::Tuple(_) => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum ResolvedReceiver {
    Type(String),
    Namespace(String),
    InlineRecord(Vec<(String, Option<BindingType>)>),
}

/// Extracts an access/call chain immediately preceding `dot_idx` (where `tokens[dot_idx]` is `.`),
/// such as `char("hero").pose("smile").` -> `[Call("char"), Call("pose")]` or
/// `audio.bgm("x").volume(0.8).` -> `[Ident("audio"), Call("bgm"), Call("volume")]`.
pub(crate) fn extract_access_chain(
    tree: &SyntaxTree,
    tokens: &[&SyntaxToken],
    dot_idx: usize,
) -> Option<Vec<ChainStep>> {
    if tokens.get(dot_idx)?.kind != TokenKind::Dot {
        return None;
    }
    let mut steps = Vec::new();
    let mut pos = dot_idx;
    while pos > 0 {
        pos -= 1;
        match tokens[pos].kind {
            TokenKind::CloseBrace => {
                steps.push(ChainStep::Conditional { end: tokens[pos].span.end });
                break;
            }
            TokenKind::CloseParen => {
                // Match balanced `(...)` backwards.
                let mut depth = 1usize;
                let mut idx = pos;
                while depth > 0 {
                    if idx == 0 {
                        return None;
                    }
                    idx -= 1;
                    match tokens[idx].kind {
                        TokenKind::CloseParen => depth += 1,
                        TokenKind::OpenParen => depth -= 1,
                        _ => {}
                    }
                }
                // Skip optional generic type argument list `<...>` right before `(`.
                if idx > 0 && tokens[idx - 1].kind == TokenKind::Gt {
                    let mut gdepth = 1usize;
                    let mut gidx = idx - 1;
                    while gdepth > 0 {
                        if gidx == 0 {
                            break;
                        }
                        gidx -= 1;
                        match tokens[gidx].kind {
                            TokenKind::Gt => gdepth += 1,
                            TokenKind::Lt => gdepth -= 1,
                            _ => {}
                        }
                    }
                    if gdepth == 0 {
                        idx = gidx;
                    }
                }
                if idx == 0 || tokens[idx - 1].kind != TokenKind::Ident {
                    // Parenthesized expression, e.g. `(if cond { left } else { right }).member`.
                    if pos > idx + 1 && tokens[pos - 1].kind == TokenKind::CloseBrace {
                        steps.push(ChainStep::Conditional {
                            end: tokens[pos].span.end,
                        });
                        break;
                    }
                    return None;
                }
                pos = idx - 1;
                steps.push(ChainStep::Call(tree.token_text(tokens[pos]).to_string()));
            }
            TokenKind::Ident => {
                steps.push(ChainStep::Ident(tree.token_text(tokens[pos]).to_string()));
            }
            _ => {
                if steps.is_empty() {
                    return Some(Vec::new());
                }
                break;
            }
        }
        if pos > 0 && tokens[pos - 1].kind == TokenKind::Dot {
            pos -= 1;
            continue;
        }
        break;
    }
    steps.reverse();
    Some(steps)
}

/// Parses the nominal head return type after the top-level `->` in a function signature detail
/// string (e.g. `"fn char(name: String) -> Actor"` -> `Some("Actor")`, skipping nested `->`
/// inside parameter parentheses and returning `None` for `Unit`/`()`/`Never`).
pub(crate) fn parse_return_type_from_detail(detail: &str) -> Option<String> {
    let bytes = detail.as_bytes();
    let mut paren = 0usize;
    let mut angle = 0usize;
    let mut bracket = 0usize;
    let mut arrow_end = None;
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        match bytes[i] {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'<' => angle += 1,
            b'>' => angle = angle.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'-' if bytes[i + 1] == b'>' && paren == 0 && angle == 0 && bracket == 0 => {
                arrow_end = Some(i + 2);
                break;
            }
            _ => {}
        }
        i += 1;
    }
    let ret = detail[arrow_end?..].trim().trim_end_matches('?');
    if ret.is_empty() || ret == "()" || ret == "Unit" || ret == "Never" {
        return None;
    }
    let head = ret
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .next()?;
    if head.is_empty() || head == "Unit" || head == "Never" {
        None
    } else {
        Some(head.to_string())
    }
}

/// Looks up the return type of a top-level function (`owner = None`) or type/namespace method
/// (`owner = Some("Actor")`) from local AST/token declarations or injected/project `symbols`.
pub(crate) fn lookup_callable_return_type(
    tree: &SyntaxTree,
    symbols: &[CompletionSymbol],
    destructured: &BTreeMap<String, String>,
    owner: Option<&str>,
    name: &str,
) -> Option<String> {
    // 1. Local `fn` or `extend owner { fn ... }` declarations in the current document.
    if let Some(ast) = &tree.ast {
        for stmt in &ast.statements {
            match stmt {
                Stmt::Function {
                    name: fn_name,
                    return_type,
                    ..
                } if owner.is_none() && fn_name == name => {
                    if let Some(ty) = return_type.as_ref().and_then(type_expr_head)
                        && ty != "Unit"
                        && ty != "Never"
                    {
                        return Some(ty);
                    }
                }
                Stmt::Extend {
                    target, methods, ..
                } if owner.is_some() && type_expr_head(target).as_deref() == owner => {
                    for m in methods {
                        if let Stmt::Function {
                            name: fn_name,
                            return_type,
                            ..
                        } = m
                            && fn_name == name
                            && let Some(ty) = return_type.as_ref().and_then(type_expr_head)
                            && ty != "Unit"
                            && ty != "Never"
                        {
                            return Some(ty);
                        }
                    }
                }
                _ => {}
            }
        }
    } else if owner.is_none() {
        if let Some(ret) = scan_token_fn_return_type(tree, name) {
            return Some(ret);
        }
    }

    // 2. Host, stdlib, and indexed project symbols.
    if let Some(owner) = owner {
        let qualified = format!("{owner}.{name}");
        for sym in symbols {
            if sym.name == qualified
                && let Some(ret) = parse_return_type_from_detail(&sym.detail)
            {
                return Some(ret);
            }
        }
    } else {
        for sym in symbols {
            if sym.name == name
                && let Some(ret) = parse_return_type_from_detail(&sym.detail)
            {
                return Some(ret);
            }
        }
        if let Some(target_mod) = destructured.get(name) {
            let qualified = format!("{target_mod}.{name}");
            for sym in symbols {
                if sym.name == qualified
                    && let Some(ret) = parse_return_type_from_detail(&sym.detail)
                {
                    return Some(ret);
                }
            }
        }
    }
    None
}

fn scan_token_fn_return_type(tree: &SyntaxTree, fn_name: &str) -> Option<String> {
    let non_trivia: Vec<&SyntaxToken> = tree
        .tokens
        .iter()
        .filter(|t| !trivia(t.kind))
        .collect();
    let mut i = 0usize;
    while i + 2 < non_trivia.len() {
        if non_trivia[i].kind == TokenKind::Ident
            && tree.token_text(non_trivia[i]) == "fn"
            && non_trivia[i + 1].kind == TokenKind::Ident
            && tree.token_text(non_trivia[i + 1]) == fn_name
        {
            let mut j = i + 2;
            if j < non_trivia.len() && non_trivia[j].kind == TokenKind::Lt {
                let mut d = 1usize;
                j += 1;
                while j < non_trivia.len() && d > 0 {
                    match non_trivia[j].kind {
                        TokenKind::Lt => d += 1,
                        TokenKind::Gt => d -= 1,
                        _ => {}
                    }
                    j += 1;
                }
            }
            if j < non_trivia.len() && non_trivia[j].kind == TokenKind::OpenParen {
                let mut d = 1usize;
                j += 1;
                while j < non_trivia.len() && d > 0 {
                    match non_trivia[j].kind {
                        TokenKind::OpenParen => d += 1,
                        TokenKind::CloseParen => d -= 1,
                        _ => {}
                    }
                    j += 1;
                }
            }
            if j + 2 < non_trivia.len()
                && non_trivia[j].kind == TokenKind::Minus
                && non_trivia[j + 1].kind == TokenKind::Gt
                && non_trivia[j + 2].kind == TokenKind::Ident
            {
                let ret = tree.token_text(non_trivia[j + 2]);
                if ret != "Unit" && ret != "Never" {
                    return Some(ret.to_string());
                }
            }
        }
        i += 1;
    }
    None
}

/// Evaluates an access/call chain left-to-right using lexical variable types, struct fields,
/// module aliases, and callable return types (`-> ReturnType`).
pub(crate) fn resolve_chain_receiver(
    tree: &SyntaxTree,
    steps: &[ChainStep],
    byte_offset: usize,
    aliases: &BTreeMap<String, String>,
    destructured: &BTreeMap<String, String>,
    implicit_receiver: Option<&str>,
    symbols: &[CompletionSymbol],
) -> Option<ResolvedReceiver> {
    let first = steps.first()?;
    let mut current = match first {
        ChainStep::Conditional { end } => {
            let expr = crate::scope::conditional_ending_at(&tree.ast.as_ref()?.statements, *end)?;
            let known = visible_binding_types(tree, expr.span.start, symbols, destructured);
            binding_type_from_expr(expr, tree, symbols, destructured, &known)?.into_receiver()?
        }
        ChainStep::Ident(name) => {
            if name == "self"
                && let Some(recv) = implicit_receiver
            {
                ResolvedReceiver::Type(recv.to_string())
            } else if let Some(target_mod) = aliases.get(name) {
                ResolvedReceiver::Namespace(target_mod.clone())
            } else if let Some(binding) =
                resolve_local_binding_type(tree, byte_offset, name, symbols, destructured)
                    .and_then(BindingType::into_receiver)
            {
                binding
            } else if let Some(ty) = symbols.iter().find_map(|sym| {
                (sym.name == *name && sym.kind == CompletionKind::Variable)
                    .then(|| extract_type_from_detail(&sym.detail))
                    .flatten()
            }) {
                ResolvedReceiver::Type(ty)
            } else {
                ResolvedReceiver::Namespace(name.clone())
            }
        }
        ChainStep::Call(name) => {
            if let Some(ret) = lookup_callable_return_type(tree, symbols, destructured, None, name)
            {
                ResolvedReceiver::Type(ret)
            } else if let Some(recv) = implicit_receiver
                && let Some(ret) =
                    lookup_callable_return_type(tree, symbols, destructured, Some(recv), name)
            {
                ResolvedReceiver::Type(ret)
            } else {
                ResolvedReceiver::Namespace(name.clone())
            }
        }
    };

    for step in &steps[1..] {
        current = match (current, step) {
            (ResolvedReceiver::Type(owner), ChainStep::Call(method))
            | (ResolvedReceiver::Namespace(owner), ChainStep::Call(method)) => {
                if let Some(ret) =
                    lookup_callable_return_type(tree, symbols, destructured, Some(&owner), method)
                {
                    ResolvedReceiver::Type(ret)
                } else {
                    ResolvedReceiver::Namespace(owner)
                }
            }
            (ResolvedReceiver::Type(owner), ChainStep::Ident(field)) => {
                if let Some(field_ty) = find_struct_field_type(tree, &owner, field).or_else(|| {
                    let qualified = format!("{owner}.{field}");
                    symbols.iter().find_map(|sym| {
                        (sym.name == qualified)
                            .then(|| extract_type_from_detail(&sym.detail))
                            .flatten()
                    })
                }) {
                    ResolvedReceiver::Type(field_ty)
                } else {
                    ResolvedReceiver::Namespace(format!("{owner}.{field}"))
                }
            }
            (ResolvedReceiver::Namespace(ns), ChainStep::Ident(member)) => {
                let qualified = format!("{ns}.{member}");
                if let Some(ty) = symbols.iter().find_map(|sym| {
                    (sym.name == qualified && sym.kind == CompletionKind::Variable)
                        .then(|| extract_type_from_detail(&sym.detail))
                        .flatten()
                }) {
                    ResolvedReceiver::Type(ty)
                } else {
                    ResolvedReceiver::Namespace(qualified)
                }
            }
            (ResolvedReceiver::InlineRecord(fields), ChainStep::Ident(field)) => {
                match fields.into_iter().find(|(n, _)| n == field).and_then(|(_, t)| t) {
                    Some(bt) => bt.into_receiver()?,
                    None => return None,
                }
            }
            (ResolvedReceiver::InlineRecord(_), ChainStep::Call(_))
            | (_, ChainStep::Conditional { .. }) => return None,
        };
    }

    Some(current)
}

fn extract_type_from_detail(detail: &str) -> Option<String> {
    let after_colon = detail.split_once(':')?.1.trim();
    let head = after_colon
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .next()?;
    if head.is_empty() {
        None
    } else {
        Some(head.to_string())
    }
}

fn binding_type_from_type_expr(ty: &hiraku_script::TypeExpr) -> Option<BindingType> {
    match &ty.kind {
        TypeExprKind::Named(name) => {
            (!matches!(name.as_str(), "Unit" | "Never")).then(|| BindingType::Named(name.clone()))
        }
        TypeExprKind::Applied { name, arguments } => {
            if name == "Optional" && arguments.len() == 1 {
                return binding_type_from_type_expr(&arguments[0])
                    .map(|inner| BindingType::Optional(Box::new(inner)));
            }
            (!matches!(name.as_str(), "Unit" | "Never")).then(|| BindingType::Applied {
                name: name.clone(),
                args: arguments.iter().map(binding_type_from_type_expr).collect(),
            })
        }
        TypeExprKind::Member { name, .. } => Some(BindingType::Named(name.clone())),
        TypeExprKind::Nullable(inner) => binding_type_from_type_expr(inner)
            .map(|inner_bt| BindingType::Optional(Box::new(inner_bt))),
        TypeExprKind::Tuple(items) => Some(BindingType::Tuple(
            items.iter().map(binding_type_from_type_expr).collect(),
        )),
        _ => None,
    }
}

fn substitute_binding_type_expr(
    ty: &hiraku_script::TypeExpr,
    subst: &BTreeMap<String, BindingType>,
) -> Option<BindingType> {
    match &ty.kind {
        TypeExprKind::Named(name) => {
            if let Some(rep) = subst.get(name) {
                return Some(rep.clone());
            }
            binding_type_from_type_expr(ty)
        }
        TypeExprKind::Applied { name, arguments } => {
            if name == "Optional" && arguments.len() == 1 {
                return substitute_binding_type_expr(&arguments[0], subst)
                    .map(|inner| BindingType::Optional(Box::new(inner)));
            }
            (!matches!(name.as_str(), "Unit" | "Never")).then(|| BindingType::Applied {
                name: name.clone(),
                args: arguments
                    .iter()
                    .map(|a| substitute_binding_type_expr(a, subst))
                    .collect(),
            })
        }
        TypeExprKind::Nullable(inner) => substitute_binding_type_expr(inner, subst)
            .map(|inner_bt| BindingType::Optional(Box::new(inner_bt))),
        TypeExprKind::Tuple(items) => Some(BindingType::Tuple(
            items
                .iter()
                .map(|i| substitute_binding_type_expr(i, subst))
                .collect(),
        )),
        _ => binding_type_from_type_expr(ty),
    }
}

fn lookup_local_struct_field_binding_type(
    tree: &SyntaxTree,
    struct_name: &str,
    field_name: &str,
) -> Option<BindingType> {
    let ast = tree.ast.as_ref()?;
    for stmt in &ast.statements {
        if let Stmt::Struct { name, ty, .. } = stmt
            && name == struct_name
            && let TypeExprKind::Record(fields) = &ty.kind
            && let Some(field) = fields.iter().find(|f| f.name == field_name)
        {
            return binding_type_from_type_expr(&field.ty);
        }
    }
    None
}

fn project_binding_type(
    mut ty: BindingType,
    path: &[crate::scope::PatternStep],
    tree: &SyntaxTree,
) -> Option<BindingType> {
    for step in path {
        match step {
            crate::scope::PatternStep::TupleIndex(idx) => match ty {
                BindingType::Tuple(mut elems) if *idx < elems.len() => {
                    ty = elems.swap_remove(*idx)?;
                }
                _ => return None,
            },
            crate::scope::PatternStep::VariantPayload { variant, index } => {
                if variant == "some" && *index == 0 {
                    if let BindingType::Optional(inner) = ty {
                        ty = *inner;
                        continue;
                    }
                }
                let (enum_name, args): (String, Vec<Option<BindingType>>) = match ty {
                    BindingType::Named(n) => (n, Vec::new()),
                    BindingType::Applied { name, args } => (name, args),
                    _ => return None,
                };
                let ast = tree.ast.as_ref()?;
                let mut resolved = None;
                for stmt in &ast.statements {
                    if let Stmt::Enum {
                        name,
                        type_parameters,
                        variants,
                        ..
                    } = stmt
                        && *name == enum_name
                        && let Some(v) = variants.iter().find(|v| v.name == *variant)
                        && let Some(field_ty) = v.fields.get(*index)
                    {
                        let mut subst = BTreeMap::new();
                        for (tp, arg) in type_parameters.iter().zip(args.iter()) {
                            if let Some(arg_bt) = arg {
                                subst.insert(tp.clone(), arg_bt.clone());
                            }
                        }
                        resolved = substitute_binding_type_expr(field_ty, &subst);
                        break;
                    }
                }
                ty = resolved?;
            }
        }
    }
    Some(ty)
}

fn parse_return_binding_type_from_detail(detail: &str) -> Option<BindingType> {
    let bytes = detail.as_bytes();
    let mut paren = 0usize;
    let mut angle = 0usize;
    let mut bracket = 0usize;
    let mut arrow_end = None;
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        match bytes[i] {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'<' => angle += 1,
            b'>' => angle = angle.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'-' if bytes[i + 1] == b'>' && paren == 0 && angle == 0 && bracket == 0 => {
                arrow_end = Some(i + 2);
                break;
            }
            _ => {}
        }
        i += 1;
    }
    let ret = detail[arrow_end?..].trim();
    if ret.is_empty() || ret == "()" || ret == "Unit" || ret == "Never" {
        return None;
    }
    if ret.starts_with('(') || ret.ends_with('?') || ret.contains('<') {
        let probe = format!("type __T = {ret}");
        let parsed = SyntaxTree::parse(probe.as_str());
        if parsed.errors.is_empty()
            && let Some(ast) = &parsed.ast
            && let Some(Stmt::TypeAlias { ty, .. }) = ast.statements.first()
        {
            return binding_type_from_type_expr(ty);
        }
    }
    parse_return_type_from_detail(detail).map(BindingType::Named)
}

fn lookup_callable_return_binding_type(
    tree: &SyntaxTree,
    symbols: &[CompletionSymbol],
    destructured: &BTreeMap<String, String>,
    owner: Option<&str>,
    name: &str,
) -> Option<BindingType> {
    if let Some(ast) = &tree.ast {
        for stmt in &ast.statements {
            match stmt {
                Stmt::Function {
                    name: fn_name,
                    return_type,
                    ..
                } if owner.is_none() && fn_name == name => {
                    if let Some(ty) = return_type.as_ref().and_then(binding_type_from_type_expr) {
                        return Some(ty);
                    }
                }
                Stmt::Extend {
                    target, methods, ..
                } if owner.is_some() && type_expr_head(target).as_deref() == owner => {
                    for m in methods {
                        if let Stmt::Function {
                            name: fn_name,
                            return_type,
                            ..
                        } = m
                            && fn_name == name
                            && let Some(ty) =
                                return_type.as_ref().and_then(binding_type_from_type_expr)
                        {
                            return Some(ty);
                        }
                    }
                }
                _ => {}
            }
        }
    } else if owner.is_none()
        && let Some(ret) = scan_token_fn_return_type(tree, name)
    {
        return Some(BindingType::Named(ret));
    }

    if let Some(owner) = owner {
        let qualified = format!("{owner}.{name}");
        for sym in symbols {
            if sym.name == qualified
                && let Some(ret) = parse_return_binding_type_from_detail(&sym.detail)
            {
                return Some(ret);
            }
        }
    } else {
        for sym in symbols {
            if sym.name == name
                && let Some(ret) = parse_return_binding_type_from_detail(&sym.detail)
            {
                return Some(ret);
            }
        }
        if let Some(target_mod) = destructured.get(name) {
            let qualified = format!("{target_mod}.{name}");
            for sym in symbols {
                if sym.name == qualified
                    && let Some(ret) = parse_return_binding_type_from_detail(&sym.detail)
                {
                    return Some(ret);
                }
            }
        }
    }
    None
}

fn binding_type_from_expr(
    expr: &hiraku_script::Expr,
    tree: &SyntaxTree,
    symbols: &[CompletionSymbol],
    destructured: &BTreeMap<String, String>,
    known: &BTreeMap<String, BindingType>,
) -> Option<BindingType> {
    use hiraku_script::ExprKind;
    match &expr.kind {
        ExprKind::Ident(name) => match known.get(name)? {
            BindingType::Named(ty) => Some(BindingType::Named(ty.clone())),
            BindingType::Applied { name, args } => Some(BindingType::Applied {
                name: name.clone(),
                args: args.clone(),
            }),
            BindingType::Optional(inner) => Some(BindingType::Optional(inner.clone())),
            BindingType::Tuple(elems) => Some(BindingType::Tuple(elems.clone())),
            BindingType::InlineRecord(_) => None,
        },
        ExprKind::Member { object, name } | ExprKind::SafeMember { object, name } => {
            let owner_bt = binding_type_from_expr(object, tree, symbols, destructured, known)?;
            let owner_name = owner_bt.head_name()?;
            let field_bt = lookup_local_struct_field_binding_type(tree, owner_name, name)?;
            if matches!(expr.kind, ExprKind::SafeMember { .. }) {
                Some(BindingType::Optional(Box::new(field_bt)))
            } else {
                Some(field_bt)
            }
        }
        ExprKind::If { then_block, else_block: Some(other), .. }
        | ExprKind::IfLet { then_block, else_block: Some(other), .. } => {
            crate::scope::branch_hint(then_block, other, |tail| binding_type_from_expr(tail, tree, symbols, destructured, known))
        }
        ExprKind::When { arms, .. } => {
            crate::scope::blocks_hint(arms.iter().map(|arm| &arm.body), |tail| {
                binding_type_from_expr(tail, tree, symbols, destructured, known)
            })
        }
        ExprKind::Cast { ty, mode, .. } => match mode {
            hiraku_script::CastMode::Is | hiraku_script::CastMode::IsNot => {
                Some(BindingType::Named("Bool".into()))
            }
            hiraku_script::CastMode::Static | hiraku_script::CastMode::Forced => {
                binding_type_from_type_expr(ty)
            }
            hiraku_script::CastMode::Optional => Some(BindingType::Named("Optional".into())),
        },
        ExprKind::TypedStructLiteral { type_name, .. } => {
            Some(BindingType::Named(type_name.clone()))
        }
        ExprKind::StructLiteral(fields) => Some(BindingType::InlineRecord(
            fields
                .iter()
                .map(|f| {
                    (
                        f.name.clone(),
                        binding_type_from_expr(&f.value, tree, symbols, destructured, known),
                    )
                })
                .collect(),
        )),
        ExprKind::Tuple(items) => Some(BindingType::Tuple(
            items
                .iter()
                .map(|item| binding_type_from_expr(item, tree, symbols, destructured, known))
                .collect(),
        )),
        ExprKind::TupleIndex { object, index, .. } => {
            let base = binding_type_from_expr(object, tree, symbols, destructured, known)?;
            project_binding_type(
                base,
                &[crate::scope::PatternStep::TupleIndex(*index as usize)],
                tree,
            )
        }
        ExprKind::Call {
            callee,
            trailing_block,
            ..
        } => {
            if matches!(&callee.kind, ExprKind::Ident(name) if name == "withContext")
                && let Some(block) = trailing_block
                && let Some(tail) = block.tail_expression()
            {
                return binding_type_from_expr(tail, tree, symbols, destructured, known);
            }
            match &callee.kind {
                ExprKind::Ident(name) => {
                    lookup_callable_return_binding_type(tree, symbols, destructured, None, name)
                }
                ExprKind::Member { object, name } => {
                    let owner = match &object.kind {
                        ExprKind::Ident(ns) => Some(ns.clone()),
                        _ => match binding_type_from_expr(object, tree, symbols, destructured, known)
                        {
                            Some(BindingType::Named(t)) => Some(t),
                            _ => None,
                        },
                    }?;
                    lookup_callable_return_binding_type(
                        tree,
                        symbols,
                        destructured,
                        Some(&owner),
                        name,
                    )
                }
                _ => None,
            }
        }
        ExprKind::String { .. } => Some(BindingType::Named("String".into())),
        ExprKind::Integer(_) => Some(BindingType::Named("Int".into())),
        ExprKind::Number { .. } => Some(BindingType::Named("Float".into())),
        ExprKind::Bool(_) => Some(BindingType::Named("Bool".into())),
        ExprKind::Duration(_) => Some(BindingType::Named("Duration".into())),
        ExprKind::List(_) => Some(BindingType::Named("List".into())),
        _ => None,
    }
}

fn visible_binding_types(
    tree: &SyntaxTree,
    byte_offset: usize,
    symbols: &[CompletionSymbol],
    destructured: &BTreeMap<String, String>,
) -> BTreeMap<String, BindingType> {
    let mut known = BTreeMap::new();
    if let Some(ast) = &tree.ast {
        crate::scope::visible_bindings_with_projection(
            &ast.statements,
            byte_offset,
            &mut |name, ty, value, path| {
                let hint = ty.and_then(binding_type_from_type_expr).or_else(|| {
                    let base = binding_type_from_expr(value?, tree, symbols, destructured, &known)?;
                    project_binding_type(base, path, tree)
                });
                if let Some(hint) = hint {
                    known.insert(name.to_owned(), hint);
                } else {
                    known.remove(name);
                }
            },
        );
        let smart_casts =
            crate::scope::smart_casts_at(&ast.statements, tree.source.as_ref(), byte_offset, &|callee| {
                lookup_callable_return_expr_str(symbols, destructured, callee)
            });
        for (name, sc) in smart_casts {
            if let Some(head) = sc.head {
                known.insert(name, BindingType::Named(head));
            } else {
                known.remove(&name);
            }
        }
    }
    known
}

pub(crate) fn lookup_callable_return_expr_str(
    symbols: &[CompletionSymbol],
    destructured: &BTreeMap<String, String>,
    name: &str,
) -> Option<String> {
    let extract = |detail: &str| -> Option<String> {
        let (_, rhs) = detail.rsplit_once("->")?;
        let trimmed = rhs.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    };
    for sym in symbols {
        if sym.name == name
            && let Some(ret) = extract(&sym.detail)
        {
            return Some(ret);
        }
    }
    if let Some(target_mod) = destructured.get(name) {
        let qualified = format!("{target_mod}.{name}");
        for sym in symbols {
            if sym.name == qualified
                && let Some(ret) = extract(&sym.detail)
            {
                return Some(ret);
            }
        }
    }
    None
}

fn resolve_local_binding_type(
    tree: &SyntaxTree,
    byte_offset: usize,
    name: &str,
    symbols: &[CompletionSymbol],
    destructured: &BTreeMap<String, String>,
) -> Option<BindingType> {
    if tree.ast.is_some() {
        return visible_binding_types(tree, byte_offset, symbols, destructured).remove(name);
    }
    let non_trivia: Vec<&SyntaxToken> = tree
        .tokens
        .iter()
        .filter(|t| !trivia(t.kind))
        .collect();
    if let Some(narrowed) = scan_token_smart_cast(tree, &non_trivia, byte_offset, name) {
        return Some(BindingType::Named(narrowed));
    }
    let mut found = None;
    for i in 0..non_trivia.len() {
        if non_trivia[i].span.start >= byte_offset {
            break;
        }
        if non_trivia[i].kind == TokenKind::Ident && tree.token_text(non_trivia[i]) == "let"
            && let Some(ty) = scan_token_tuple_binding_type(tree, &non_trivia, i, byte_offset, name)
        {
            found = Some(ty);
        }
        if non_trivia[i].kind == TokenKind::Ident && tree.token_text(non_trivia[i]) == name {
            if i + 2 < non_trivia.len()
                && non_trivia[i + 1].kind == TokenKind::Colon
                && non_trivia[i + 2].kind == TokenKind::Ident
            {
                let ty_name = tree.token_text(non_trivia[i + 2]);
                if ty_name.chars().next().is_some_and(char::is_uppercase) {
                    found = Some(BindingType::Named(ty_name.to_string()));
                }
            } else if i + 3 < non_trivia.len()
                && non_trivia[i + 1].kind == TokenKind::Eq
                && non_trivia[i + 2].kind == TokenKind::Ident
                && non_trivia[i + 3].kind == TokenKind::OpenParen
            {
                let callee = tree.token_text(non_trivia[i + 2]);
                if let Some(ret) =
                    lookup_callable_return_type(tree, symbols, destructured, None, callee)
                {
                    found = Some(BindingType::Named(ret));
                }
            }
        }
    }
    found
}

fn find_matching_token_paren(tokens: &[&SyntaxToken], open_idx: usize) -> Option<usize> {
    if tokens.get(open_idx)?.kind != TokenKind::OpenParen {
        return None;
    }
    let mut depth = 0usize;
    for (idx, tok) in tokens.iter().enumerate().skip(open_idx) {
        match tok.kind {
            TokenKind::OpenParen => depth += 1,
            TokenKind::CloseParen => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_token_tuple_elements(
    tokens: &[&SyntaxToken],
    start: usize,
    end: usize,
) -> Vec<(usize, usize)> {
    let mut elems = Vec::new();
    let mut depth = 0usize;
    let mut seg_start = start;
    for idx in start..end {
        match tokens[idx].kind {
            TokenKind::OpenParen | TokenKind::OpenBracket | TokenKind::OpenBrace | TokenKind::Lt => {
                depth += 1
            }
            TokenKind::CloseParen
            | TokenKind::CloseBracket
            | TokenKind::CloseBrace
            | TokenKind::Gt => depth = depth.saturating_sub(1),
            TokenKind::Comma if depth == 0 => {
                if seg_start < idx {
                    elems.push((seg_start, idx));
                }
                seg_start = idx + 1;
            }
            _ => {}
        }
    }
    if seg_start < end {
        elems.push((seg_start, end));
    }
    elems
}

fn find_tuple_pattern_path(
    tree: &SyntaxTree,
    tokens: &[&SyntaxToken],
    start: usize,
    end: usize,
    target: &str,
    path: &mut Vec<usize>,
) -> bool {
    if start >= end {
        return false;
    }
    if tokens[start].kind == TokenKind::OpenParen
        && find_matching_token_paren(tokens, start) == Some(end - 1)
    {
        for (idx, (es, ee)) in split_token_tuple_elements(tokens, start + 1, end - 1)
            .into_iter()
            .enumerate()
        {
            path.push(idx);
            if find_tuple_pattern_path(tree, tokens, es, ee, target, path) {
                return true;
            }
            path.pop();
        }
        return false;
    }
    let ident_idx = if tokens[start].kind == TokenKind::Ident
        && tree.token_text(tokens[start]) == "var"
    {
        start + 1
    } else {
        start
    };
    ident_idx < end
        && tokens[ident_idx].kind == TokenKind::Ident
        && tree.token_text(tokens[ident_idx]) == target
}

fn scan_token_tuple_binding_type(
    tree: &SyntaxTree,
    tokens: &[&SyntaxToken],
    let_idx: usize,
    byte_offset: usize,
    target: &str,
) -> Option<BindingType> {
    let open = let_idx + 1;
    let close = find_matching_token_paren(tokens, open)?;
    if tokens[close].span.end >= byte_offset {
        return None;
    }
    let mut path = Vec::new();
    if !find_tuple_pattern_path(tree, tokens, open, close + 1, target, &mut path) {
        return None;
    }
    if tokens.get(close + 1).is_some_and(|t| t.kind == TokenKind::Colon)
        && let Some(ty_open) = tokens.get(close + 2).filter(|t| t.kind == TokenKind::OpenParen)
        && let Some(ty_close) = find_matching_token_paren(tokens, close + 2)
    {
        let ty_src = &tree.source[ty_open.span.start..tokens[ty_close].span.end];
        let probe = format!("type __T = {ty_src}");
        let parsed = SyntaxTree::parse(probe.as_str());
        if parsed.errors.is_empty()
            && let Some(ast) = &parsed.ast
            && let Some(Stmt::TypeAlias { ty, .. }) = ast.statements.first()
            && let Some(bt) = binding_type_from_type_expr(ty)
        {
            let steps: Vec<crate::scope::PatternStep> = path
                .into_iter()
                .map(crate::scope::PatternStep::TupleIndex)
                .collect();
            return project_binding_type(bt, &steps, tree);
        }
    }
    None
}

/// Resilient token-level smart-cast recovery for unclosed blocks (`if v is MyStruct { v.` or
/// `when (v) { is MyStruct -> v.` without closing braces).
fn scan_token_smart_cast(
    tree: &SyntaxTree,
    non_trivia: &[&SyntaxToken],
    byte_offset: usize,
    name: &str,
) -> Option<String> {
    let end = non_trivia.partition_point(|t| t.span.start < byte_offset);
    let mut open_braces: Vec<usize> = Vec::new();
    for (idx, tok) in non_trivia[..end].iter().enumerate() {
        match tok.kind {
            TokenKind::OpenBrace => open_braces.push(idx),
            TokenKind::CloseBrace => {
                open_braces.pop();
            }
            _ => {}
        }
    }
    // Check innermost unclosed blocks from inside out.
    for &brace_idx in open_braces.iter().rev() {
        // 1. Inside `when (name) { ... is Type -> <cursor>` or `when name { ... is Type -> <cursor>`
        let mut h = brace_idx;
        let mut paren_d = 0usize;
        let mut when_kw = None;
        while h > 0 {
            h -= 1;
            match non_trivia[h].kind {
                TokenKind::CloseParen => paren_d += 1,
                TokenKind::OpenParen => paren_d = paren_d.saturating_sub(1),
                TokenKind::OpenBrace | TokenKind::CloseBrace | TokenKind::Semi if paren_d == 0 => {
                    break;
                }
                TokenKind::Ident if paren_d == 0 && tree.token_text(non_trivia[h]) == "when" => {
                    when_kw = Some(h);
                    break;
                }
                _ => {}
            }
        }
        if let Some(w_idx) = when_kw {
            let subject_matches = (w_idx + 1..brace_idx).any(|k| {
                non_trivia[k].kind == TokenKind::Ident && tree.token_text(non_trivia[k]) == name
            });
            if subject_matches {
                // Scan the active arm inside `{` up to `end` at depth 0.
                let mut arm_start = brace_idx + 1;
                let mut d = 0usize;
                for k in brace_idx + 1..end {
                    match non_trivia[k].kind {
                        TokenKind::OpenBrace | TokenKind::OpenParen | TokenKind::OpenBracket => {
                            d += 1;
                        }
                        TokenKind::CloseBrace | TokenKind::CloseParen | TokenKind::CloseBracket => {
                            d = d.saturating_sub(1);
                        }
                        TokenKind::Comma if d == 0 => arm_start = k + 1,
                        _ => {}
                    }
                }
                if arm_start + 3 < end
                    && non_trivia[arm_start].kind == TokenKind::Ident
                    && tree.token_text(non_trivia[arm_start]) == "is"
                    && non_trivia[arm_start + 1].kind == TokenKind::Ident
                {
                    let ty_name = tree.token_text(non_trivia[arm_start + 1]);
                    return Some(ty_name.to_string());
                }
            }
        }

        // 2. Inside `if ... name is Type ... { <cursor>` or `while name is Type { <cursor>`
        let mut s = brace_idx;
        while s > 0 {
            s -= 1;
            if matches!(
                non_trivia[s].kind,
                TokenKind::OpenBrace | TokenKind::CloseBrace | TokenKind::Semi
            ) {
                s += 1;
                break;
            }
            if non_trivia[s].kind == TokenKind::Ident
                && matches!(tree.token_text(non_trivia[s]), "if" | "while")
            {
                break;
            }
        }
        for k in s..brace_idx.saturating_sub(2) {
            if non_trivia[k].kind == TokenKind::Ident
                && tree.token_text(non_trivia[k]) == name
                && non_trivia[k + 1].kind == TokenKind::Ident
                && tree.token_text(non_trivia[k + 1]) == "is"
                && non_trivia[k + 2].kind == TokenKind::Ident
            {
                return Some(tree.token_text(non_trivia[k + 2]).to_string());
            }
        }
    }
    None
}

/// Returns `true` when the cursor (`tokens[before]`) is in type-operand position after
/// `is` or `!is` (e.g. `if v is |`, `if v !is My|`, `when (v) { is | }`, `if v is (Foo | |)`).
fn is_type_test_target_context(
    tree: &SyntaxTree,
    tokens: &[&SyntaxToken],
    before: usize,
    cursor_start: usize,
) -> bool {
    if before == 0 {
        return false;
    }
    let source = tree.source.as_ref();
    let mut i = before;
    let mut angle = 0usize;
    while i > 0 {
        let right_start = if i == before {
            cursor_start
        } else {
            tokens[i].span.start
        };
        if tokens[i - 1].span.end <= right_start
            && source[tokens[i - 1].span.end..right_start].contains('\n')
        {
            return false;
        }
        i -= 1;
        let tok = tokens[i];
        match tok.kind {
            TokenKind::Ident => {
                let word = tree.token_text(tok);
                let after_dot = i > 0 && tokens[i - 1].kind == TokenKind::Dot;
                if matches!(word, "is" | "as") && !after_dot {
                    return true;
                }
                if i + 1 == before || KEYWORDS.contains(&word) {
                    return false;
                }
            }
            TokenKind::Bang | TokenKind::Question => {
                if i > 0
                    && tokens[i - 1].kind == TokenKind::Ident
                    && tree.token_text(tokens[i - 1]) == "as"
                    && !(i >= 2 && tokens[i - 2].kind == TokenKind::Dot)
                {
                    return true;
                }
                if tok.kind == TokenKind::Bang {
                    return false;
                }
            }
            TokenKind::Or => {
                let prev_adj = i > 0
                    && tokens[i - 1].kind == TokenKind::Or
                    && tokens[i - 1].span.end == tok.span.start;
                let next_adj = i + 1 < tokens.len()
                    && tokens[i + 1].kind == TokenKind::Or
                    && tok.span.end == tokens[i + 1].span.start;
                if prev_adj || next_adj {
                    return false;
                }
            }
            TokenKind::Gt => {
                if i > 0 && tokens[i - 1].kind == TokenKind::Minus {
                    return false;
                }
                angle += 1;
            }
            TokenKind::Lt => {
                angle = angle.saturating_sub(1);
            }
            TokenKind::Comma
            | TokenKind::OpenParen
            | TokenKind::CloseParen
            | TokenKind::OpenBracket
            | TokenKind::CloseBracket => {}
            _ => return false,
        }
    }
    false
}

fn enclosing_type_parameters(
    tree: &SyntaxTree,
    tokens: &[&SyntaxToken],
    byte_offset: usize,
) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(ast) = &tree.ast {
        for stmt in &ast.statements {
            match stmt {
                Stmt::Function {
                    type_parameters,
                    span,
                    ..
                }
                | Stmt::Struct {
                    type_parameters,
                    span,
                    ..
                }
                | Stmt::Enum {
                    type_parameters,
                    span,
                    ..
                }
                | Stmt::TypeAlias {
                    type_parameters,
                    span,
                    ..
                }
                | Stmt::Protocol {
                    type_parameters,
                    span,
                    ..
                } if span.start <= byte_offset && byte_offset <= span.end => {
                    out.extend(type_parameters.iter().cloned());
                }
                _ => {}
            }
        }
        return out;
    }
    // Resilient token fallback for `<T, U>` on enclosing `fn` / `extend`.
    let limit = tokens.partition_point(|t| t.span.start < byte_offset);
    let mut i = 0usize;
    while i + 3 < limit {
        if tokens[i].kind == TokenKind::Ident
            && matches!(
                tree.token_text(tokens[i]),
                "fn" | "struct" | "enum" | "type" | "protocol" | "extend"
            )
        {
            let mut lt_idx = i + 1;
            if lt_idx < limit
                && tokens[lt_idx].kind == TokenKind::Ident
                && tree.token_text(tokens[i]) != "extend"
            {
                lt_idx += 1;
            }
            if lt_idx < limit && tokens[lt_idx].kind == TokenKind::Lt {
                let mut k = lt_idx + 1;
                let mut d = 1usize;
                let mut names = Vec::new();
                while k < tokens.len() && d > 0 {
                    match tokens[k].kind {
                        TokenKind::Lt => d += 1,
                        TokenKind::Gt => d -= 1,
                        TokenKind::Ident
                            if d == 1
                                && matches!(
                                    tokens[k - 1].kind,
                                    TokenKind::Lt | TokenKind::Comma
                                ) =>
                        {
                            names.push(tree.token_text(tokens[k]).to_string());
                        }
                        _ => {}
                    }
                    k += 1;
                }
                out.extend(names);
            }
        }
        i += 1;
    }
    out
}

fn find_struct_field_type(tree: &SyntaxTree, type_name: &str, field_name: &str) -> Option<String> {
    let ast = tree.ast.as_ref()?;
    for stmt in &ast.statements {
        if let Stmt::Struct { name, ty, .. } = stmt
            && name == type_name
            && let TypeExprKind::Record(fields) = &ty.kind
        {
            for field in fields {
                if field.name == field_name {
                    return type_expr_head(&field.ty);
                }
            }
        }
    }
    None
}

const KEYWORDS: &[&str] = &[
    "as", "break", "continue", "else", "enum", "extend", "false", "fn", "global", "if", "is",
    "let", "null", "protocol", "return", "self", "struct", "true", "type", "var", "when", "while",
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
    "Task",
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
                                | LiteralKind::RawStr { terminated: false }
                                | LiteralKind::FormatStr { terminated: false }
                                | LiteralKind::RawFormatStr { terminated: false }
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
    } else if tokens[close_idx + 2].kind == TokenKind::Ident
        && tree.token_text(tokens[close_idx + 2]) == "std"
        && close_idx + 4 < tokens.len()
        && tokens[close_idx + 3].kind == TokenKind::Dot
        && tokens[close_idx + 4].kind == TokenKind::Ident
        && tree.token_text(tokens[close_idx + 4]) == "testing"
    {
        "std.testing".to_string()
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
            // Pattern 1: `let alias = @mod.path` or `let alias = std.testing`
            if i + 3 < tokens.len()
                && tokens[i + 1].kind == TokenKind::Ident
                && tokens[i + 2].kind == TokenKind::Eq
                && ((tokens[i + 3].kind == TokenKind::At)
                    || (tokens[i + 3].kind == TokenKind::Ident
                        && tree.token_text(tokens[i + 3]) == "std"
                        && i + 5 < tokens.len()
                        && tokens[i + 4].kind == TokenKind::Dot
                        && tokens[i + 5].kind == TokenKind::Ident
                        && tree.token_text(tokens[i + 5]) == "testing"))
            {
                let parsed = if tokens[i + 3].kind == TokenKind::At {
                    parse_raw_at_path_tokens(tree, tokens, i + 3)
                        .map(|(raw, end)| (resolve_module_ref(current_module, &raw), end))
                } else {
                    Some(("std.testing".to_string(), tokens[i + 5].span.end))
                };
                if let Some((mod_path, stmt_end)) = parsed {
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
                {
                    let parsed = if tokens[j + 2].kind == TokenKind::At {
                        parse_raw_at_path_tokens(tree, tokens, j + 2)
                            .map(|(raw, end)| (resolve_module_ref(current_module, &raw), end))
                    } else if tokens[j + 2].kind == TokenKind::Ident
                        && tree.token_text(tokens[j + 2]) == "std"
                        && j + 4 < tokens.len()
                        && tokens[j + 3].kind == TokenKind::Dot
                        && tokens[j + 4].kind == TokenKind::Ident
                        && tree.token_text(tokens[j + 4]) == "testing"
                    {
                        Some(("std.testing".to_string(), tokens[j + 4].span.end))
                    } else {
                        None
                    };
                    if let Some((mod_path, stmt_end)) = parsed {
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
        if kind == CompletionKind::Variable
            && tree.token_text(token) == "let"
            && tokens.get(i + 1).is_some_and(|t| t.kind == TokenKind::OpenParen)
            && let Some(&close) = pairs.get(&(i + 1))
        {
            if tokens[close].span.end < cursor
                && binding_initialized(tree, tokens, close + 1, cursor, &pairs)
            {
                let mut idx = i + 2;
                while idx < close {
                    let tok = tokens[idx];
                    if tok.kind == TokenKind::Ident {
                        let text = tree.token_text(tok);
                        if text != "_" && !KEYWORDS.contains(&text) {
                            let is_var = idx > i + 1
                                && tokens[idx - 1].kind == TokenKind::Ident
                                && tree.token_text(tokens[idx - 1]) == "var";
                            let detail = if is_var {
                                format!("var {text}")
                            } else {
                                format!("let {text}")
                            };
                            result.push((
                                scope.depth,
                                tok.span.start,
                                CompletionSymbol {
                                    name: text.into(),
                                    kind: CompletionKind::Variable,
                                    detail,
                                    documentation: None,
                                },
                            ));
                        }
                    }
                    idx += 1;
                }
            }
            continue;
        }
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
            for parameter in context_parameters_before_fn(tree, tokens, i, &pairs) {
                result.push((scopes[body_scope].depth, tokens[body].span.start, parameter));
            }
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

fn strip_param_attrs_and_default(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        let Some(after_at) = s.strip_prefix("@:") else {
            break;
        };
        let ident_len = after_at
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after_at.len());
        if ident_len == 0 {
            break;
        }
        let rest = &after_at[ident_len..];
        if let Some(after_open) = rest.strip_prefix('(') {
            let mut depth = 1usize;
            let mut end_idx = None;
            for (idx, ch) in after_open.char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end_idx = Some(idx);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(close) = end_idx {
                s = &after_open[close + 1..];
                continue;
            }
            break;
        }
        s = rest;
    }
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut angle = 0usize;
    let bytes = s.as_bytes();
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            '{' => brace += 1,
            '}' => brace = brace.saturating_sub(1),
            '<' => angle += 1,
            '>' => {
                if idx > 0 && bytes[idx - 1] == b'-' {
                    continue;
                }
                angle = angle.saturating_sub(1);
            }
            '=' if paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                let prev = idx.checked_sub(1).map(|p| bytes[p]);
                let next = bytes.get(idx + 1).copied();
                if matches!(prev, Some(b'=' | b'!' | b'<' | b'>')) || next == Some(b'=') {
                    continue;
                }
                return s[..idx].trim();
            }
            _ => {}
        }
    }
    s.trim()
}

#[derive(Clone, Debug)]
struct DetailParamInfo {
    name: String,
    display: String,
    has_default: bool,
    is_optional: bool,
}

fn parse_named_params_from_detail(detail: &str) -> Vec<DetailParamInfo> {
    let Some(open) = detail.find('(') else {
        return Vec::new();
    };
    let mut depth = 0usize;
    let mut close = None;
    for (rel, ch) in detail[open..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(open + rel);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(close) = close else {
        return Vec::new();
    };
    let inner = &detail[open + 1..close];
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut angle = 0usize;
    let bytes = inner.as_bytes();
    for (idx, ch) in inner.char_indices() {
        match ch {
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            '{' => brace += 1,
            '}' => brace = brace.saturating_sub(1),
            '<' => angle += 1,
            '>' => {
                if idx > 0 && bytes[idx - 1] == b'-' {
                    continue;
                }
                angle = angle.saturating_sub(1);
            }
            ',' if paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                parts.push(&inner[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if !inner.trim().is_empty() {
        parts.push(&inner[start..]);
    }

    let mut out = Vec::new();
    for raw in parts {
        let mut s = raw.trim();
        // Strip leading `@:attr(...)` prefixes while preserving `= default` for `display`.
        loop {
            s = s.trim_start();
            let Some(after_at) = s.strip_prefix("@:") else {
                break;
            };
            let ident_len = after_at
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(after_at.len());
            if ident_len == 0 {
                break;
            }
            let rest = &after_at[ident_len..];
            if let Some(after_open) = rest.strip_prefix('(') {
                let mut d = 1usize;
                let mut c_idx = None;
                for (i, ch) in after_open.char_indices() {
                    match ch {
                        '(' => d += 1,
                        ')' => {
                            d -= 1;
                            if d == 0 {
                                c_idx = Some(i);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(c) = c_idx {
                    s = &after_open[c + 1..];
                    continue;
                }
                break;
            }
            s = rest;
        }
        let s = s.trim();
        if s.is_empty() || s == "self" || s.starts_with("self:") || s.starts_with("...") {
            continue;
        }
        let Some((lhs, rhs)) = s.split_once(':') else {
            continue;
        };
        let name = lhs.trim();
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            continue;
        }
        let ty_without_default = strip_param_attrs_and_default(rhs);
        let has_default = ty_without_default.len() < rhs.trim().len();
        let is_optional = ty_without_default.ends_with('?');
        out.push(DetailParamInfo {
            name: name.to_string(),
            display: format!("{name}: {}", rhs.trim()),
            has_default,
            is_optional,
        });
    }
    out
}

pub(crate) fn extract_param_display_from_detail(detail: &str, param_name: &str) -> Option<String> {
    parse_named_params_from_detail(detail)
        .into_iter()
        .find(|p| p.name == param_name)
        .map(|p| p.display)
}

#[allow(clippy::too_many_arguments)]
fn collect_call_argument_label_completions(
    tree: &SyntaxTree,
    source: &str,
    tokens: &[&SyntaxToken],
    before: usize,
    prefix: &str,
    replacement: Span,
    bindings: &ModuleBindings,
    implicit_receiver: Option<&str>,
    symbols: &[CompletionSymbol],
) -> Vec<CompletionItem> {
    // Must be immediately at argument start: preceded by `(` or `,`!
    if before == 0 || !matches!(tokens[before - 1].kind, TokenKind::OpenParen | TokenKind::Comma) {
        return Vec::new();
    }
    // Find enclosing call's `(` and collect preceding top-level argument slices.
    let mut paren_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut open_pos = None;
    let mut i = before;
    while i > 0 {
        i -= 1;
        match tokens[i].kind {
            TokenKind::CloseParen => paren_depth += 1,
            TokenKind::OpenParen => {
                if paren_depth == 0 && brace_depth == 0 && bracket_depth == 0 {
                    open_pos = Some(i);
                    break;
                }
                paren_depth = paren_depth.saturating_sub(1);
            }
            TokenKind::CloseBrace => brace_depth += 1,
            TokenKind::OpenBrace => {
                if brace_depth == 0 {
                    return Vec::new();
                }
                brace_depth -= 1;
            }
            TokenKind::CloseBracket => bracket_depth += 1,
            TokenKind::OpenBracket => bracket_depth = bracket_depth.saturating_sub(1),
            _ => {}
        }
    }
    let Some(open_pos) = open_pos else {
        return Vec::new();
    };
    if open_pos == 0 {
        return Vec::new();
    }
    let mut callee_pos = open_pos - 1;
    if tokens[callee_pos].kind == TokenKind::Gt {
        let mut d = 1usize;
        while callee_pos > 0 && d > 0 {
            callee_pos -= 1;
            match tokens[callee_pos].kind {
                TokenKind::Gt => d += 1,
                TokenKind::Lt => d -= 1,
                _ => {}
            }
        }
        if callee_pos == 0 {
            return Vec::new();
        }
        callee_pos -= 1;
    }
    if tokens[callee_pos].kind != TokenKind::Ident {
        return Vec::new();
    }
    // Do not treat control-flow parens (`when (x)`, `if (x)`) or `@:attr(...)` as ordinary calls.
    let callee_name = tree.token_text(tokens[callee_pos]);
    if KEYWORDS.contains(&callee_name)
        || (callee_pos >= 2
            && tokens[callee_pos - 1].kind == TokenKind::Colon
            && tokens[callee_pos - 2].kind == TokenKind::At)
    {
        return Vec::new();
    }

    // Collect preceding arguments before `before` as lightweight synthetic `Argument`s
    // so `hiraku_script::bind_call_shape` itself decides which labels remain valid in
    // strict declaration order!
    let mut preceding_args: Vec<hiraku_script::Argument> = Vec::new();
    let mut seg_start = open_pos + 1;
    let mut pd = 0usize;
    let mut bd = 0usize;
    let mut kd = 0usize;
    for idx in open_pos + 1..before {
        match tokens[idx].kind {
            TokenKind::OpenParen => pd += 1,
            TokenKind::CloseParen => pd = pd.saturating_sub(1),
            TokenKind::OpenBrace => bd += 1,
            TokenKind::CloseBrace => bd = bd.saturating_sub(1),
            TokenKind::OpenBracket => kd += 1,
            TokenKind::CloseBracket => kd = kd.saturating_sub(1),
            TokenKind::Comma if pd == 0 && bd == 0 && kd == 0 => {
                if seg_start < idx {
                    let lbl = (seg_start + 1 < idx
                        && tokens[seg_start].kind == TokenKind::Ident
                        && tokens[seg_start + 1].kind == TokenKind::Colon)
                        .then(|| tree.token_text(tokens[seg_start]).to_string());
                    let sp = Span {
                        start: tokens[seg_start].span.start,
                        end: tokens[idx - 1].span.end,
                    };
                    preceding_args.push(hiraku_script::Argument {
                        label: lbl,
                        value: hiraku_script::Expr {
                            kind: hiraku_script::ExprKind::Unit,
                            span: sp,
                        },
                        span: sp,
                        trailing: false,
                    });
                }
                seg_start = idx + 1;
            }
            _ => {}
        }
    }

    // Resolve formal parameter lists for `callee_name`.
    let is_member = callee_pos >= 1 && tokens[callee_pos - 1].kind == TokenKind::Dot;
    let mut param_lists: Vec<Vec<DetailParamInfo>> = Vec::new();
    let mut context_override_params: Vec<DetailParamInfo> = Vec::new();
    if let Some(ast) = &tree.ast {
        for stmt in &ast.statements {
            match stmt {
                Stmt::Function {
                    name,
                    context_parameters,
                    parameters,
                    ..
                } if !is_member && name == callee_name => {
                    for cp in context_parameters {
                        let disp = if let Some(ty) = &cp.ty {
                            format!(
                                "{}: {}",
                                cp.name,
                                format_header_detail(source, ty.span.start, ty.span.end)
                            )
                        } else {
                            cp.name.clone()
                        };
                        context_override_params.push(DetailParamInfo {
                            name: cp.name.clone(),
                            display: disp,
                            has_default: true,
                            is_optional: cp
                                .ty
                                .as_ref()
                                .is_some_and(|t| matches!(t.kind, TypeExprKind::Nullable(_))),
                        });
                    }
                    let list = parameters
                        .iter()
                        .filter(|p| p.name != "self")
                        .map(|p| {
                            let disp = if let Some(ty) = &p.ty {
                                let end = p.default.as_ref().map_or(ty.span.end, |d| d.span.end);
                                format!("{}: {}", p.name, format_header_detail(source, ty.span.start, end))
                            } else {
                                p.name.clone()
                            };
                            DetailParamInfo {
                                name: p.name.clone(),
                                display: disp,
                                has_default: p.default.is_some(),
                                is_optional: p
                                    .ty
                                    .as_ref()
                                    .is_some_and(|t| matches!(t.kind, TypeExprKind::Nullable(_))),
                            }
                        })
                        .collect();
                    param_lists.push(list);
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
                            for cp in context_parameters {
                                let disp = if let Some(ty) = &cp.ty {
                                    format!(
                                        "{}: {}",
                                        cp.name,
                                        format_header_detail(source, ty.span.start, ty.span.end)
                                    )
                                } else {
                                    cp.name.clone()
                                };
                                context_override_params.push(DetailParamInfo {
                                    name: cp.name.clone(),
                                    display: disp,
                                    has_default: true,
                                    is_optional: cp.ty.as_ref().is_some_and(|t| {
                                        matches!(t.kind, TypeExprKind::Nullable(_))
                                    }),
                                });
                            }
                            let list = parameters
                                .iter()
                                .filter(|p| p.name != "self")
                                .map(|p| {
                                    let disp = if let Some(ty) = &p.ty {
                                        let end =
                                            p.default.as_ref().map_or(ty.span.end, |d| d.span.end);
                                        format!(
                                            "{}: {}",
                                            p.name,
                                            format_header_detail(source, ty.span.start, end)
                                        )
                                    } else {
                                        p.name.clone()
                                    };
                                    DetailParamInfo {
                                        name: p.name.clone(),
                                        display: disp,
                                        has_default: p.default.is_some(),
                                        is_optional: p.ty.as_ref().is_some_and(|t| {
                                            matches!(t.kind, TypeExprKind::Nullable(_))
                                        }),
                                    }
                                })
                                .collect();
                            param_lists.push(list);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let destructured_map: BTreeMap<String, String> = bindings.destructured.iter().cloned().collect();
    if is_member {
        if let Some(steps) = extract_access_chain(tree, tokens, callee_pos - 1)
            && let Some(ResolvedReceiver::Type(owner) | ResolvedReceiver::Namespace(owner)) =
                resolve_chain_receiver(
                    tree,
                    &steps,
                    tokens[callee_pos - 1].span.start,
                    &bindings.aliases,
                    &destructured_map,
                    implicit_receiver,
                    symbols,
                )
        {
            let q = format!("{owner}.{callee_name}");
            for sym in symbols {
                if sym.name == q {
                    let parsed = parse_named_params_from_detail(&sym.detail);
                    if !parsed.is_empty() {
                        param_lists.push(parsed);
                    }
                }
            }
        }
        let suffix = format!(".{callee_name}");
        if param_lists.is_empty() {
            for sym in symbols {
                if sym.name.ends_with(&suffix) {
                    let parsed = parse_named_params_from_detail(&sym.detail);
                    if !parsed.is_empty() {
                        param_lists.push(parsed);
                    }
                }
            }
        }
    } else {
        if let Some(target_mod) = destructured_map.get(callee_name) {
            let q = format!("{target_mod}.{callee_name}");
            for sym in symbols {
                if sym.name == q {
                    let parsed = parse_named_params_from_detail(&sym.detail);
                    if !parsed.is_empty() {
                        param_lists.push(parsed);
                    }
                }
            }
        }
        if let Some(recv_ty) = implicit_receiver {
            let q = format!("{recv_ty}.{callee_name}");
            for sym in symbols {
                if sym.name == q {
                    let parsed = parse_named_params_from_detail(&sym.detail);
                    if !parsed.is_empty() {
                        param_lists.push(parsed);
                    }
                }
            }
        }
        for sym in symbols {
            if sym.name == callee_name {
                let parsed = parse_named_params_from_detail(&sym.detail);
                if !parsed.is_empty() {
                    param_lists.push(parsed);
                }
            }
        }
    }

    let next_is_colon = tokens
        .get(before + usize::from(!prefix.is_empty()))
        .is_some_and(|t| t.kind == TokenKind::Colon);

    let mut out = Vec::new();
    let mut seen_labels = BTreeSet::new();
    for plist in &param_lists {
        // Build a probe `CallShapeSignature` where all subsequent parameters are omittable
        // so `bind_call_shape` validates exact positional-prefix + declaration-ordered-label
        // rules on `(preceding_args + probe_arg)`!
        let probe_shape = hiraku_script::CallShapeSignature {
            params: plist
                .iter()
                .map(|p| hiraku_script::CallParamSpec {
                    label: Some(p.name.clone()),
                    omission: hiraku_script::ParameterOmission::DefaultConst(
                        hiraku_script::ConstValue::Unit,
                    ),
                    accepts_trailing_callable: false,
                })
                .collect(),
            is_variadic: false,
            variadic_accepts_callable: false,
            allow_labels: true,
        };
        for p in plist {
            if !p.name.starts_with(prefix) || seen_labels.contains(&p.name) {
                continue;
            }
            let mut trial = preceding_args.clone();
            trial.push(hiraku_script::Argument {
                label: Some(p.name.clone()),
                value: hiraku_script::Expr {
                    kind: hiraku_script::ExprKind::Unit,
                    span: replacement,
                },
                span: replacement,
                trailing: false,
            });
            if hiraku_script::bind_call_shape(&probe_shape, &trial, None).is_ok() {
                seen_labels.insert(p.name.clone());
                let insert_text = if next_is_colon {
                    p.name.clone()
                } else {
                    format!("{}: ", p.name)
                };
                let _ = (p.has_default, p.is_optional);
                out.push(CompletionItem {
                    label: format!("{}:", p.name),
                    insert_text,
                    detail: format!("(parameter) {}", p.display),
                    kind: CompletionKind::Field,
                    replacement,
                    additional_edits: Vec::new(),
                });
            }
        }
    }
    for cp in &context_override_params {
        if !cp.name.starts_with(prefix)
            || seen_labels.contains(&cp.name)
            || preceding_args
                .iter()
                .any(|arg| arg.label.as_deref() == Some(cp.name.as_str()))
        {
            continue;
        }
        seen_labels.insert(cp.name.clone());
        let insert_text = if next_is_colon {
            cp.name.clone()
        } else {
            format!("{}: ", cp.name)
        };
        out.push(CompletionItem {
            label: format!("{}:", cp.name),
            insert_text,
            detail: format!("(context parameter) {}", cp.display),
            kind: CompletionKind::Field,
            replacement,
            additional_edits: Vec::new(),
        });
    }

    out
}

fn context_parameters_before_fn(
    tree: &SyntaxTree,
    tokens: &[&SyntaxToken],
    fn_index: usize,
    pairs: &BTreeMap<usize, usize>,
) -> Vec<CompletionSymbol> {
    let mut out = Vec::new();
    let mut pos = fn_index;
    if pos > 0
        && tokens[pos - 1].kind == TokenKind::Ident
        && tree.token_text(tokens[pos - 1]) == "global"
    {
        pos -= 1;
    }
    while pos > 0 {
        let prev = pos - 1;
        if tokens[prev].kind == TokenKind::CloseParen {
            let Some((&open, _)) = pairs.iter().find(|(_, close)| **close == prev) else {
                break;
            };
            if open >= 3
                && tokens[open - 3].kind == TokenKind::At
                && tokens[open - 2].kind == TokenKind::Colon
                && tokens[open - 1].kind == TokenKind::Ident
            {
                if tree.token_text(tokens[open - 1]) == "context" {
                    let mut parsed = parameters(tree, tokens, open + 1, prev, pairs);
                    parsed.extend(out);
                    out = parsed;
                }
                pos = open - 3;
                continue;
            }
            break;
        }
        if pos >= 3
            && tokens[pos - 3].kind == TokenKind::At
            && tokens[pos - 2].kind == TokenKind::Colon
            && tokens[pos - 1].kind == TokenKind::Ident
        {
            pos -= 3;
            continue;
        }
        break;
    }
    out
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
            let mut param_start = segment;
            while param_start + 2 < i
                && tokens[param_start].kind == TokenKind::At
                && tokens[param_start + 1].kind == TokenKind::Colon
                && tokens[param_start + 2].kind == TokenKind::Ident
            {
                param_start += 3;
                if param_start < i
                    && tokens[param_start].kind == TokenKind::OpenParen
                    && let Some(&close) = pairs.get(&param_start)
                {
                    param_start = close + 1;
                }
            }
            if param_start < i && tokens[param_start].kind == TokenKind::Ident {
                let name = tree.token_text(tokens[param_start]);
                let has_type = param_start + 1 < i && tokens[param_start + 1].kind == TokenKind::Colon;
                if !KEYWORDS.contains(&name) && (has_type || param_start + 1 == i) {
                    result.push(CompletionSymbol {
                        name: name.into(),
                        kind: CompletionKind::Variable,
                        detail: format!(
                            "parameter {}",
                            tree.source[tokens[param_start].span.start..tokens[i - 1].span.end].trim()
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

    #[test]
    fn indexes_protocol_extend_methods_and_completes_self_associated_types() {
        let lib_src = concat!(
            "global struct Tag { label: String }\n",
            "protocol Combinable<Rhs> {\n",
            "    type Output\n",
            "    fn combine(self, rhs: Rhs) -> Self.Output\n",
            "}\n",
            "extend Tag: Combinable<Tag> {\n",
            "    type Output = Tag\n",
            "    global fn combine(self, rhs: Tag) -> Self.Output {\n",
            "        Tag.{ label: self.label + rhs.label }\n",
            "    }\n",
            "}\n",
        );
        let lib_tree = SyntaxTree::parse(lib_src);
        let exported_syms = exported_symbols_from_tree(Some("tags"), &lib_tree);
        assert!(
            exported_syms
                .iter()
                .any(|s| s.name == "tags.Tag.combine" && s.kind == CompletionKind::Function),
            "expected protocol extend `global fn combine` in exported symbols, got: {exported_syms:?}"
        );
        assert!(
            !exported_syms.iter().any(|s| s.name.ends_with(".Output")),
            "associated type alias must not be indexed as a method symbol: {exported_syms:?}"
        );

        let local_syms = stdlib_symbols_from_tree(None, &lib_tree);
        assert!(
            local_syms
                .iter()
                .any(|s| s.name == "Tag.combine" && s.kind == CompletionKind::Function),
            "expected local protocol extend method in local symbols: {local_syms:?}"
        );

        // 1. `Self.` completion inside `protocol` declaration
        let proto_draft = "protocol Stream {\n    type Item\n    fn next(self) -> Self.| \n}";
        let cur = proto_draft.find('|').unwrap();
        let items = complete(&proto_draft.replacen('|', "", 1), cur, &[]);
        assert!(
            items
                .iter()
                .any(|i| i.label == "Item" && i.kind == CompletionKind::Type),
            "expected `Item` on `Self.` inside protocol, got: {items:?}"
        );

        // 2. `Self.` completion inside `extend Target: Proto` (with `type Output = ...` & unfinished fn)
        let ext_draft = concat!(
            "struct Boxed { v: Int }\n",
            "protocol Read {\n    type Output\n    fn read(self) -> Self.Output\n}\n",
            "extend Boxed: Read {\n    type Output = Int\n    fn read(self) -> Self.|\n}\n",
        );
        let cur2 = ext_draft.find('|').unwrap();
        let items2 = complete(&ext_draft.replacen('|', "", 1), cur2, &[]);
        let out_item = items2
            .iter()
            .find(|i| i.label == "Output")
            .expect("expected `Output` on `Self.` inside extend");
        assert_eq!(out_item.kind, CompletionKind::Type);
        assert!(out_item.detail.contains("type Output = Int"), "{out_item:?}");

        // 3. `Self.` completion inside `extend Target: Callable<...>` even before `type Output` is written
        let core_ext = "struct Runner {}\nextend Runner: Callable<(() -> Unit,)> {\n    fn call(self, args: (() -> Unit,)) -> Self.|\n}\n";
        let cur3 = core_ext.find('|').unwrap();
        let items3 = complete(&core_ext.replacen('|', "", 1), cur3, &[]);
        assert!(
            items3
                .iter()
                .any(|i| i.label == "Output" && i.kind == CompletionKind::Type),
            "expected `Output` from core `Callable` protocol on `Self.`, got: {items3:?}"
        );
    }

    #[test]
    fn offers_only_type_completions_after_is_and_not_is_and_when_is() {
        let mut symbols = exported_symbols_for_module(
            Some("models"),
            "global struct RemoteItem { id: Int }\nglobal fn remoteFn() {}\n",
        );
        symbols.push(CompletionSymbol {
            name: "models.__module__".into(),
            detail: "module models.hks".into(),
            kind: CompletionKind::Module,
            documentation: None,
        });

        for snippet in [
            "struct Sword { attack: Int }\nfn localFn() {}\nfn check<TParam>(v: Any) {\n    let localVar = 1\n    if v is <cursor>\n}",
            "struct Sword { attack: Int }\nfn localFn() {}\nfn check<TParam>(v: Any) {\n    let localVar = 1\n    if v !is <cursor>\n}",
            "struct Sword { attack: Int }\nfn localFn() {}\nfn check<TParam>(v: Any) {\n    let localVar = 1\n    when (v) { is <cursor> }\n}",
            "struct Sword { attack: Int }\nfn localFn() {}\nfn check<TParam>(v: Any) {\n    let localVar = 1\n    if v is (Int | <cursor>)\n}",
        ] {
            let cursor = snippet.find("<cursor>").unwrap();
            let clean = snippet.replacen("<cursor>", "", 1);
            let items = complete(&clean, cursor, &symbols);
            let labels = names(&items);
            assert!(labels.contains(&"Sword"), "missing local struct Sword in {snippet}: {labels:?}");
            assert!(labels.contains(&"Int"), "missing builtin Int in {snippet}: {labels:?}");
            assert!(labels.contains(&"TParam"), "missing generic TParam in {snippet}: {labels:?}");
            assert!(!labels.contains(&"localVar"), "must not offer localVar after `is`: {labels:?}");
            assert!(!labels.contains(&"localFn"), "must not offer localFn after `is`: {labels:?}");
            assert!(!labels.contains(&"while"), "must not offer statement keywords after `is`: {labels:?}");
        }

        // Typing a prefix after `is ` offers cross-module type Auto-Import, but never functions.
        let auto_src = "fn check(v: Any) {\n    if v is Rem|\n}";
        let auto_cur = auto_src.find('|').unwrap();
        let auto_clean = auto_src.replacen('|', "", 1);
        let auto_items = complete(&auto_clean, auto_cur, &symbols);
        assert!(
            auto_items
                .iter()
                .any(|i| i.label == "RemoteItem" && !i.additional_edits.is_empty()),
            "expected RemoteItem auto-import after `is Rem`, got: {auto_items:?}"
        );
        assert!(!auto_items.iter().any(|i| i.label == "remoteFn"));
    }

    #[test]
    fn completes_smart_cast_members_across_if_and_or_early_return_when_and_var_invalidation() {
        let preamble = concat!(
            "struct Sword { attack: Int }\n",
            "struct Shield { defense: Int }\n",
            "extend Sword {\n",
            "    fn slash(self) -> Int { self.attack }\n",
            "}\n",
            "extend Shield {\n",
            "    fn block(self) -> Int { self.defense }\n",
            "}\n",
        );

        let check_case = |body: &str, expected: &[&str], forbidden: &[&str]| {
            let full = format!("{preamble}{body}");
            let cursor = full.find("<cursor>").expect("cursor marker");
            let clean = full.replacen("<cursor>", "", 1);
            let items = complete(&clean, cursor, &[]);
            let labels = names(&items);
            for exp in expected {
                assert!(
                    labels.contains(exp),
                    "expected `{exp}` in `{body}`, got: {labels:?}"
                );
            }
            for bad in forbidden {
                assert!(
                    !labels.contains(bad),
                    "unexpected `{bad}` in `{body}`, got: {labels:?}"
                );
            }
        };

        // 1. `if v is Sword { v.<cursor> }`
        check_case(
            "fn demo(v: Any) {\n    if v is Sword {\n        v.<cursor>\n    }\n}\n",
            &["attack", "slash"],
            &["defense", "block"],
        );

        // 2. Short-circuit `&&`: `if v is Sword && v.<cursor>`
        check_case(
            "fn demo(v: Any) {\n    if v is Sword && v.<cursor> {\n    }\n}\n",
            &["attack", "slash"],
            &["defense", "block"],
        );

        // 3. Short-circuit `||` with `!is`: `if v !is Sword || v.<cursor>`
        check_case(
            "fn demo(v: Any) {\n    if v !is Sword || v.<cursor> {\n    }\n}\n",
            &["attack", "slash"],
            &["defense", "block"],
        );

        // 4. `else` union subtraction: `v: Sword | Shield`, `if v is Sword { ... } else { v.<cursor> }`
        check_case(
            "fn demo(v: Sword | Shield) {\n    if v is Sword {\n        0\n    } else {\n        v.<cursor>\n    }\n}\n",
            &["defense", "block"],
            &["attack", "slash"],
        );

        // 5. Early-return union subtraction: `if v is Sword { return }; v.<cursor>`
        check_case(
            "fn demo(v: Sword | Shield) {\n    if v is Sword {\n        return\n    }\n    v.<cursor>\n}\n",
            &["defense", "block"],
            &["attack", "slash"],
        );

        // 6. Early-return `!is` narrowing on `Any`: `if v !is Sword { return }; v.<cursor>`
        check_case(
            "fn demo(v: Any) {\n    if v !is Sword {\n        return\n    }\n    v.<cursor>\n}\n",
            &["attack", "slash"],
            &["defense", "block"],
        );

        // 7. `when` single-expression `is Type -> v.<cursor>` and `else -> v.<cursor>` union subtraction
        check_case(
            "fn demo(v: Sword | Shield) -> Int {\n    when (v) {\n        is Sword -> v.<cursor>,\n        else -> 0,\n    }\n}\n",
            &["attack", "slash"],
            &["defense", "block"],
        );
        check_case(
            "fn demo(v: Sword | Shield) -> Int {\n    when (v) {\n        is Sword -> 0,\n        else -> v.<cursor>,\n    }\n}\n",
            &["defense", "block"],
            &["attack", "slash"],
        );

        // 8. Unclosed mid-typing blocks without trailing `}`
        check_case(
            "fn demo(v: Any) {\n    if v is Sword {\n        v.<cursor>",
            &["attack", "slash"],
            &["defense", "block"],
        );
        check_case(
            "fn demo(v: Any) {\n    when (v) {\n        is Sword -> v.<cursor>",
            &["attack", "slash"],
            &["defense", "block"],
        );

        // 9. Local `var` reassignment invalidates narrowing
        check_case(
            "fn demo(init: Sword | Shield) {\n    var cur: Sword | Shield = init\n    if cur is Sword {\n        cur = init\n        cur.<cursor>\n    }\n}\n",
            &[],
            &["attack", "slash"],
        );
    }

    #[test]
    fn completes_at_colon_attributes_and_declaration_ordered_call_labels() {
        // 1. `@:` attribute completions
        let attr_items = at_marker("@:ra|\nfn demo() {}");
        let attr_names = names(&attr_items);
        assert!(attr_names.contains(&"range"), "{attr_names:?}");
        assert!(!attr_names.contains(&"root"), "{attr_names:?}");

        let all_attrs = at_marker("@:|\nstruct S { x: Int }");
        let all_attr_names = names(&all_attrs);
        for expected in ["mustUse", "range", "asset", "fluent", "label", "group"] {
            assert!(
                all_attr_names.contains(&expected),
                "missing @:{expected} in {all_attr_names:?}"
            );
        }

        // 2. Declaration-ordered call argument label completions via `bind_call_shape`
        let after_first_pos = at_marker(
            "fn calc(alpha: Int, beta: Int = 2, gamma: Int = 3) -> Int { alpha + beta + gamma }\ncalc(1, |)",
        );
        let labels1 = names(&after_first_pos);
        assert!(!labels1.contains(&"alpha:"), "alpha already bound positionally: {labels1:?}");
        assert!(labels1.contains(&"beta:"), "expected beta: in {labels1:?}");
        assert!(labels1.contains(&"gamma:"), "expected gamma: in {labels1:?}");

        // After `gamma: 9`, earlier `beta:` is out of declaration order and must NOT be offered!
        let after_gamma = at_marker(
            "fn calc(alpha: Int, beta: Int = 2, gamma: Int = 3) -> Int { alpha + beta + gamma }\ncalc(1, gamma: 9, |)",
        );
        let labels2 = names(&after_gamma);
        assert!(!labels2.contains(&"alpha:"), "{labels2:?}");
        assert!(!labels2.contains(&"beta:"), "out-of-order beta: must not be offered: {labels2:?}");
        assert!(!labels2.contains(&"gamma:"), "duplicate gamma: must not be offered: {labels2:?}");

        // 3. Attributed parameters still complete inside function body
        let body_items = at_marker(
            "fn tune(@:range(0.0, 1.0) gainValue: Float = 0.5) -> Float {\n    gainV|\n}",
        );
        assert!(names(&body_items).contains(&"gainValue"), "{body_items:?}");
    }

    #[test]
    fn completes_nested_when_pattern_and_if_let_while_let_bindings_and_members() {
        let at_marker = |snippet: &str| {
            let cursor = snippet.find('|').expect("marker");
            let clean = snippet.replacen('|', "", 1);
            complete(&clean, cursor, &[])
        };

        // 1. Nested `.some(.some(targetVal))` variable completion & member completion.
        let nested_var = at_marker(concat!(
            "struct Sword { attack: Int }\n",
            "fn f(opt: Optional<Sword?>) {\n",
            "    when opt {\n",
            "        .some(.some(targetVal)) -> { tar| }\n",
            "        else -> {}\n",
            "    }\n",
            "}\n",
        ));
        let tv = nested_var
            .iter()
            .find(|i| i.label == "targetVal")
            .expect("expected targetVal in nested when arm");
        assert_eq!(tv.kind, CompletionKind::Variable);
        assert!(tv.detail.contains("Sword"), "{tv:?}");

        let nested_member = at_marker(concat!(
            "struct Sword { attack: Int }\n",
            "fn f(opt: Optional<Sword?>) {\n",
            "    when opt {\n",
            "        .some(.some(targetVal)) -> {\n",
            "            let _ = targetVal.a|\n",
            "        }\n",
            "        else -> {}\n",
            "    }\n",
            "}\n",
        ));
        assert!(
            names(&nested_member).contains(&"attack"),
            "expected Sword.attack on nested pattern binding: {nested_member:?}"
        );

        // 2. Tuple `(.some(a), .none)` member completion.
        let tuple_member = at_marker(concat!(
            "struct Sword { attack: Int }\n",
            "fn f(pair: (Sword?, Int?)) {\n",
            "    when pair {\n",
            "        (.some(tupSword), .none) -> {\n",
            "            let _ = tupSword.a|\n",
            "        }\n",
            "        else -> {}\n",
            "    }\n",
            "}\n",
        ));
        assert!(
            names(&tuple_member).contains(&"attack"),
            "expected Sword.attack on tuple pattern binding: {tuple_member:?}"
        );

        // 3. `when` guard completion on bound pattern variable.
        let guard_member = at_marker(concat!(
            "struct Sword { attack: Int }\n",
            "fn f(opt: Sword?) {\n",
            "    when opt {\n",
            "        .some(w) if w.a| -> {}\n",
            "        else -> {}\n",
            "    }\n",
            "}\n",
        ));
        assert!(
            names(&guard_member).contains(&"attack"),
            "expected Sword.attack inside when guard: {guard_member:?}"
        );

        // 4. `if let` binding visible in subsequent clause & then_block, NOT in else_block.
        let if_let_body = at_marker(concat!(
            "struct Sword { attack: Int }\n",
            "fn f(opt: Sword?) {\n",
            "    if let .some(ifSword) = opt {\n",
            "        let _ = ifSword.a|\n",
            "    }\n",
            "}\n",
        ));
        assert!(
            names(&if_let_body).contains(&"attack"),
            "expected Sword.attack inside if let then_block: {if_let_body:?}"
        );

        let if_let_else = at_marker(concat!(
            "struct Sword { attack: Int }\n",
            "fn f(opt: Sword?) {\n",
            "    if let .some(ifSword) = opt {\n",
            "        let _ = ifSword\n",
            "    } else {\n",
            "        ifS|\n",
            "    }\n",
            "}\n",
        ));
        assert!(
            !names(&if_let_else).contains(&"ifSword"),
            "if let binding must NOT leak into else block: {if_let_else:?}"
        );

        // 5. `while let` binding & member completion.
        let while_let_body = at_marker(concat!(
            "struct Sword { attack: Int }\n",
            "fn nextSword() -> Sword? { null }\n",
            "fn f() {\n",
            "    while let .some(loopSword) = nextSword() {\n",
            "        let _ = loopSword.a|\n",
            "    }\n",
            "}\n",
        ));
        assert!(
            names(&while_let_body).contains(&"attack"),
            "expected Sword.attack inside while let body: {while_let_body:?}"
        );
    }
}
