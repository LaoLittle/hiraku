use crate::model::authoring::{SignatureSpec, engine_catalog};
use hiraku_engine::authoring::{ScriptDomain, script_api};
use hiraku_lsp::{BuiltinLibraryFile, CompletionKind, CompletionSymbol, builtin_uri_for_name};
use hiraku_script::{
    FunctionSignature, NativeAuthoringMeta, ScriptType, SymbolManifest, call_binding::ConstValue,
};
use std::collections::{BTreeMap, BTreeSet};

fn is_safe_hks_param_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    !matches!(
        s,
        "_" | "fn"
            | "let"
            | "var"
            | "global"
            | "if"
            | "else"
            | "when"
            | "is"
            | "in"
            | "for"
            | "while"
            | "loop"
            | "break"
            | "continue"
            | "return"
            | "struct"
            | "enum"
            | "type"
            | "protocol"
            | "extend"
            | "true"
            | "false"
            | "null"
            | "self"
            | "Self"
    )
}

fn format_const_default(val: &ConstValue) -> String {
    match val {
        ConstValue::Unit => "()".into(),
        ConstValue::Null => "null".into(),
        ConstValue::Bool(b) => b.to_string(),
        ConstValue::Int(i) => i.to_string(),
        ConstValue::UInt(u) => u.to_string(),
        ConstValue::Float(f) => {
            let v = f.get();
            if v.fract() == 0.0 {
                format!("{v:.1}")
            } else {
                v.to_string()
            }
        }
        ConstValue::Duration(d) => format!("{}ms", d.as_nanos() / 1_000_000),
        ConstValue::String(s) => format!("{s:?}"),
        ConstValue::EnumUnit(v) => {
            if v.starts_with('.') {
                v.clone()
            } else {
                format!(".{v}")
            }
        }
        ConstValue::Tuple(items) => {
            let inner: Vec<String> = items.iter().map(format_const_default).collect();
            format!("({})", inner.join(", "))
        }
    }
}

// ---------------------------------------------------------------------------
// LSP Catalog & Project Sync
// ---------------------------------------------------------------------------

pub(super) fn format_script_type(ty: &ScriptType, syms: &SymbolManifest) -> String {
    match ty {
        ScriptType::Never => "Never".into(),
        ScriptType::Any => "Any".into(),
        ScriptType::Unit => "()".into(),
        ScriptType::Ellipsis => "...".into(),
        ScriptType::Bool => "Bool".into(),
        ScriptType::Int => "Int".into(),
        ScriptType::UInt => "UInt".into(),
        ScriptType::Float => "Float".into(),
        ScriptType::Duration => "Duration".into(),
        ScriptType::String => "String".into(),
        ScriptType::TextTemplate => "TextTemplate".into(),
        ScriptType::Symbol => "Symbol".into(),
        ScriptType::Selector => "Selector".into(),
        ScriptType::Module => "Module".into(),
        ScriptType::Function => "Fn".into(),
        ScriptType::Task => "Task".into(),
        ScriptType::Tuple => "Tuple".into(),
        ScriptType::TypeParameter(id) | ScriptType::Named(id) => {
            syms.resolve(*id).unwrap_or("Handle").to_string()
        }
        ScriptType::Optional(inner) => match inner.as_ref() {
            ScriptType::Callable { .. } | ScriptType::Union(_) => {
                format!("({})?", format_script_type(inner, syms))
            }
            _ => format!("{}?", format_script_type(inner, syms)),
        },
        ScriptType::List(inner) => format!("[{}]", format_script_type(inner, syms)),
        ScriptType::TupleOf(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|t| format_script_type(t, syms))
                .collect();
            format!("({})", parts.join(", "))
        }
        ScriptType::Union(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|t| format_script_type(t, syms))
                .collect();
            parts.join(" | ")
        }
        ScriptType::Callable {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            let ctx_prefix = if contexts.is_empty() {
                String::new()
            } else {
                let ctxs: Vec<String> = contexts
                    .iter()
                    .map(|t| format_script_type(t, syms))
                    .collect();
                format!("@:context({}) ", ctxs.join(", "))
            };
            let params: Vec<String> = parameters
                .iter()
                .map(|t| format_script_type(t, syms))
                .collect();
            let ret = format_script_type(result, syms);
            if let Some(receiver) = receiver {
                format!(
                    "{ctx_prefix}{}.({}) -> {ret}",
                    format_script_type(receiver, syms),
                    params.join(", ")
                )
            } else {
                format!("{ctx_prefix}({}) -> {ret}", params.join(", "))
            }
        }
        ScriptType::Enum { name, arguments, .. } | ScriptType::Struct { name, arguments, .. } => {
            let base = syms.resolve(*name).unwrap_or("Type");
            if arguments.is_empty() {
                base.to_string()
            } else {
                let args: Vec<String> = arguments
                    .iter()
                    .map(|t| format_script_type(t, syms))
                    .collect();
                format!("{base}<{}>", args.join(", "))
            }
        }
        ScriptType::Record(_) | ScriptType::PartialRecord(_) => "Record".into(),
        ScriptType::Map(k, v) => format!(
            "Map<{}, {}>",
            format_script_type(k, syms),
            format_script_type(v, syms)
        ),
    }
}

pub(super) fn format_native_signature(
    name: &str,
    sig: &FunctionSignature,
    syms: &SymbolManifest,
    meta: Option<&NativeAuthoringMeta>,
) -> String {
    let mut params: Vec<String> = sig
        .parameters
        .iter()
        .enumerate()
        .map(|(idx, p)| {
            let mut ty_str = format_script_type(p, syms);
            if let Some(pm) = meta.and_then(|m| m.parameters.get(idx)) {
                if pm.is_option && !ty_str.ends_with('?') {
                    ty_str.push('?');
                }
                let raw_name = if !pm.names.external_label.trim().is_empty() {
                    pm.names.external_label.trim()
                } else {
                    pm.names.rust_ident.trim()
                };
                if is_safe_hks_param_ident(raw_name) {
                    if let Some(def) = &pm.default_value {
                        return format!("{raw_name}: {ty_str} = {}", format_const_default(def));
                    }
                    if pm.is_option {
                        return format!("{raw_name}: {ty_str} = null");
                    }
                    return format!("{raw_name}: {ty_str}");
                }
            }
            ty_str
        })
        .collect();
    if let Some(var) = &sig.variadic {
        params.push(format!("...{}", format_script_type(var, syms)));
    }
    let ret = format_script_type(&sig.result, syms);
    if ret == "()" {
        format!("fn {name}({})", params.join(", "))
    } else {
        format!("fn {name}({}) -> {ret}", params.join(", "))
    }
}

fn sanitize_catalog_type(raw: &str, mark_optional: bool) -> String {
    let trimmed = raw.trim();
    let normalized = if trimmed.starts_with('{') && trimmed.ends_with('}') {
        "Record".to_string()
    } else {
        trimmed.to_string()
    };
    if mark_optional && !normalized.ends_with('?') {
        format!("{normalized}?")
    } else {
        normalized
    }
}

fn format_catalog_signature(name: &str, sig: &SignatureSpec, trailing_block: bool) -> String {
    let type_params = if sig.type_parameters.is_empty() {
        String::new()
    } else {
        format!("<{}>", sig.type_parameters.join(", "))
    };
    let mut params: Vec<String> = sig
        .params
        .iter()
        .map(|p| {
            let ty_str = sanitize_catalog_type(p.ty.as_str(), p.optional && !p.nullable);
            let pname = p.name.trim();
            if is_safe_hks_param_ident(pname) {
                if p.optional {
                    format!("{pname}: {ty_str} = null")
                } else {
                    format!("{pname}: {ty_str}")
                }
            } else {
                ty_str
            }
        })
        .collect();
    if trailing_block {
        params.push("content: () -> ()".to_string());
    }
    if let Some(var) = &sig.variadic {
        params.push(format!("...{}", sanitize_catalog_type(var.as_str(), false)));
    }
    let ret = sanitize_catalog_type(sig.return_type.as_str(), false);
    if ret == "()" || ret == "Unit" {
        format!("fn {name}{type_params}({})", params.join(", "))
    } else {
        format!("fn {name}{type_params}({}) -> {ret}", params.join(", "))
    }
}

pub(super) fn build_host_builtin_sources() -> Vec<BuiltinLibraryFile> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut explicit = Vec::new();
    for is_ui in [false, true] {
        let api = script_api(is_ui);
        for src in api.sources {
            let uri = if src.path.ends_with("/ui/widgets.hks") {
                builtin_uri_for_name("ui.hks")
            } else {
                builtin_uri_for_name(&src.path)
            };
            if seen.insert(uri.clone()) {
                explicit.push(BuiltinLibraryFile::new(uri, src.namespace, src.source));
            }
        }
    }
    // Synthesize virtual builtin modules now and ensure `builtin://story.hks` precedes
    // `builtin://roles.hks` so unqualified global `choice { ... }` resolves to `story.hks`
    // while qualified `roles.choice` resolves to `roles.hks`.
    let host_syms = build_host_completion_symbols();
    let mut all = hiraku_lsp::synthesize_builtin_files(&host_syms, &explicit);
    if let (Some(roles_pos), Some(story_pos)) = (
        all.iter().position(|f| f.uri == "builtin://roles.hks"),
        all.iter().position(|f| f.uri == "builtin://story.hks"),
    ) && roles_pos < story_pos
    {
        let story_file = all.remove(story_pos);
        all.insert(roles_pos, story_file);
    }
    all
}

pub(super) fn build_host_completion_symbols() -> Vec<CompletionSymbol> {
    let mut map: BTreeMap<String, CompletionSymbol> = BTreeMap::new();

    // 0. Extract HKS core standard library symbols & doc comments automatically from `core.hks`.
    for sym in hiraku_lsp::completion::core_stdlib_symbols() {
        map.entry(sym.name.clone()).or_insert(sym);
    }

    // 1. Extract engine Story & UI stdlib `.hks` symbols (preserving `///` and `/** ... */` doc
    //    comments), plus manifest property accessors (`::get#`/`::set#`) and receiver-bound
    //    helpers (`String.*` and implicit-receiver DSL blocks like `option`) not modeled as
    //    standalone domain operations in `EngineCatalog`.
    for is_ui in [false, true] {
        let api = script_api(is_ui);
        for src in &api.sources {
            for sym in hiraku_lsp::completion::exported_symbols_for_module(
                src.namespace.as_deref(),
                &src.source,
            ) {
                map.entry(sym.name.clone())
                    .and_modify(|existing| {
                        if existing.documentation.is_none() && sym.documentation.is_some() {
                            *existing = sym.clone();
                        }
                    })
                    .or_insert(sym);
            }
        }
        let syms = api.manifest.symbols();
        for (name, id) in api.manifest.names() {
            if name.starts_with("intrinsics") {
                continue;
            }
            if let Some((owner, prop)) = name.split_once("::get#") {
                if owner.is_empty() || prop.is_empty() || prop.contains('#') || prop.contains("::") {
                    continue;
                }
                let qualified = format!("{owner}.{prop}");
                let writable = api
                    .manifest
                    .resolve(&format!("{owner}::set#{prop}"))
                    .is_some();
                let ty = api
                    .manifest
                    .signature(id)
                    .map(|sig| format_script_type(&sig.result, syms))
                    .unwrap_or_else(|| "Any".to_string());
                let kw = if writable { "var" } else { "let" };
                map.entry(qualified.clone()).or_insert(CompletionSymbol {
                    name: qualified.clone(),
                    detail: format!("{kw} {qualified}: {ty}"),
                    kind: CompletionKind::Variable,
                    documentation: None,
                });
                continue;
            }
            if name.contains('#') || name.contains("::") {
                continue;
            }
            if let Some(sig) = api.manifest.signature(id) {
                let meta = api.manifest.authoring_metadata(id);
                let doc = meta.and_then(|m| m.doc.clone());
                if matches!(sig.receiver, Some(ScriptType::String)) {
                    let qualified = format!("String.{name}");
                    let detail = format_native_signature(&qualified, sig, syms, meta);
                    map.entry(qualified.clone()).or_insert(CompletionSymbol {
                        name: qualified,
                        detail,
                        kind: CompletionKind::Function,
                        documentation: doc,
                    });
                } else if sig.receiver.is_some() {
                    let detail = format_native_signature(name, sig, syms, meta);
                    map.entry(name.to_string()).or_insert(CompletionSymbol {
                        name: name.to_string(),
                        detail,
                        kind: CompletionKind::Function,
                        documentation: doc,
                    });
                }
            } else {
                map.entry(name.to_string()).or_insert(CompletionSymbol {
                    name: name.to_string(),
                    detail: format!("fn {name}(...)"),
                    kind: CompletionKind::Function,
                    documentation: None,
                });
            }
        }
        for selector in api.manifest.selectors() {
            if selector.starts_with("intrinsics") || selector.contains('#') {
                continue;
            }
            if let Some(methods) = api.manifest.selectors_for(selector) {
                for (method, id) in methods {
                    if method.contains('#') || method.contains("::") {
                        continue;
                    }
                    let sig = api.manifest.signature(id);
                    let meta = api.manifest.authoring_metadata(id);
                    if sig.is_none_or(|s| s.receiver.is_some()) {
                        let qualified = format!("{selector}.{method}");
                        let detail = sig
                            .map(|s| format_native_signature(&qualified, s, syms, meta))
                            .unwrap_or_else(|| format!("fn {qualified}(...)"));
                        let doc = meta.and_then(|m| m.doc.clone());
                        map.entry(qualified.clone()).or_insert(CompletionSymbol {
                            name: qualified,
                            detail,
                            kind: CompletionKind::Function,
                            documentation: doc,
                        });
                    }
                }
            }
        }
    }

    // 2. Delegate all Story & UI domain operations, fluent constructors, and builder methods
    //    to the shared `model::authoring::engine_catalog()`, preserving extracted `.hks` signatures
    //    and docs. If a bare native signature lacked parameter labels, upgrade it from catalog specs.
    let upgrade_if_unnamed = |existing: &mut CompletionSymbol, next_detail: &str| {
        let existing_params = existing
            .detail
            .find('(')
            .and_then(|open| existing.detail[open..].find(')').map(|c| &existing.detail[open..=open + c]))
            .unwrap_or("");
        let next_params = next_detail
            .find('(')
            .and_then(|open| next_detail[open..].find(')').map(|c| &next_detail[open..=open + c]))
            .unwrap_or("");
        if !existing_params.contains(':') && next_params.contains(':') {
            existing.detail = next_detail.to_string();
        }
    };
    let catalog = engine_catalog();
    for domain in [ScriptDomain::Story, ScriptDomain::Ui] {
        for op in catalog.operations_for_domain(domain) {
            let detail = format_catalog_signature(
                &op.callee,
                &op.signature,
                op.execution.requires_trailing_block,
            );
            if let Some(ctor_id) = op.constructor
                && let Some(ctor) = catalog.constructor(ctor_id)
            {
                map.entry(ctor.callee.clone())
                    .and_modify(|e| upgrade_if_unnamed(e, &detail))
                    .or_insert(CompletionSymbol {
                        name: ctor.callee.clone(),
                        detail,
                        kind: CompletionKind::Function,
                        documentation: None,
                    });
                if let Some(builder) = catalog.builder_by_name(&ctor.builder_type) {
                    for m in &builder.methods {
                        let m_detail = format_catalog_signature(&m.name, &m.signature, false);
                        let builder_qualified = format!("{}.{}", builder.type_name, m.name);
                        map.entry(builder_qualified.clone())
                            .and_modify(|e| upgrade_if_unnamed(e, &m_detail))
                            .or_insert(CompletionSymbol {
                                name: builder_qualified,
                                detail: m_detail,
                                kind: CompletionKind::Function,
                                documentation: None,
                            });
                    }
                }
            } else {
                map.entry(op.callee.clone())
                    .and_modify(|e| upgrade_if_unnamed(e, &detail))
                    .or_insert(CompletionSymbol {
                        name: op.callee.clone(),
                        detail,
                        kind: CompletionKind::Function,
                        documentation: None,
                    });
            }
        }
    }

    map.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hiraku_script::SymbolInterner;

    #[test]
    fn formats_context_bearing_callable_types_cleanly() {
        let mut interner = SymbolInterner::new();
        let modal = interner.intern("Modal");
        let p = interner.intern("P");
        let r = interner.intern("R");
        let ui_node = interner.intern("UiNode");
        let scope = interner.intern("Scope");
        let syms = interner.manifest();

        let modal_ty = ScriptType::Struct {
            name: modal,
            arguments: vec![ScriptType::TypeParameter(p), ScriptType::TypeParameter(r)],
            fields: BTreeMap::new(),
            field_order: Vec::new(),
        };
        let modal_fn = ScriptType::Callable {
            contexts: vec![modal_ty.clone()],
            receiver: None,
            parameters: Vec::new(),
            result: Box::new(ScriptType::Named(ui_node)),
        };
        assert_eq!(
            format_script_type(&modal_fn, &syms),
            "@:context(Modal<P, R>) () -> UiNode"
        );
        assert_eq!(
            format_script_type(&ScriptType::Optional(Box::new(modal_fn.clone())), &syms),
            "(@:context(Modal<P, R>) () -> UiNode)?"
        );

        let receiver_ctx_fn = ScriptType::Callable {
            contexts: vec![modal_ty],
            receiver: Some(Box::new(ScriptType::Named(scope))),
            parameters: vec![ScriptType::Int],
            result: Box::new(ScriptType::Bool),
        };
        assert_eq!(
            format_script_type(&receiver_ctx_fn, &syms),
            "@:context(Modal<P, R>) Scope.(Int) -> Bool"
        );
    }

    #[test]
    fn host_builtin_sources_emit_context_modal_signatures_without_parse_errors() {
        let builtins = build_host_builtin_sources();
        for file in &builtins {
            let parsed = hiraku_script::parse_program(&file.source);
            assert!(
                parsed.is_ok(),
                "virtual builtin `{}` failed to parse: {:?}\n{}",
                file.uri,
                parsed.err(),
                file.source
            );
        }
        let ui_api_src = builtins
            .iter()
            .find(|f| f.uri == "builtin://ui_api.hks" || f.uri == "builtin://ui.hks")
            .map(|f| &*f.source)
            .unwrap_or("");
        assert!(
            builtins.iter().any(|f| f.source.contains("@:context(Modal<")),
            "expected at least one builtin stub to expose `@:context(Modal<...>) () -> UiNode`, ui_api:\n{ui_api_src}"
        );
    }
}
