use crate::model::authoring::{SignatureSpec, engine_catalog};
use hiraku_engine::authoring::{ScriptDomain, script_api};
use hiraku_lsp::{BuiltinLibraryFile, CompletionKind, CompletionSymbol, builtin_uri_for_name};
use hiraku_script::{FunctionSignature, ScriptType, SymbolManifest};
use std::collections::{BTreeMap, BTreeSet};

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
        ScriptType::Percent => "Percent".into(),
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
        ScriptType::Optional(inner) => format!("{}?", format_script_type(inner, syms)),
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
            receiver,
            parameters,
            result,
        } => {
            let params: Vec<String> = parameters
                .iter()
                .map(|t| format_script_type(t, syms))
                .collect();
            let ret = format_script_type(result, syms);
            if let Some(receiver) = receiver {
                format!(
                    "{}.({}) -> {ret}",
                    format_script_type(receiver, syms),
                    params.join(", ")
                )
            } else {
                format!("({}) -> {ret}", params.join(", "))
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
) -> String {
    let mut params: Vec<String> = sig
        .parameters
        .iter()
        .map(|p| format_script_type(p, syms))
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
        .map(|p| sanitize_catalog_type(p.ty.as_str(), p.optional && !p.nullable))
        .collect();
    if trailing_block {
        params.push("() -> ()".to_string());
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
    let mut out = Vec::new();
    for is_ui in [false, true] {
        let api = script_api(is_ui);
        for src in api.sources {
            let uri = if src.path.ends_with("/ui/widgets.hks") {
                builtin_uri_for_name("ui.hks")
            } else {
                builtin_uri_for_name(&src.path)
            };
            if seen.insert(uri.clone()) {
                out.push(BuiltinLibraryFile::new(uri, src.namespace, src.source));
            }
        }
    }
    out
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
                if matches!(sig.receiver, Some(ScriptType::String)) {
                    let qualified = format!("String.{name}");
                    let detail = format_native_signature(&qualified, sig, syms);
                    map.entry(qualified.clone()).or_insert(CompletionSymbol {
                        name: qualified,
                        detail,
                        kind: CompletionKind::Function,
                        documentation: None,
                    });
                } else if sig.receiver.is_some() {
                    let detail = format_native_signature(name, sig, syms);
                    map.entry(name.to_string()).or_insert(CompletionSymbol {
                        name: name.to_string(),
                        detail,
                        kind: CompletionKind::Function,
                        documentation: None,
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
                    if sig.is_none_or(|s| s.receiver.is_some()) {
                        let qualified = format!("{selector}.{method}");
                        let detail = sig
                            .map(|s| format_native_signature(&qualified, s, syms))
                            .unwrap_or_else(|| format!("fn {qualified}(...)"));
                        map.entry(qualified.clone()).or_insert(CompletionSymbol {
                            name: qualified,
                            detail,
                            kind: CompletionKind::Function,
                            documentation: None,
                        });
                    }
                }
            }
        }
    }

    // 2. Delegate all Story & UI domain operations, fluent constructors, and builder methods
    //    to the shared `model::authoring::engine_catalog()`, preserving extracted `.hks` signatures
    //    and docs. Fluent chain completion resolves through each function/method's declared
    //    return type (`-> Actor`, `-> ActorBuilder`, `-> BackgroundBuilder`, etc.) generically.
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
                map.entry(ctor.callee.clone()).or_insert(CompletionSymbol {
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
                            .or_insert(CompletionSymbol {
                                name: builder_qualified,
                                detail: m_detail,
                                kind: CompletionKind::Function,
                                documentation: None,
                            });
                    }
                }
            } else {
                map.entry(op.callee.clone()).or_insert(CompletionSymbol {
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
