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

pub(super) fn build_host_builtin_sources() -> Vec<BuiltinLibraryFile> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for is_ui in [false, true] {
        let api = hiraku_engine::authoring::script_api(is_ui);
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

    // 1. Extract engine Story & UI stdlib `.hks` symbols (with automatically extracted `///`
    //    and `/** ... */` doc comments) and typed native signatures from the manifest.
    for is_ui in [false, true] {
        let api = hiraku_engine::authoring::script_api(is_ui);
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
            if let Some(sig) = api.manifest.signature(id)
                && matches!(sig.receiver, Some(ScriptType::String))
            {
                let qualified = format!("String.{name}");
                let detail = format_native_signature(&qualified, sig, syms);
                map.entry(qualified.clone()).or_insert(CompletionSymbol {
                    name: qualified,
                    detail,
                    kind: CompletionKind::Function,
                    documentation: None,
                });
                continue;
            }
            let detail = api
                .manifest
                .signature(id)
                .map(|sig| format_native_signature(name, sig, syms))
                .unwrap_or_else(|| format!("fn {name}(...)"));
            map.entry(name.to_string()).or_insert(CompletionSymbol {
                name: name.to_string(),
                detail,
                kind: CompletionKind::Function,
                documentation: None,
            });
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
                    let qualified = format!("{selector}.{method}");
                    let detail = api
                        .manifest
                        .signature(id)
                        .map(|sig| format_native_signature(&qualified, sig, syms))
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

    // 2. Register fluent constructors and their builder methods (e.g. `char.pose`, `bg.fade`)
    //    so dot-completion after `char("hero").` or `char("hero").pose("smile").` works out of the box!
    //    Preserve any doc comments already extracted from `.hks` stdlib declarations (e.g. `Actor.*`).
    let schema = hiraku_engine::authoring::fluent_api_schema();
    for ctor in &schema.constructors {
        let params: Vec<String> = ctor
            .params
            .iter()
            .map(|p| format_fluent_param_type(&p.kind, p.optional))
            .collect();
        let detail = format!(
            "fn {}({}) -> {}",
            ctor.callee,
            params.join(", "),
            ctor.builder_type
        );
        let existing_doc = map
            .get(&ctor.callee)
            .and_then(|s| s.documentation.clone());
        let existing_detail = map
            .get(&ctor.callee)
            .filter(|s| s.documentation.is_some())
            .map(|s| s.detail.clone());
        map.insert(
            ctor.callee.clone(),
            CompletionSymbol {
                name: ctor.callee.clone(),
                detail: existing_detail.unwrap_or(detail),
                kind: CompletionKind::Function,
                documentation: existing_doc,
            },
        );
        if let Some(builder) = schema.builder(&ctor.builder_type) {
            for m in &builder.methods {
                let m_params: Vec<String> = m
                    .params
                    .iter()
                    .map(|p| format_fluent_param_type(&p.kind, p.optional))
                    .collect();
                let m_detail =
                    format!("fn {}({}) -> {}", m.name, m_params.join(", "), m.return_type);
                let qualified = format!("{}.{}", ctor.callee, m.name);
                // Inherit extracted `.hks` docs from `Actor.<method>` when the constructor is `char`.
                let inherited = if ctor.callee == "char" {
                    map.get(&format!("Actor.{}", m.name)).cloned()
                } else {
                    None
                };
                map.entry(qualified.clone()).or_insert(CompletionSymbol {
                    name: qualified,
                    detail: inherited
                        .as_ref()
                        .map_or(m_detail, |s| s.detail.clone()),
                    kind: CompletionKind::Function,
                    documentation: inherited.and_then(|s| s.documentation),
                });
            }
        }
    }

    // 3. Common UI component builders & control flow helpers for `.hks` files.
    for (name, detail) in [
        ("Column", "fn Column(children) -> UiNode"),
        ("Row", "fn Row(children) -> UiNode"),
        ("Stack", "fn Stack(children) -> UiNode"),
        ("Panel", "fn Panel(children) -> UiNode"),
        ("Scroll", "fn Scroll(children) -> UiNode"),
        ("Text", "fn Text(text: String) -> UiNode"),
        ("Image", "fn Image(asset: String) -> UiNode"),
        ("Button", "fn Button(label: String) -> UiNode"),
        ("Slider", "fn Slider(value: Float) -> UiNode"),
        ("Checkbox", "fn Checkbox(checked: Bool) -> UiNode"),
        ("TextInput", "fn TextInput(value: String) -> UiNode"),
        ("Spacer", "fn Spacer() -> UiNode"),
        ("par", "fn par(block) -> Task"),
        ("seq", "fn seq(block) -> Task"),
        ("await", "fn await(task: Task)"),
        ("wait", "fn wait(duration: Duration)"),
    ] {
        map.entry(name.to_string()).or_insert(CompletionSymbol {
            name: name.to_string(),
            detail: detail.to_string(),
            kind: CompletionKind::Function,
            documentation: None,
        });
    }

    map.into_values().collect()
}

pub(super) fn format_fluent_param_type(
    kind: &hiraku_engine::authoring::FluentParamKind,
    optional: bool,
) -> String {
    use hiraku_engine::authoring::FluentParamKind;
    let base: String = match kind {
        FluentParamKind::String { .. } => "String".into(),
        FluentParamKind::Float => "Float".into(),
        FluentParamKind::Int => "Int".into(),
        FluentParamKind::Bool => "Bool".into(),
        FluentParamKind::Duration => "Duration".into(),
        FluentParamKind::Enum { enum_names } => {
            if enum_names.is_empty() {
                "Enum".into()
            } else {
                enum_names.join(" | ")
            }
        }
        FluentParamKind::Handle { type_name } => type_name.clone(),
        FluentParamKind::Any => "Any".into(),
    };
    if optional {
        format!("{base}?")
    } else {
        base
    }
}
