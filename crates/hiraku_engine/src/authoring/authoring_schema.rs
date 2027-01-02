//! Universal `hiraku_schema` harvesting across native `BuiltinManifest` capabilities,
//! standard-library `.hks` modules (`dialogue.hks`, `profile.hks`, `ui.hks`), and
//! user-authored project `.hks` files (`Story`, `Ui`, and `Data` domains).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::{Mutex, OnceLock};

use hiraku_schema::{
    ArgProjection, AssetKind, CallableKey, CallableRole, CatalogDomain, ChannelProjection,
    ColorEncoding, ConditionExpr, DimensionConstraints, DurationSyntax, EmptyContainerPolicy,
    EnumSchema, EnumSchemaRef, EnumVariantSchema, ExpressionMode, FluentCardinality,
    FluentModifierSchema, InvocationSchema, InvocationVariantSchema, NumericContract,
    NumericLiteral, NumericPolicy, NumericRange, ParamDecl, ParamId, ParamNames, ParameterOmission,
    PluginSchemaBundle, PreviewCapability, ProjectedProperty, PropertyLiteral, PropertySchema,
    PropertySubType, PropertyUnit, QuickPickSpec, RecordSemantics, RelativePropPath, ScalarKind,
    ScopedCatalogQuery, ScriptDomain, SignatureKey, StageElementKind, StructFieldSchema,
    StructSchema, StructSchemaRef, UiMeta, UnionMemberSchema, ValueDomain,
};
use hiraku_script::{
    Attribute, BuiltinId, BuiltinManifest, ConstValue, FunctionParameter,
    FunctionSignature, NativeAuthoringMeta, NativeEffect, NativeParamAuthoringMeta, Program,
    ScriptSource, ScriptType, Span, Stmt, TypeExpr, TypeExprKind, TypeField,
    ast::EnumVariant,
    attributes::{AttrConstValue, eval_attribute_const_expr},
    cst::SyntaxTree,
    eval_const_default_expr,
    lex::{DocStyle, TokenKind, tokenize},
    parse_program,
};

use super::hson_schemas::data_schema_bundle;

/// Input adapter accepted by [`harvest_script_module_schemas`].
pub trait IntoHarvestModule {
    fn harvest_into_bundle(&self, domain: ScriptDomain) -> PluginSchemaBundle;
}

impl IntoHarvestModule for str {
    fn harvest_into_bundle(&self, domain: ScriptDomain) -> PluginSchemaBundle {
        harvest_source_text(domain, "module.hks", None, self)
    }
}

impl IntoHarvestModule for &str {
    fn harvest_into_bundle(&self, domain: ScriptDomain) -> PluginSchemaBundle {
        harvest_source_text(domain, "module.hks", None, self)
    }
}

impl IntoHarvestModule for String {
    fn harvest_into_bundle(&self, domain: ScriptDomain) -> PluginSchemaBundle {
        harvest_source_text(domain, "module.hks", None, self.as_str())
    }
}

impl IntoHarvestModule for &String {
    fn harvest_into_bundle(&self, domain: ScriptDomain) -> PluginSchemaBundle {
        harvest_source_text(domain, "module.hks", None, self.as_str())
    }
}

impl IntoHarvestModule for ScriptSource {
    fn harvest_into_bundle(&self, domain: ScriptDomain) -> PluginSchemaBundle {
        harvest_source_text(
            domain,
            &self.path,
            self.namespace.as_deref(),
            &self.source,
        )
    }
}

impl IntoHarvestModule for &ScriptSource {
    fn harvest_into_bundle(&self, domain: ScriptDomain) -> PluginSchemaBundle {
        harvest_source_text(
            domain,
            &self.path,
            self.namespace.as_deref(),
            &self.source,
        )
    }
}

impl IntoHarvestModule for Program {
    fn harvest_into_bundle(&self, domain: ScriptDomain) -> PluginSchemaBundle {
        let mut bundle = PluginSchemaBundle::new("hiraku.project.module", env!("CARGO_PKG_VERSION"));
        let doc_index = DocCommentIndex::empty();
        harvest_ast_program(domain, None, self, &doc_index, &mut bundle);
        bundle
    }
}

impl IntoHarvestModule for &Program {
    fn harvest_into_bundle(&self, domain: ScriptDomain) -> PluginSchemaBundle {
        (*self).harvest_into_bundle(domain)
    }
}

impl IntoHarvestModule for (&str, &Program) {
    fn harvest_into_bundle(&self, domain: ScriptDomain) -> PluginSchemaBundle {
        let (source_text, program) = *self;
        let mut bundle = PluginSchemaBundle::new("hiraku.project.module", env!("CARGO_PKG_VERSION"));
        let doc_index = DocCommentIndex::from_source(source_text);
        harvest_ast_program(domain, None, program, &doc_index, &mut bundle);
        bundle
    }
}

impl IntoHarvestModule for SyntaxTree {
    fn harvest_into_bundle(&self, domain: ScriptDomain) -> PluginSchemaBundle {
        let mut bundle = PluginSchemaBundle::new("hiraku.project.module", env!("CARGO_PKG_VERSION"));
        let doc_index = DocCommentIndex::from_source(&self.source);
        if let Some(program) = &self.ast {
            harvest_ast_program(domain, None, program, &doc_index, &mut bundle);
        } else if let Ok(program) = parse_program(&self.source) {
            harvest_ast_program(domain, None, &program, &doc_index, &mut bundle);
        }
        bundle
    }
}

impl IntoHarvestModule for &SyntaxTree {
    fn harvest_into_bundle(&self, domain: ScriptDomain) -> PluginSchemaBundle {
        (*self).harvest_into_bundle(domain)
    }
}

/// Harvests exported `global fn`, `extend Type { global fn ... }`, `global struct`, and
/// `global enum` declarations (including `@:attr(...)` metadata, `///` / `/** ... */` CST
/// doc comments, and `= const` parameter/field defaults) from a single HKS module into a
/// [`PluginSchemaBundle`].
pub fn harvest_script_module_schemas(
    domain: impl Into<ScriptDomain>,
    source_or_program: impl IntoHarvestModule,
) -> PluginSchemaBundle {
    let domain = domain.into();
    source_or_program.harvest_into_bundle(domain)
}

/// Returns the authoritative built-in [`PluginSchemaBundle`] for `domain`:
/// - [`ScriptDomain::Story`]: Story capabilities + `dialogue.hks` + `profile.hks` + `InputPatch` / `InputPermissions`.
/// - [`ScriptDomain::Ui`]: Declarative UI widgets (`ui.hks` + `button` overloads + `UiNode` modifiers + UI audio/slots).
/// - [`ScriptDomain::Data`]: Authoritative HSON document schemas (`settings.hson` & `*.char.hson`).
pub fn universal_schema_bundle(domain: impl Into<ScriptDomain>) -> PluginSchemaBundle {
    match domain.into() {
        ScriptDomain::Data => data_schema_bundle(),
        ScriptDomain::Story => build_script_domain_bundle(ScriptDomain::Story),
        ScriptDomain::Ui => build_script_domain_bundle(ScriptDomain::Ui),
    }
}

fn harvest_source_text(
    domain: ScriptDomain,
    path: &str,
    namespace: Option<&str>,
    source_text: &str,
) -> PluginSchemaBundle {
    let plugin_id = format!("hiraku.module.{}", sanitize_plugin_id(path));
    let mut bundle = PluginSchemaBundle::new(plugin_id, env!("CARGO_PKG_VERSION"));
    let doc_index = DocCommentIndex::from_source(source_text);
    if let Ok(program) = parse_program(source_text) {
        let explicit_ns = namespace.or_else(|| program.module.as_ref().map(|m| m.name.as_str()));
        harvest_ast_program(domain, explicit_ns, &program, &doc_index, &mut bundle);
    }
    bundle
}

fn sanitize_plugin_id(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return "anonymous".into();
    }
    trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn is_internal_callable_name(name: &str) -> bool {
    name == "intrinsics"
        || name.starts_with("intrinsics.")
        || name.starts_with("__ui")
        || name.contains('#')
        || name.contains("::")
}

fn build_script_domain_bundle(domain: ScriptDomain) -> PluginSchemaBundle {
    let is_ui = domain == ScriptDomain::Ui;
    let plugin_id = if is_ui {
        "hiraku.engine.ui"
    } else {
        "hiraku.engine.story"
    };
    let mut bundle = PluginSchemaBundle::new(plugin_id, env!("CARGO_PKG_VERSION"));

    let api = super::script_api(is_ui);
    let manifest = &api.manifest;

    // 1. Built-in domain struct schemas (`InputPermissions`, `InputPatch`, `NavigationOptions`, etc.).
    register_builtin_domain_structs(domain, &mut bundle);

    // 2. Harvest enums from native `static_members`, `visit_enum_schemas`, and `foreign_nominals`.
    harvest_manifest_enums(domain, manifest, &mut bundle);

    // 3. Pre-harvest nominal enums & structs from embedded stdlib `.hks` sources so type resolution sees them.
    let parsed_sources: Vec<(&ScriptSource, DocCommentIndex, Program)> = api
        .sources
        .iter()
        .filter_map(|src| {
            let program = parse_program(&src.source).ok()?;
            let docs = DocCommentIndex::from_source(&src.source);
            Some((src, docs, program))
        })
        .collect();

    for (src, docs, program) in &parsed_sources {
        harvest_ast_types_only(domain, src.namespace.as_deref(), program, docs, &mut bundle);
    }

    // 4. Harvest native functions, namespace selectors, and receiver methods from `BuiltinManifest`.
    harvest_manifest_callables(domain, manifest, &mut bundle);

    // 5. Harvest exported functions and `extend Type` methods from embedded stdlib `.hks` sources.
    for (src, docs, program) in &parsed_sources {
        harvest_ast_callables_only(domain, src.namespace.as_deref(), program, docs, &mut bundle);
    }

    // 6. Populate `fluent_modifiers` on builder-returning constructor invocations from receiver methods.
    attach_reachable_fluent_modifiers(&mut bundle);

    bundle
}

// ---------------------------------------------------------------------------
// CST Outer Doc Comment Extractor (`///` and `/** ... */`)
// ---------------------------------------------------------------------------

struct RawLexToken {
    kind: TokenKind,
    span: Span,
}

struct DocCommentIndex<'a> {
    source: &'a str,
    tokens: Vec<RawLexToken>,
}

impl<'a> DocCommentIndex<'a> {
    fn empty() -> Self {
        Self {
            source: "",
            tokens: Vec::new(),
        }
    }

    fn from_source(source: &'a str) -> Self {
        let mut tokens = Vec::new();
        let mut offset = 0usize;
        for tok in tokenize(source) {
            let span = Span::new(offset, tok.len);
            offset = span.end;
            tokens.push(RawLexToken {
                kind: tok.kind,
                span,
            });
        }
        Self { source, tokens }
    }

    fn doc_before(&self, decl_span: Span, attributes: &[Attribute]) -> Option<String> {
        if self.tokens.is_empty() {
            return None;
        }
        let anchor = attributes
            .first()
            .map_or(decl_span.start, |attr| attr.span.start.min(decl_span.start));

        let end_idx = self
            .tokens
            .partition_point(|tok| tok.span.end <= anchor);
        if end_idx == 0 {
            return None;
        }

        let mut fragments: Vec<String> = Vec::new();
        let mut consecutive_newlines = 0usize;
        let mut idx = end_idx;
        while idx > 0 {
            idx -= 1;
            let tok = &self.tokens[idx];
            match tok.kind {
                TokenKind::Whitespace => {}
                TokenKind::NewLine => {
                    consecutive_newlines += 1;
                    if consecutive_newlines > 1 {
                        break;
                    }
                }
                TokenKind::Ident if fragments.is_empty() => {
                    let word = self.source.get(tok.span.range()).unwrap_or("");
                    if matches!(word, "global" | "auto") {
                        consecutive_newlines = 0;
                    } else {
                        break;
                    }
                }
                TokenKind::LineComment {
                    doc_style: Some(DocStyle::Outer),
                } => {
                    consecutive_newlines = 0;
                    if let Some(raw) = self.source.get(tok.span.range()) {
                        fragments.push(clean_line_doc(raw));
                    }
                }
                TokenKind::BlockComment {
                    doc_style: Some(DocStyle::Outer),
                    ..
                } => {
                    consecutive_newlines = 0;
                    if let Some(raw) = self.source.get(tok.span.range()) {
                        fragments.push(clean_block_doc(raw));
                    }
                }
                _ => break,
            }
        }

        if fragments.is_empty() {
            return None;
        }
        fragments.reverse();
        let joined = fragments.join("\n").trim().to_owned();
        (!joined.is_empty()).then_some(joined)
    }
}

fn clean_line_doc(raw: &str) -> String {
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    let body = trimmed.strip_prefix("///").unwrap_or(trimmed);
    body.strip_prefix(' ').unwrap_or(body).to_owned()
}

fn clean_block_doc(raw: &str) -> String {
    let inner = raw
        .strip_prefix("/**")
        .unwrap_or(raw)
        .strip_suffix("*/")
        .unwrap_or(raw);
    let lines: Vec<&str> = inner
        .lines()
        .map(|line| {
            let ws_trimmed = line.trim_start();
            if let Some(after_star) = ws_trimmed.strip_prefix('*') {
                after_star.strip_prefix(' ').unwrap_or(after_star).trim_end()
            } else {
                ws_trimmed.trim_end()
            }
        })
        .collect();
    lines.join("\n").trim().to_owned()
}

// ---------------------------------------------------------------------------
// Built-in Domain Structs (`InputPermissions`, `InputPatch`, `NavigationOptions`)
// ---------------------------------------------------------------------------

fn register_builtin_domain_structs(domain: ScriptDomain, bundle: &mut PluginSchemaBundle) {
    if domain != ScriptDomain::Story {
        return;
    }

    // Astra §5.5 P0: `InputPermissions` (`ReplaceWithDefaults` + `EmptyContainerPolicy::Preserve`)
    let mut perm_fields = Vec::new();
    for (idx, (key, label)) in [
        ("advance", "Advance"),
        ("pause", "Pause / Menu"),
        ("fastForward", "Fast Forward"),
        ("skipMovie", "Skip Movie"),
        ("auto", "Auto Mode"),
        ("visibility", "Hide UI"),
        ("history", "Backlog History"),
        ("rollback", "Rollback"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut prop = PropertySchema::new(key, ValueDomain::Bool);
        prop.empty_container_policy = EmptyContainerPolicy::Preserve;
        prop.meta = UiMeta {
            label: label.to_owned(),
            section: Some("Permissions".into()),
            order: (idx as i32) * 2 + 10,
            allow_driver: true,
            expression_modes: vec![ExpressionMode::Immediate],
            ..UiMeta::default()
        };
        perm_fields.push(StructFieldSchema {
            name: key.to_owned(),
            property: prop,
            required: false,
            default_const: Some(PropertyLiteral::bool(true)),
        });
    }
    let mut actions_prop = PropertySchema::new(
        "actions",
        ValueDomain::List {
            item: Box::new(PropertySchema::new("action", ValueDomain::String)),
            min_len: None,
            max_len: None,
        },
    );
    actions_prop.empty_container_policy = EmptyContainerPolicy::Preserve;
    actions_prop.meta = UiMeta {
        label: "Allowed Custom Actions".into(),
        section: Some("Permissions".into()),
        order: 40,
        allow_driver: true,
        expression_modes: vec![ExpressionMode::Immediate],
        ..UiMeta::default()
    };
    perm_fields.push(StructFieldSchema {
        name: "actions".into(),
        property: actions_prop,
        required: false,
        default_const: None,
    });

    let permissions_id = StructSchemaRef::from("InputPermissions");
    bundle.structs.insert(
        permissions_id.clone(),
        StructSchema {
            id: permissions_id,
            public_name: "InputPermissions".into(),
            domain: ScriptDomain::Story,
            module: Some("story".into()),
            doc: Some(
                "Player input action permissions reconstructed from defaults when present (empty `.{}` preserves an explicit all-defaults override)."
                    .into(),
            ),
            semantics: RecordSemantics::ReplaceWithDefaults,
            empty_container_policy: EmptyContainerPolicy::Preserve,
            fields: perm_fields,
        },
    );

    // Astra §5.5 P0: `InputPatch` (`SparseMerge`; child optional flags prune, `permissions` preserves!)
    let sparse_opt_bool = |key: &str, label: &str, order: i32| -> StructFieldSchema {
        let mut prop = PropertySchema::new(
            key,
            ValueDomain::Optional(Box::new(PropertySchema::new(
                format!("{key}Value"),
                ValueDomain::Bool,
            ))),
        );
        prop.empty_container_policy = EmptyContainerPolicy::PruneIfEquivalentToAbsent;
        prop.meta = UiMeta {
            label: label.to_owned(),
            section: Some("Input".into()),
            order,
            allow_driver: true,
            expression_modes: vec![ExpressionMode::Immediate],
            ..UiMeta::default()
        };
        StructFieldSchema {
            name: key.to_owned(),
            property: prop,
            required: false,
            default_const: None,
        }
    };

    let mut permissions_field_prop = PropertySchema::new(
        "permissions",
        ValueDomain::Struct(StructSchemaRef::from("InputPermissions")),
    );
    permissions_field_prop.empty_container_policy = EmptyContainerPolicy::Preserve;
    permissions_field_prop.meta = UiMeta {
        label: "Permissions".into(),
        section: Some("Permissions".into()),
        order: 30,
        allow_driver: true,
        expression_modes: vec![ExpressionMode::Immediate],
        ..UiMeta::default()
    };

    let input_patch_id = StructSchemaRef::from("InputPatch");
    bundle.structs.insert(
        input_patch_id.clone(),
        StructSchema {
            id: input_patch_id,
            public_name: "InputPatch".into(),
            domain: ScriptDomain::Story,
            module: Some("story".into()),
            doc: Some(
                "Sparse input policy patch applied by `story.input(.{ ... })` and `story.withInput(.{ ... }) { ... }`."
                    .into(),
            ),
            semantics: RecordSemantics::SparseMerge,
            empty_container_policy: EmptyContainerPolicy::Preserve,
            fields: vec![
                sparse_opt_bool("enabled", "Input Enabled", 10),
                sparse_opt_bool("fastForward", "Fast Forward", 12),
                sparse_opt_bool("auto", "Auto Advance", 14),
                StructFieldSchema {
                    name: "permissions".into(),
                    property: permissions_field_prop,
                    required: false,
                    default_const: None,
                },
            ],
        },
    );

    // `NavigationOptions` for `story.goto(target, .{ reset: ... })`
    let mut reset_prop = PropertySchema::new(
        "reset",
        ValueDomain::Enum(EnumSchemaRef::from("NavigationResetValue")),
    );
    reset_prop.empty_container_policy = EmptyContainerPolicy::PruneIfEquivalentToAbsent;
    reset_prop.meta = UiMeta {
        label: "Reset Mode".into(),
        section: Some("Navigation".into()),
        order: 10,
        ..UiMeta::default()
    };
    let nav_id = StructSchemaRef::from("NavigationOptions");
    bundle.structs.insert(
        nav_id.clone(),
        StructSchema {
            id: nav_id,
            public_name: "NavigationOptions".into(),
            domain: ScriptDomain::Story,
            module: Some("story".into()),
            doc: Some("Optional scene/session reset options passed to `story.goto`.".into()),
            semantics: RecordSemantics::Complete,
            empty_container_policy: EmptyContainerPolicy::PruneIfEquivalentToAbsent,
            fields: vec![StructFieldSchema {
                name: "reset".into(),
                property: reset_prop,
                required: false,
                default_const: Some(PropertyLiteral::unit_enum("presentation")),
            }],
        },
    );
}

// ---------------------------------------------------------------------------
// Manifest Enum Harvesting
// ---------------------------------------------------------------------------

fn harvest_manifest_enums(
    domain: ScriptDomain,
    manifest: &BuiltinManifest,
    bundle: &mut PluginSchemaBundle,
) {
    let symbols = manifest.symbols();

    // 1) `hks_define!` static members returning their owner type (`Easing`, `Point`, `CameraScope`, `Length`, `Anchor`, etc.).
    for member in manifest.static_members() {
        let Some(owner_name) = symbols.resolve(member.owner) else {
            continue;
        };
        let Some(variant_name) = symbols.resolve(member.name) else {
            continue;
        };
        let Some(sig) = manifest.signature(member.builtin) else {
            continue;
        };
        if resolve_manifest_type_name(&sig.result, manifest).as_deref() != Some(owner_name) {
            continue;
        }
        let meta = manifest.authoring_metadata(member.builtin);
        let payload = sig
            .parameters
            .iter()
            .enumerate()
            .map(|(idx, param_ty)| {
                let param_meta = meta.and_then(|m| m.parameters.get(idx));
                let prop_id = param_meta
                    .map(|pm| pm.names.external_label.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("arg{idx}"));
                let label = param_meta
                    .map(|pm| normalize_display_label(&pm.names.display_label))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| humanize_ident(&prop_id));
                let (val_domain, subtype, _) =
                    script_type_to_value_domain(domain, param_ty, manifest, bundle);
                let mut prop = PropertySchema::new(prop_id, val_domain);
                prop.subtype = subtype;
                prop.meta.label = label;
                prop
            })
            .collect();

        let enum_ref = EnumSchemaRef::from(owner_name);
        let entry = bundle
            .enums
            .entry(enum_ref.clone())
            .or_insert_with(|| EnumSchema {
                id: enum_ref,
                public_name: owner_name.to_owned(),
                domain,
                module: None,
                doc: None,
                variants: Vec::new(),
            });
        if !entry.variants.iter().any(|v| v.name == variant_name) {
            entry.variants.push(EnumVariantSchema {
                name: variant_name.to_owned(),
                label: humanize_ident(variant_name),
                doc: meta.and_then(|m| m.doc.clone()),
                payload,
            });
        }
    }

    // 2) Structural `ScriptType::Enum` declarations visited across signatures, globals, and foreign nominals.
    let mut raw_enums = Vec::new();
    manifest.visit_enum_schemas(|ty| {
        if matches!(ty, ScriptType::Enum { .. }) {
            raw_enums.push(ty.clone());
        }
    });
    for ty in manifest.foreign_nominals().values() {
        if matches!(ty, ScriptType::Enum { .. }) {
            raw_enums.push(ty.clone());
        }
    }

    for ty in raw_enums {
        let ScriptType::Enum { name, variants, .. } = ty else {
            continue;
        };
        let Some(enum_name) = symbols.resolve(name) else {
            continue;
        };
        let enum_ref = EnumSchemaRef::from(enum_name);
        if bundle.enums.contains_key(&enum_ref) {
            continue;
        }
        let converted_variants: Vec<EnumVariantSchema> = variants
            .iter()
            .map(|(variant_name, payload_tys)| {
                let payload = payload_tys
                    .iter()
                    .enumerate()
                    .map(|(idx, pty)| {
                        let prop_id = format!("arg{idx}");
                        let (val_domain, subtype, _) =
                            script_type_to_value_domain(domain, pty, manifest, bundle);
                        let mut prop = PropertySchema::new(prop_id, val_domain);
                        prop.subtype = subtype;
                        prop.meta.label = format!("Arg {}", idx + 1);
                        prop
                    })
                    .collect();
                EnumVariantSchema {
                    name: variant_name.clone(),
                    label: humanize_ident(variant_name),
                    doc: None,
                    payload,
                }
            })
            .collect();
        if !converted_variants.is_empty() {
            bundle.enums.insert(
                enum_ref.clone(),
                EnumSchema {
                    id: enum_ref,
                    public_name: enum_name.to_owned(),
                    domain,
                    module: None,
                    doc: None,
                    variants: converted_variants,
                },
            );
        }
    }

    if domain == ScriptDomain::Ui {
        enrich_ui_coordinate_enum_schemas(bundle);
    }
}

fn enrich_ui_coordinate_enum_schemas(bundle: &mut PluginSchemaBundle) {
    if let Some(length_enum) = bundle.enums.get_mut(&EnumSchemaRef::from("Length")) {
        for variant in &mut length_enum.variants {
            let (label, subtype, unit) = match variant.name.as_str() {
                "px" => ("Pixels", PropertySubType::Pixel, PropertyUnit::Pixels),
                "pct" => ("Percent", PropertySubType::Percentage, PropertyUnit::Percent),
                "vw" => ("Viewport Width", PropertySubType::Percentage, PropertyUnit::Percent),
                "vh" => ("Viewport Height", PropertySubType::Percentage, PropertyUnit::Percent),
                _ => continue,
            };
            if let Some(prop) = variant.payload.first_mut() {
                prop.meta.label = label.into();
                if prop.subtype == PropertySubType::None {
                    prop.subtype = subtype;
                }
                if prop.numeric.is_none() {
                    prop.numeric = Some(NumericPolicy::authoring_only(NumericRange {
                        soft_min: Some(0.0),
                        soft_max: Some(if variant.name == "px" { 1920.0 } else { 100.0 }),
                        hard_min: Some(-100_000.0),
                        hard_max: Some(100_000.0),
                        step: if variant.name == "px" { 1.0 } else { 0.5 },
                        precision: Some(1),
                        unit,
                    }));
                }
                if prop.meta.suggested_value.is_none() {
                    prop.meta.suggested_value = Some(PropertyLiteral::float(0.0));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Manifest Native Callable & Receiver Method Harvesting
// ---------------------------------------------------------------------------

fn harvest_manifest_callables(
    domain: ScriptDomain,
    manifest: &BuiltinManifest,
    bundle: &mut PluginSchemaBundle,
) {
    let symbols = manifest.symbols();
    let statement_commits = manifest.statement_commits();

    // Determine which selectors act as static namespaces (e.g. `scene`, `story`, `audio`, `ui`,
    // `stage`, `clock`, `printer`, `storage`, `playback`, `profile`, `display`, `localization`)
    // vs nominal receiver types.
    let mut namespace_selectors = BTreeSet::new();
    for selector_name in manifest.selectors() {
        if is_internal_callable_name(selector_name) {
            continue;
        }
        if let Some(methods) = manifest.selectors_for(selector_name) {
            for (_, builtin_id) in methods {
                if let Some(sig) = manifest.signature(builtin_id)
                    && sig.receiver.is_none()
                {
                    namespace_selectors.insert(selector_name.to_owned());
                }
            }
        }
    }

    // 1. Global functions and receiver methods registered in `manifest.names()`.
    let mut seen_callables = HashSet::<CallableKey>::new();
    for (callee, builtin_id) in manifest.names() {
        if is_internal_callable_name(callee) {
            continue;
        }
        let Some(sig) = manifest.signature(builtin_id) else {
            continue;
        };
        if let Some(receiver_ty) = &sig.receiver {
            let Some(receiver_name) = resolve_receiver_type_name(receiver_ty, manifest) else {
                continue;
            };
            if is_primitive_non_builder_receiver(&receiver_name) {
                continue;
            }
            let key = CallableKey::method(domain, &receiver_name, callee);
            if seen_callables.insert(key.clone())
                && let Some(inv) = build_manifest_invocation(
                    domain,
                    key,
                    builtin_id,
                    sig,
                    manifest,
                    statement_commits.contains(&builtin_id),
                    bundle,
                )
            {
                bundle.invocations.push(inv);
            }
        } else {
            let key = if let Some((ns, member)) = callee.split_once('.') {
                CallableKey::namespaced(domain, ns, member)
            } else {
                CallableKey::global(domain, callee)
            };
            if seen_callables.insert(key.clone())
                && let Some(inv) = build_manifest_invocation(
                    domain,
                    key,
                    builtin_id,
                    sig,
                    manifest,
                    statement_commits.contains(&builtin_id),
                    bundle,
                )
            {
                bundle.invocations.push(inv);
            }
        }
    }

    // 2. Static namespace functions and selector-scoped receiver methods in `manifest.selectors()`.
    for selector_name in manifest.selectors() {
        if is_internal_callable_name(selector_name) {
            continue;
        }
        let Some(methods) = manifest.selectors_for(selector_name) else {
            continue;
        };
        for (method_name, builtin_id) in methods {
            if is_internal_callable_name(method_name) {
                continue;
            }
            let Some(sig) = manifest.signature(builtin_id) else {
                continue;
            };
            let key = if sig.receiver.is_some() {
                let receiver_name = sig
                    .receiver
                    .as_ref()
                    .and_then(|ty| resolve_receiver_type_name(ty, manifest))
                    .unwrap_or_else(|| selector_name.to_owned());
                if namespace_selectors.contains(&receiver_name)
                    || is_primitive_non_builder_receiver(&receiver_name)
                {
                    continue;
                }
                CallableKey::method(domain, receiver_name, method_name)
            } else {
                // Skip enum static getters/constructors (`Easing.linear`, `Point.pos`, etc.) which are modeled in `bundle.enums`.
                if bundle.enums.contains_key(&EnumSchemaRef::from(selector_name))
                    && sig
                        .result
                        .named_symbol()
                        .and_then(|sym| symbols.resolve(sym))
                        .is_some_and(|ret| ret == selector_name)
                {
                    continue;
                }
                if matches!(sig.result, ScriptType::Enum { name, .. } if symbols.resolve(name) == Some(selector_name))
                {
                    continue;
                }
                CallableKey::namespaced(domain, selector_name, method_name)
            };

            if seen_callables.insert(key.clone())
                && let Some(inv) = build_manifest_invocation(
                    domain,
                    key,
                    builtin_id,
                    sig,
                    manifest,
                    statement_commits.contains(&builtin_id),
                    bundle,
                )
            {
                bundle.invocations.push(inv);
            }
        }
    }
}

trait ScriptTypeNamedExt {
    fn named_symbol(&self) -> Option<hiraku_script::SymbolId>;
}

impl ScriptTypeNamedExt for ScriptType {
    fn named_symbol(&self) -> Option<hiraku_script::SymbolId> {
        match self {
            Self::Named(sym) | Self::Enum { name: sym, .. } | Self::Struct { name: sym, .. } => {
                Some(*sym)
            }
            _ => None,
        }
    }
}

fn resolve_receiver_type_name(ty: &ScriptType, manifest: &BuiltinManifest) -> Option<String> {
    match ty {
        ScriptType::Named(sym) => manifest.symbols().resolve(*sym).map(str::to_owned),
        ScriptType::Struct { name, .. } | ScriptType::Enum { name, .. } => {
            manifest.symbols().resolve(*name).map(str::to_owned)
        }
        ScriptType::Task => Some("Task".into()),
        _ => None,
    }
}

fn is_primitive_non_builder_receiver(name: &str) -> bool {
    matches!(
        name,
        "String" | "Int" | "UInt" | "Float" | "Percent" | "Bool" | "Duration" | "Task"
    )
}

fn build_manifest_invocation(
    domain: ScriptDomain,
    callable: CallableKey,
    builtin_id: BuiltinId,
    primary_sig: &FunctionSignature,
    manifest: &BuiltinManifest,
    is_statement_commit: bool,
    bundle: &mut PluginSchemaBundle,
) -> Option<InvocationSchema> {
    let meta = manifest.authoring_metadata(builtin_id);
    let effect = manifest.effect(builtin_id);

    let role = resolve_native_callable_role(&callable, meta, effect);
    let preview = meta
        .and_then(|m| m.preview.as_deref())
        .map(parse_preview_mode)
        .unwrap_or(PreviewCapability::None);

    let qualified = callable.qualified_name();
    let display_name = resolve_native_display_name(&callable, meta);
    let category = resolve_native_category(&callable, meta);
    let doc = meta.and_then(|m| m.doc.clone());
    let icon = meta.and_then(|m| m.icon.clone());

    let param_metas: &[NativeParamAuthoringMeta] = meta.map_or(&[], |m| m.parameters.as_slice());
    let mut used_sig_keys = HashSet::<SignatureKey>::new();
    let variant = build_manifest_overload_variant(
        domain,
        &callable,
        &qualified,
        role,
        preview,
        primary_sig,
        param_metas,
        doc.clone(),
        manifest,
        bundle,
        &mut used_sig_keys,
    );
    let overloads = vec![variant];

    let primary_ret = &overloads[0].return_type;
    let is_awaitable = is_type_awaitable(primary_ret, manifest);
    let builder_self_commit = callable.receiver_type.is_none()
        && (manifest
            .must_consume_types()
            .contains_key(primary_ret.as_str())
            || primary_ret.ends_with("Builder"));

    Some(InvocationSchema {
        callable,
        display_name,
        category,
        icon,
        doc,
        role,
        is_awaitable,
        is_statement_commit: is_statement_commit || builder_self_commit,
        preview,
        overloads,
        fluent_modifiers: Vec::new(),
    })
}

#[allow(clippy::too_many_arguments)]
fn build_manifest_overload_variant(
    domain: ScriptDomain,
    callable: &CallableKey,
    qualified_name: &str,
    callable_role: CallableRole,
    preview: PreviewCapability,
    sig: &FunctionSignature,
    param_metas: &[NativeParamAuthoringMeta],
    doc: Option<String>,
    manifest: &BuiltinManifest,
    bundle: &mut PluginSchemaBundle,
    used_sig_keys: &mut HashSet<SignatureKey>,
) -> InvocationVariantSchema {
    let return_type =
        resolve_manifest_type_name(&sig.result, manifest).unwrap_or_else(|| "Any".into());

    // Only trailing `ScriptType::Optional(_)` parameters after the last non-optional parameter
    // can be omitted in HKS native calls (`ParameterOmission::NativeOmission`). Earlier `Option<T>`
    // parameters (such as `UiNode::skin(track: Option<String>, fill: Option<String>, thumb: String)`)
    // accept `null` (`ValueDomain::Optional`), but are positionally required!
    let min_required = sig
        .parameters
        .iter()
        .rposition(|ty| !matches!(ty, ScriptType::Optional(_)))
        .map_or(0, |idx| idx + 1);

    let param_count = sig.parameters.len();
    let mut used_external_labels = HashSet::<String>::new();
    let mut params = Vec::with_capacity(param_count);
    let mut raw_properties = Vec::with_capacity(param_count);

    for (idx, param_ty) in sig.parameters.iter().enumerate() {
        let pmeta = param_metas.get(idx);
        let names = derive_native_param_names(callable, idx, pmeta, &mut used_external_labels);
        let type_name = format_script_type_spelling(callable, idx, param_ty, manifest);
        let (val_domain, base_subtype, expr_modes) =
            resolve_native_param_domain(domain, callable, idx, param_ty, pmeta, manifest, bundle);

        let is_final = idx + 1 == param_count;
        let omission = if idx >= min_required && matches!(param_ty, ScriptType::Optional(_)) {
            ParameterOmission::NativeOmission
        } else if let Some(default_val) = pmeta.and_then(|m| m.default_value.as_ref()) {
            if idx >= min_required {
                ParameterOmission::DefaultConst(const_value_to_property_literal(default_val))
            } else {
                ParameterOmission::Required
            }
        } else {
            ParameterOmission::Required
        };

        let is_callable_ty = matches!(
            param_ty,
            ScriptType::Callable { .. } | ScriptType::Function
        );
        let param_role = pmeta
            .and_then(|m| m.role.as_deref())
            .map(parse_callable_role);
        let is_trailing_callable = is_final
            && omission.is_required()
            && (matches!(
                param_role,
                Some(
                    CallableRole::TrailingBody
                        | CallableRole::ContentBuilder
                        | CallableRole::EventHandler
                )
            ) || (is_callable_ty
                && matches!(
                    callable_role,
                    CallableRole::TrailingBody
                        | CallableRole::ContentBuilder
                        | CallableRole::EventHandler
                )));

        let numeric = resolve_native_numeric_policy(callable, idx, &val_domain, pmeta);

        let mut prop = PropertySchema::new(names.external_label.clone(), val_domain.clone());
        prop.subtype = base_subtype;
        prop.numeric = numeric;
        prop.meta = UiMeta {
            label: names.display_label.clone(),
            section: pmeta.and_then(|m| m.group.clone()),
            tooltip: pmeta.and_then(|m| m.doc.clone()),
            placeholder: pmeta.and_then(|m| m.placeholder.clone()),
            order: (idx as i32) * 2 + 10,
            suggested_value: pmeta
                .and_then(|m| m.suggested_seed.as_ref())
                .map(const_value_to_property_literal)
                .or_else(|| resolve_native_suggested_seed(callable, idx)),
            allow_driver: !is_trailing_callable,
            expression_modes: expr_modes.clone(),
            preview,
            ..UiMeta::default()
        };

        params.push(ParamDecl {
            id: ParamId(idx as u16),
            names,
            type_name,
            domain: val_domain,
            omission,
            expression_modes: if is_trailing_callable {
                Vec::new()
            } else {
                expr_modes
            },
            is_trailing_callable,
        });
        raw_properties.push(prop);
    }

    let projections = build_native_projections(callable, &params, raw_properties);
    let sig_key = build_unique_signature_key(qualified_name, &params, &return_type, used_sig_keys);

    InvocationVariantSchema {
        signature: sig_key,
        params,
        projections,
        return_type,
        doc,
    }
}

fn build_unique_signature_key(
    qualified_name: &str,
    params: &[ParamDecl],
    return_type: &str,
    used: &mut HashSet<SignatureKey>,
) -> SignatureKey {
    let joined_params = params
        .iter()
        .map(|p| p.type_name.replace(' ', ""))
        .collect::<Vec<_>>()
        .join(",");
    let base = SignatureKey::new(format!("{qualified_name}({joined_params})"));
    if used.insert(base.clone()) {
        return base;
    }
    let with_ret = SignatureKey::new(format!(
        "{qualified_name}({joined_params})->{}",
        return_type.replace(' ', "")
    ));
    if used.insert(with_ret.clone()) {
        return with_ret;
    }
    let mut counter = 2usize;
    loop {
        let candidate = SignatureKey::new(format!("{base}#{counter}"));
        if used.insert(candidate.clone()) {
            return candidate;
        }
        counter += 1;
    }
}

fn derive_native_param_names(
    callable: &CallableKey,
    idx: usize,
    pmeta: Option<&NativeParamAuthoringMeta>,
    used_external: &mut HashSet<String>,
) -> ParamNames {
    let (mut rust_ident, mut external, mut display) = if let Some(pm) = pmeta {
        (
            pm.names.rust_ident.clone(),
            pm.names.external_label.clone(),
            normalize_display_label(&pm.names.display_label),
        )
    } else {
        let fallback = fallback_native_param_ident(callable, idx);
        let ext = hiraku_script::runtime::snake_to_camel_case(&fallback);
        let disp = normalize_display_label(&hiraku_script::runtime::ident_to_display_label(&fallback));
        (fallback, ext, disp)
    };

    if external.trim().is_empty() {
        external = format!("arg{}", idx + 1);
    }
    if rust_ident.trim().is_empty() {
        rust_ident.clone_from(&external);
    }
    if display.trim().is_empty() {
        display = normalize_display_label(&humanize_ident(&external));
    }

    // Apply exact legacy display overrides where needed (e.g. `PictureShowBuilder::size` -> `Width`/`Height`).
    if let Some(exact_display) = exact_native_display_label_override(callable, idx) {
        display = exact_display.to_owned();
    }

    if !used_external.insert(external.clone()) {
        let mut suffix = 2usize;
        loop {
            let candidate = format!("{external}{suffix}");
            if used_external.insert(candidate.clone()) {
                external = candidate;
                break;
            }
            suffix += 1;
        }
    }

    ParamNames::new(rust_ident, external, display)
}

fn fallback_native_param_ident(callable: &CallableKey, idx: usize) -> String {
    match (
        callable.module.as_deref(),
        callable.receiver_type.as_deref(),
        callable.public_name.as_str(),
        idx,
    ) {
        (_, Some(_), "time", 0) => "duration".into(),
        (_, Some(_), "easing", 0) => "easing".into(),
        (_, Some(_), "at", 0) => "position".into(),
        (_, Some(_), "scale", 0) => "scale".into(),
        (_, Some(_), "rotation", 0) => "degrees".into(),
        (_, Some(_), "dissolve", 0) => "mask".into(),
        (_, Some(_), "dissolve", 1) => "softness".into(),
        (_, Some(_), "looped", 0) => "looped".into(),
        (_, Some(_), "volume", 0) => "volume".into(),
        (_, Some(_), "channel", 0) => "channel".into(),
        (None, None, "count" | "item", 0) => "list".into(),
        (None, None, "item", 1) => "index".into(),
        _ => format!("value{}", if idx == 0 { String::new() } else { (idx + 1).to_string() }),
    }
}

fn exact_native_display_label_override(
    callable: &CallableKey,
    idx: usize,
) -> Option<&'static str> {
    match (
        callable.module.as_deref(),
        callable.receiver_type.as_deref(),
        callable.public_name.as_str(),
        idx,
    ) {
        (Some("audio"), None, "stop" | "volume", 0) => Some("Target"),
        (Some("audio"), None, "volume", 1) => Some("Volume"),
        (Some("camera") | None, None, "camera", 0) => Some("Scope"),
        (None, None, "bg" | "cg", 0) => Some("Texture"),
        (None, None, "bgm", 0) => Some("Music"),
        (None, None, "sfx", 0) => Some("SFX"),
        (None, None, "voice", 0) => Some("Voice"),
        (None, None, "movie", 0) => Some("Movie"),
        (Some("movie"), None, "stop", 0) => Some("Playback"),
        (Some("stage"), None, "open", 0) => Some("Stage"),
        (Some("playback"), None, "playGuide", 0) => Some("Voice"),
        (Some("printer"), None, "waitForReveal", 0) => Some("Count"),
        (Some("printer"), None, "speed", 0) => Some("Multiplier"),
        (Some("storage"), None, "save" | "load" | "delete" | "setSuspendSlot" | "exists" | "thumbnail" | "problem", 0) => Some("Slot"),
        (Some("profile"), None, "write_any" | "read_raw", 0) => Some("Key"),
        (Some("profile"), None, "write_any", 1) => Some("Value"),
        (None, Some("PictureShowBuilder"), "view", 0) => Some("Scope"),
        (None, Some("PictureShowBuilder"), "frame", 0) => Some("X"),
        (None, Some("PictureShowBuilder"), "frame", 1) => Some("Y"),
        (None, Some("PictureShowBuilder"), "frame", 2) => Some("Scale"),
        (None, Some("PictureShowBuilder"), "frame", 3) => Some("Rotation"),
        (None, Some("PictureShowBuilder"), "frame", 4) => Some("Layer"),
        (None, Some("PictureShowBuilder"), "size", 0) => Some("Width"),
        (None, Some("PictureShowBuilder"), "size", 1) => Some("Height"),
        (None, Some("PictureShowBuilder"), "slice", 0) => Some("Left"),
        (None, Some("PictureShowBuilder"), "slice", 1) => Some("Top"),
        (None, Some("PictureShowBuilder"), "slice", 2) => Some("Right"),
        (None, Some("PictureShowBuilder"), "slice", 3) => Some("Bottom"),
        (None, Some("PictureShowBuilder" | "PictureTransformBuilder"), "scaleAxes", 0) => Some("X"),
        (None, Some("PictureShowBuilder" | "PictureTransformBuilder"), "scaleAxes", 1) => Some("Y"),
        (None, Some("PictureHideBuilder"), "to", 0) => Some("X"),
        (None, Some("PictureHideBuilder"), "to", 1) => Some("Y"),
        (None, Some("CurtainBuilder"), "color", 0) => Some("Red"),
        (None, Some("CurtainBuilder"), "color", 1) => Some("Green"),
        (None, Some("CurtainBuilder"), "color", 2) => Some("Blue"),
        (None, Some("CameraBuilder"), "offset" | "rotation", 0) => Some("X"),
        (None, Some("CameraBuilder"), "offset" | "rotation", 1) => Some("Y"),
        (None, Some("CameraBuilder"), "offset" | "rotation", 2) => Some("Z"),
        (None, Some("CameraBuilder"), "roll", 0) => Some("Degrees"),
        (None, Some("CameraBuilder"), "viewScale", 0) => Some("Scale"),
        (None, Some("CameraBuilder"), "blur", 0) => Some("Intensity"),
        (None, Some("Easing"), "evaluate", 0) => Some("Progress"),
        (None, Some("ChoiceBuilder"), "option", 0) => Some("Label"),
        _ => None,
    }
}

fn resolve_native_param_domain(
    domain: ScriptDomain,
    callable: &CallableKey,
    idx: usize,
    param_ty: &ScriptType,
    pmeta: Option<&NativeParamAuthoringMeta>,
    manifest: &BuiltinManifest,
    bundle: &mut PluginSchemaBundle,
) -> (ValueDomain, PropertySubType, Vec<ExpressionMode>) {
    // Special known record types in Story domain (`InputPatch` and `NavigationOptions`).
    if domain == ScriptDomain::Story {
        if callable.module.as_deref() == Some("story")
            && matches!(callable.public_name.as_str(), "input" | "withInput")
            && idx == 0
        {
            return (
                ValueDomain::Struct(StructSchemaRef::from("InputPatch")),
                PropertySubType::None,
                vec![ExpressionMode::Immediate],
            );
        }
        if callable.module.as_deref() == Some("story")
            && callable.public_name == "goto"
            && idx == 1
        {
            let inner = PropertySchema::new(
                "options",
                ValueDomain::Struct(StructSchemaRef::from("NavigationOptions")),
            );
            return (
                ValueDomain::Optional(Box::new(inner)),
                PropertySubType::None,
                vec![ExpressionMode::Immediate],
            );
        }
    }

    if domain == ScriptDomain::Ui
        && callable.receiver_type.as_deref() == Some("UiNode")
        && callable.public_name == "shaderParam"
        && idx == 0
    {
        return (
            ValueDomain::Float,
            PropertySubType::None,
            vec![ExpressionMode::Immediate],
        );
    }

    // R2-P2-9: `UiNode.allowOverlay` accepts a `@module.fn` UI component reference
    // (never a String file path). Map it to `CatalogDomain::UiComponent` so the
    // inspector renders a UI component picker that serializes unquoted `@module.fn`
    // references, matching `ui.mount`/`open`/`set`/`withRole`.
    if domain == ScriptDomain::Ui
        && callable.receiver_type.as_deref() == Some("UiNode")
        && callable.public_name == "allowOverlay"
        && idx == 0
    {
        return (
            ValueDomain::String,
            PropertySubType::CatalogSymbol(CatalogDomain::UiComponent),
            vec![ExpressionMode::Immediate],
        );
    }

    let (val_domain, mut subtype, expr_modes) =
        script_type_to_value_domain(domain, param_ty, manifest, bundle);

    if let Some(pm) = pmeta {
        if let Some(sub_str) = pm.subtype.as_deref()
            && let Some(parsed) = parse_subtype_name(sub_str)
        {
            subtype = parsed;
        }
        if let Some(asset_str) = pm.asset_kind.as_deref()
            && let Some(parsed) = parse_asset_or_catalog_subtype(asset_str)
        {
            subtype = parsed;
        }
    }

    // Native scoped-catalog and asset fallbacks where `#[hks(...)]` didn't carry a full scoped query.
    match (
        callable.module.as_deref(),
        callable.receiver_type.as_deref(),
        callable.public_name.as_str(),
        idx,
    ) {
        (_, Some("ActorBuilder"), "pose", 0) => {
            subtype = PropertySubType::ScopedCatalog(ScopedCatalogQuery::CharacterPose {
                actor_source: RelativePropPath::from("../name"),
            });
        }
        (_, Some("ActorBuilder"), "motion" | "play", 0) => {
            subtype = PropertySubType::ScopedCatalog(ScopedCatalogQuery::CharacterMotion {
                actor_source: RelativePropPath::from("../name"),
            });
        }
        (_, Some("Stage"), "camera", 0) => {
            subtype = PropertySubType::ScopedCatalog(ScopedCatalogQuery::StageElement {
                stage_source: RelativePropPath::from("../path"),
                element_kind: StageElementKind::Camera,
            });
        }
        (_, Some("Stage"), "setLightColor" | "resetLightColor", 0) => {
            subtype = PropertySubType::ScopedCatalog(ScopedCatalogQuery::StageElement {
                stage_source: RelativePropPath::from("../path"),
                element_kind: StageElementKind::Light,
            });
        }
        (_, Some(_), "dissolve", 0) if matches!(subtype, PropertySubType::None) => {
            subtype = PropertySubType::AssetPath(AssetKind::Texture);
        }
        (_, Some(_), "easing", 0) if matches!(subtype, PropertySubType::None) => {
            subtype = PropertySubType::Easing;
        }
        (Some("ui"), None, "mount" | "set" | "withRole" | "open", 0 | 1)
            if matches!(param_ty, ScriptType::Callable { .. }) =>
        {
            subtype = PropertySubType::CatalogSymbol(CatalogDomain::UiComponent);
        }
        (_, Some("UiNode"), "size" | "width" | "height", _)
            if matches!(subtype, PropertySubType::Dimension(_)) =>
        {
            subtype = PropertySubType::Dimension(DimensionConstraints::size());
        }
        (_, Some("UiNode"), "minSize" | "maxSize", _)
            if matches!(subtype, PropertySubType::Dimension(_)) =>
        {
            subtype = PropertySubType::Dimension(DimensionConstraints::bounds());
        }
        (_, Some("UiNode"), "position", 0 | 1)
            if matches!(subtype, PropertySubType::Dimension(_)) =>
        {
            subtype = PropertySubType::Dimension(DimensionConstraints::position());
        }
        _ => {}
    }

    // propagate inner subtype onto `ValueDomain::Optional(inner)` when outer is Optional.
    let final_domain = match val_domain {
        ValueDomain::Optional(mut inner) => {
            if matches!(
                inner.subtype,
                PropertySubType::None | PropertySubType::Dimension(_)
            ) && !matches!(subtype, PropertySubType::None)
            {
                inner.subtype = subtype.clone();
            }
            ValueDomain::Optional(inner)
        }
        other => other,
    };

    (final_domain, subtype, expr_modes)
}

fn is_dim_script_type(ty: &ScriptType, manifest: &BuiltinManifest) -> bool {
    match ty {
        ScriptType::Named(sym) => manifest.symbols().resolve(*sym) == Some("Dim"),
        ScriptType::Union(arms) => {
            let mut has_int = false;
            let mut has_float = false;
            let mut has_length = false;
            let mut count = 0usize;
            for arm in arms {
                match arm {
                    ScriptType::Int => has_int = true,
                    ScriptType::Float => has_float = true,
                    ScriptType::Enum { name, .. } | ScriptType::Named(name)
                        if manifest.symbols().resolve(*name) == Some("Length") =>
                    {
                        has_length = true;
                    }
                    _ => return false,
                }
                count += 1;
            }
            count == 3 && has_int && has_float && has_length
        }
        _ => false,
    }
}

fn is_live_dim_script_type(ty: &ScriptType, manifest: &BuiltinManifest) -> bool {
    match ty {
        ScriptType::Named(sym) => manifest.symbols().resolve(*sym) == Some("LiveDim"),
        ScriptType::Union(arms) => {
            if let Some(inner) = unwrap_hks_bindable_type(ty) {
                return is_dim_script_type(inner, manifest);
            }
            // Flattened expansion of `Dim | (() -> Dim)` = `Int | Float | Length | (() -> Dim)`.
            let mut has_int = false;
            let mut has_float = false;
            let mut has_length = false;
            let mut has_getter = false;
            let mut count = 0usize;
            for arm in arms {
                match arm {
                    ScriptType::Int => has_int = true,
                    ScriptType::Float => has_float = true,
                    ScriptType::Enum { name, .. } | ScriptType::Named(name)
                        if manifest.symbols().resolve(*name) == Some("Length") =>
                    {
                        has_length = true;
                    }
                    ScriptType::Callable {
                        contexts,
                        receiver: None,
                        parameters,
                        result,
                    } if contexts.is_empty()
                        && parameters.is_empty()
                        && is_dim_script_type(result, manifest) =>
                    {
                        has_getter = true;
                    }
                    _ => return false,
                }
                count += 1;
            }
            count == 4 && has_int && has_float && has_length && has_getter
        }
        _ => false,
    }
}

fn script_type_to_value_domain(
    domain: ScriptDomain,
    ty: &ScriptType,
    manifest: &BuiltinManifest,
    bundle: &mut PluginSchemaBundle,
) -> (ValueDomain, PropertySubType, Vec<ExpressionMode>) {
    if is_live_dim_script_type(ty, manifest) {
        return (
            ValueDomain::Dimension,
            PropertySubType::Dimension(DimensionConstraints::size()),
            vec![
                ExpressionMode::Immediate,
                ExpressionMode::ReactiveGetter,
                ExpressionMode::ReactiveBinding,
            ],
        );
    }

    // Detect `HksBindable<T>` -> `Union([T, Callable { parameters: [], result: T }])`!
    if let Some(inner_bindable) = unwrap_hks_bindable_type(ty) {
        let (inner_dom, inner_sub, _) =
            script_type_to_value_domain(domain, inner_bindable, manifest, bundle);
        return (
            inner_dom,
            inner_sub,
            vec![
                ExpressionMode::Immediate,
                ExpressionMode::ReactiveGetter,
                ExpressionMode::ReactiveBinding,
            ],
        );
    }

    if is_dim_script_type(ty, manifest) {
        return (
            ValueDomain::Dimension,
            PropertySubType::Dimension(DimensionConstraints::size()),
            vec![ExpressionMode::Immediate],
        );
    }

    match ty {
        ScriptType::Bool => (
            ValueDomain::Bool,
            PropertySubType::None,
            vec![ExpressionMode::Immediate],
        ),
        ScriptType::Int | ScriptType::UInt => (
            ValueDomain::Int,
            PropertySubType::None,
            vec![ExpressionMode::Immediate],
        ),
        ScriptType::Float => (
            ValueDomain::Float,
            PropertySubType::None,
            vec![ExpressionMode::Immediate],
        ),
        ScriptType::Duration => (
            ValueDomain::Float,
            PropertySubType::DurationSec {
                literal_syntax: DurationSyntax::HksSuffixed,
            },
            vec![ExpressionMode::Immediate],
        ),
        ScriptType::String => (
            ValueDomain::String,
            PropertySubType::None,
            vec![ExpressionMode::Immediate],
        ),
        ScriptType::TextTemplate => (
            ValueDomain::String,
            PropertySubType::MarkupText,
            vec![ExpressionMode::Immediate],
        ),
        ScriptType::Module => (
            ValueDomain::String,
            PropertySubType::AssetPath(AssetKind::Script),
            vec![ExpressionMode::Immediate],
        ),
        ScriptType::Optional(inner) => {
            let (inner_dom, inner_sub, modes) =
                script_type_to_value_domain(domain, inner, manifest, bundle);
            let mut inner_prop = PropertySchema::new("value", inner_dom);
            inner_prop.subtype = inner_sub.clone();
            (ValueDomain::Optional(Box::new(inner_prop)), inner_sub, modes)
        }
        ScriptType::List(item_ty) => {
            let (item_dom, item_sub, modes) =
                script_type_to_value_domain(domain, item_ty, manifest, bundle);
            let mut item_prop = PropertySchema::new("item", item_dom);
            item_prop.subtype = item_sub;
            (
                ValueDomain::List {
                    item: Box::new(item_prop),
                    min_len: None,
                    max_len: None,
                },
                PropertySubType::None,
                modes,
            )
        }
        ScriptType::Map(_, val_ty) => {
            let (val_dom, val_sub, modes) =
                script_type_to_value_domain(domain, val_ty, manifest, bundle);
            let mut val_prop = PropertySchema::new("value", val_dom);
            val_prop.subtype = val_sub;
            (
                ValueDomain::Map {
                    key_subtype: PropertySubType::None,
                    value: Box::new(val_prop),
                },
                PropertySubType::None,
                modes,
            )
        }
        ScriptType::Enum { name, .. } => {
            if let Some(enum_name) = manifest.symbols().resolve(*name) {
                let enum_ref = EnumSchemaRef::from(enum_name);
                if bundle.enums.contains_key(&enum_ref) {
                    let sub = if enum_name == "Easing" {
                        PropertySubType::Easing
                    } else {
                        PropertySubType::None
                    };
                    return (
                        ValueDomain::Enum(enum_ref),
                        sub,
                        vec![ExpressionMode::Immediate],
                    );
                }
            }
            (
                ValueDomain::String,
                PropertySubType::None,
                vec![ExpressionMode::Immediate],
            )
        }
        ScriptType::Named(sym) => {
            if let Some(foreign) = manifest.foreign_nominal(*sym) {
                return script_type_to_value_domain(domain, foreign, manifest, bundle);
            }
            if let Some(name) = manifest.symbols().resolve(*sym) {
                let enum_ref = EnumSchemaRef::from(name);
                if bundle.enums.contains_key(&enum_ref) {
                    let sub = if name == "Easing" {
                        PropertySubType::Easing
                    } else {
                        PropertySubType::None
                    };
                    return (
                        ValueDomain::Enum(enum_ref),
                        sub,
                        vec![ExpressionMode::Immediate],
                    );
                }
                let struct_ref = StructSchemaRef::from(name);
                if bundle.structs.contains_key(&struct_ref) {
                    return (
                        ValueDomain::Struct(struct_ref),
                        PropertySubType::None,
                        vec![ExpressionMode::Immediate],
                    );
                }
            }
            (
                ValueDomain::String,
                PropertySubType::None,
                vec![ExpressionMode::Immediate],
            )
        }
        ScriptType::Struct { name, fields, .. } => {
            if let Some(struct_name) = manifest.symbols().resolve(*name) {
                let struct_ref = ensure_manifest_struct_registered(
                    domain,
                    struct_name,
                    fields,
                    RecordSemantics::Complete,
                    manifest,
                    bundle,
                );
                return (
                    ValueDomain::Struct(struct_ref),
                    PropertySubType::None,
                    vec![ExpressionMode::Immediate],
                );
            }
            (
                ValueDomain::String,
                PropertySubType::None,
                vec![ExpressionMode::Immediate],
            )
        }
        ScriptType::Record(fields) | ScriptType::PartialRecord(fields) => {
            let is_partial = matches!(ty, ScriptType::PartialRecord(_));
            let synth_name = synthesize_record_schema_name(fields);
            let semantics = if is_partial {
                RecordSemantics::SparseMerge
            } else {
                RecordSemantics::Complete
            };
            let struct_ref = ensure_manifest_struct_registered(
                domain,
                &synth_name,
                fields,
                semantics,
                manifest,
                bundle,
            );
            (
                ValueDomain::Struct(struct_ref),
                PropertySubType::None,
                vec![ExpressionMode::Immediate],
            )
        }
        ScriptType::Union(arms) => {
            let non_unit: Vec<&ScriptType> = arms
                .iter()
                .filter(|arm| !matches!(arm, ScriptType::Unit))
                .collect();
            if non_unit.len() >= 2 {
                let mut members = Vec::with_capacity(non_unit.len());
                let mut used_ids = HashSet::new();
                for (i, arm) in non_unit.into_iter().enumerate() {
                    let (arm_dom, arm_sub, modes) =
                        script_type_to_value_domain(domain, arm, manifest, bundle);
                    let raw_name = resolve_manifest_type_name(arm, manifest)
                        .unwrap_or_else(|| format!("branch{}", i + 1));
                    let mut member_id = hiraku_script::runtime::snake_to_camel_case(&raw_name);
                    if member_id.is_empty() || !used_ids.insert(member_id.clone()) {
                        member_id = format!("member{}", i + 1);
                        used_ids.insert(member_id.clone());
                    }
                    let label = humanize_ident(&raw_name);
                    let mut prop = PropertySchema::new(member_id.clone(), arm_dom);
                    prop.subtype = arm_sub;
                    prop.meta.label.clone_from(&label);
                    prop.meta.allow_driver = true;
                    prop.meta.expression_modes = modes;
                    members.push(UnionMemberSchema {
                        member_id,
                        label,
                        schema: prop,
                    });
                }
                return (
                    ValueDomain::Union { members },
                    PropertySubType::None,
                    vec![ExpressionMode::Immediate],
                );
            }
            (
                ValueDomain::String,
                PropertySubType::None,
                vec![ExpressionMode::Immediate],
            )
        }
        ScriptType::TupleOf(items) if (2..=4).contains(&items.len()) => {
            let scalar = if items.iter().all(|t| matches!(t, ScriptType::UInt)) {
                Some(ScalarKind::UInt)
            } else if items.iter().all(|t| matches!(t, ScriptType::Int)) {
                Some(ScalarKind::Int)
            } else if items.iter().all(|t| matches!(t, ScriptType::Float)) {
                Some(ScalarKind::Float)
            } else {
                None
            };
            if let Some(scalar) = scalar {
                return (
                    ValueDomain::VecN {
                        dim: items.len() as u8,
                        scalar,
                    },
                    PropertySubType::None,
                    vec![ExpressionMode::Immediate],
                );
            }
            (
                ValueDomain::String,
                PropertySubType::None,
                vec![ExpressionMode::Immediate],
            )
        }
        _ => (
            ValueDomain::String,
            PropertySubType::None,
            vec![ExpressionMode::Immediate],
        ),
    }
}

fn unwrap_hks_bindable_type(ty: &ScriptType) -> Option<&ScriptType> {
    let ScriptType::Union(members) = ty else {
        return None;
    };
    if members.len() != 2 {
        return None;
    }
    match (&members[0], &members[1]) {
        (
            val,
            ScriptType::Callable {
                contexts,
                receiver: None,
                parameters,
                result,
            },
        ) if contexts.is_empty() && parameters.is_empty() && result.as_ref() == val => Some(val),
        _ => None,
    }
}

fn synthesize_record_schema_name(fields: &BTreeMap<String, ScriptType>) -> String {
    if fields.is_empty() {
        return "EmptyRecord".into();
    }
    let parts: Vec<String> = fields
        .keys()
        .take(3)
        .map(|k| {
            let mut chars = k.chars();
            match chars.next() {
                Some(c) => format!("{}{}", c.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect();
    format!("Record{}{}", parts.join(""), fields.len())
}

fn ensure_manifest_struct_registered(
    domain: ScriptDomain,
    struct_name: &str,
    fields: &BTreeMap<String, ScriptType>,
    semantics: RecordSemantics,
    manifest: &BuiltinManifest,
    bundle: &mut PluginSchemaBundle,
) -> StructSchemaRef {
    let id = StructSchemaRef::from(struct_name);
    if bundle.structs.contains_key(&id) {
        return id;
    }
    // Insert placeholder first to break any potential recursive struct cycles cleanly.
    bundle.structs.insert(
        id.clone(),
        StructSchema {
            id: id.clone(),
            public_name: struct_name.to_owned(),
            domain,
            module: None,
            doc: None,
            semantics,
            empty_container_policy: EmptyContainerPolicy::Preserve,
            fields: Vec::new(),
        },
    );
    let mut converted_fields = Vec::with_capacity(fields.len());
    for (idx, (fname, fty)) in fields.iter().enumerate() {
        let is_opt = matches!(fty, ScriptType::Optional(_));
        let (fdom, fsub, modes) = script_type_to_value_domain(domain, fty, manifest, bundle);
        let mut prop = PropertySchema::new(fname.clone(), fdom);
        prop.subtype = fsub;
        prop.meta = UiMeta {
            label: normalize_display_label(&humanize_ident(fname)),
            order: (idx as i32) * 2 + 10,
            allow_driver: true,
            expression_modes: modes,
            ..UiMeta::default()
        };
        converted_fields.push(StructFieldSchema {
            name: fname.clone(),
            property: prop,
            required: !is_opt && matches!(semantics, RecordSemantics::Complete),
            default_const: None,
        });
    }
    if let Some(entry) = bundle.structs.get_mut(&id) {
        entry.fields = converted_fields;
    }
    id
}

// ---------------------------------------------------------------------------
// Exact Engine Native Numeric Policies & Composite Projections (Astra §2.2 & §4.6)
// ---------------------------------------------------------------------------

fn resolve_native_numeric_policy(
    callable: &CallableKey,
    idx: usize,
    domain: &ValueDomain,
    pmeta: Option<&NativeParamAuthoringMeta>,
) -> Option<NumericPolicy> {
    let is_int = domain.is_integer_only()
        || matches!(domain, ValueDomain::Optional(inner) if inner.domain.is_integer_only());

    // First convert any explicit `#[hks(range(...))]` from `NativeParamAuthoringMeta`.
    let mut range_from_meta = pmeta.and_then(|pm| pm.range.as_ref()).map(|rm| {
        let min = rm.min.get();
        let max = rm.max.get();
        let default_step = if is_int { 1.0 } else { 0.01 };
        let raw_step = rm.step.map_or(default_step, |s| s.get());
        let step = if is_int {
            raw_step.round().max(1.0)
        } else if raw_step > 0.0 && raw_step.is_finite() {
            raw_step
        } else {
            0.01
        };
        let precision = if is_int {
            Some(0)
        } else {
            rm.decimals
        };
        let unit = rm
            .unit
            .as_deref()
            .map(parse_property_unit)
            .unwrap_or_default();
        NumericRange {
            soft_min: rm.soft_min.map(|v| v.get()).or(Some(min)),
            soft_max: rm.soft_max.map(|v| v.get()).or(Some(max)),
            hard_min: Some(min),
            hard_max: Some(max),
            step,
            precision,
            unit,
        }
    });

    // Authoritative host `runtime_contract`s (and fallback authoring ranges where `#[hks(range)]`
    // could not be attached directly, e.g. `ScriptDuration` or builder methods in `builders.rs`).
    let exact_contract = lookup_native_runtime_contract(callable, idx, &mut range_from_meta);

    match (range_from_meta, exact_contract) {
        (Some(authoring), Some(contract)) => Some(NumericPolicy::with_contract(authoring, contract)),
        (Some(authoring), None) => Some(NumericPolicy::authoring_only(authoring)),
        (None, _) => None,
    }
}

fn lookup_native_runtime_contract(
    callable: &CallableKey,
    idx: usize,
    authoring_slot: &mut Option<NumericRange>,
) -> Option<NumericContract> {
    let set_fallback = |slot: &mut Option<NumericRange>, range: NumericRange| {
        if slot.is_none() {
            *slot = Some(range);
        }
    };
    let min_only = |min: f64| NumericContract {
        min: Some(min),
        max: None,
        allow_nan: false,
    };
    let min_pos = 0.0001_f64;

    match (
        callable.domain,
        callable.module.as_deref(),
        callable.receiver_type.as_deref(),
        callable.public_name.as_str(),
        idx,
    ) {
        // --- Audio gain / volume: real runtime contract `0.0..=1.0` (`sound.rs` & `ui_vm/audio.rs`) ---
        (
            _,
            _,
            Some(
                "MusicBuilder"
                | "SfxBuilder"
                | "NamedSfxBuilder"
                | "VoiceBuilder"
                | "UiSfxBuilder"
                | "UiNamedSfxBuilder",
            ),
            "volume",
            0,
        )
        | (_, Some("audio"), None, "volume", 1)
        | (ScriptDomain::Ui, None, None, "sfx", 1)
        | (ScriptDomain::Ui, Some("audio"), None, "playVoice" | "playBgm", 1)
        | (
            ScriptDomain::Ui,
            Some("audio"),
            None,
            "setBgmVolume" | "setVoiceVolume" | "setSfxVolume",
            0,
        ) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(0.0),
                    soft_max: Some(1.0),
                    hard_min: Some(0.0),
                    hard_max: Some(1.0),
                    step: 0.01,
                    precision: Some(2),
                    unit: PropertyUnit::None,
                },
            );
            Some(NumericContract::bounded(0.0, 1.0))
        }

        // `NamedSfxBuilder::voices` / `UiNamedSfxBuilder::voices`: `1..=255` (`NonZeroU8`)
        (_, _, Some("NamedSfxBuilder" | "UiNamedSfxBuilder"), "voices", 0) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(1.0),
                    soft_max: Some(16.0),
                    hard_min: Some(1.0),
                    hard_max: Some(255.0),
                    step: 1.0,
                    precision: Some(0),
                    unit: PropertyUnit::None,
                },
            );
            Some(NumericContract::bounded(1.0, 255.0))
        }

        // --- `ActorBuilder` (`actor_patch.rs`) ---
        (_, _, Some("ActorBuilder"), "tint", 0..=3)
        | (_, _, Some("ActorBuilder"), "colorGrade", 0..=3)
        | (_, _, Some("PictureShowBuilder"), "tint", 0..=3)
        | (_, Some("scene"), None, "tintPicture", 1..=4)
        | (_, _, Some("CurtainBuilder"), "color", 0..=2) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(0.0),
                    soft_max: Some(255.0),
                    hard_min: Some(0.0),
                    hard_max: Some(255.0),
                    step: 1.0,
                    precision: Some(0),
                    unit: PropertyUnit::None,
                },
            );
            Some(NumericContract::bounded(0.0, 255.0))
        }
        (_, _, Some("ActorBuilder"), "colorGrade", 4 | 5) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(-1.0),
                    soft_max: Some(1.0),
                    hard_min: Some(-1.0),
                    hard_max: Some(1.0),
                    step: 0.01,
                    precision: Some(2),
                    unit: PropertyUnit::None,
                },
            );
            Some(NumericContract::bounded(-1.0, 1.0))
        }
        (_, _, Some("ActorBuilder"), "depth", 0) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(0.0),
                    soft_max: Some(29.0),
                    hard_min: Some(0.0),
                    hard_max: Some(29.0),
                    step: 0.1,
                    precision: Some(1),
                    unit: PropertyUnit::None,
                },
            );
            Some(NumericContract::bounded(0.0, 29.0))
        }
        (_, _, Some("ActorBuilder"), "blur", 0) => {
            // `actor_patch.rs`: runtime accepts finite `>= 0.0`, authoring hard is `0.0..=128.0`!
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(0.0),
                    soft_max: Some(32.0),
                    hard_min: Some(0.0),
                    hard_max: Some(128.0),
                    step: 0.5,
                    precision: Some(1),
                    unit: PropertyUnit::Pixels,
                },
            );
            Some(min_only(0.0))
        }
        (_, _, Some("ActorBuilder"), "scale", 0) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(0.1),
                    soft_max: Some(4.0),
                    hard_min: Some(0.001),
                    hard_max: Some(100.0),
                    step: 0.01,
                    precision: Some(2),
                    unit: PropertyUnit::Multiplier,
                },
            );
            Some(min_only(min_pos))
        }
        (
            _,
            _,
            Some("ActorBuilder" | "PictureShowBuilder" | "CompositionRevealBuilder" | "CurtainBuilder"),
            "dissolve",
            1,
        ) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(0.0),
                    soft_max: Some(1.0),
                    hard_min: Some(0.0),
                    hard_max: Some(1.0),
                    step: 0.01,
                    precision: Some(2),
                    unit: PropertyUnit::None,
                },
            );
            Some(NumericContract::bounded(0.0, 1.0))
        }

        // --- Spatial Stage (`spatial_stage.rs`) ---
        (_, _, Some("Stage"), "setLightColor", 1..=3) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(0.0),
                    soft_max: Some(1.0),
                    hard_min: Some(0.0),
                    hard_max: Some(1.0),
                    step: 0.01,
                    precision: Some(2),
                    unit: PropertyUnit::None,
                },
            );
            Some(NumericContract::bounded(0.0, 1.0))
        }
        (_, _, Some("StageShakeBuilder"), "frequency", 0) => {
            Some(NumericContract::bounded(1.0, f64::from(u32::MAX)))
        }
        (_, _, Some("StageShakeBuilder"), "damping", 0) => Some(min_only(0.0)),

        // --- Scene Visuals & PostProcess (`scene_visuals.rs`, `post_process.rs`) ---
        (_, Some("scene"), None, "curtain", 0)
        | (_, _, Some("ShaderEffect"), "strength", 0)
        | (_, Some("scene"), None, "pivotPicture", 1 | 2) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(0.0),
                    soft_max: Some(1.0),
                    hard_min: Some(0.0),
                    hard_max: Some(1.0),
                    step: 0.01,
                    precision: Some(2),
                    unit: PropertyUnit::None,
                },
            );
            Some(NumericContract::bounded(0.0, 1.0))
        }
        (_, Some("scene"), None, "blurPicture", 1)
        | (_, _, Some("PictureShowBuilder" | "PostProcess"), "blur", 0) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(0.0),
                    soft_max: Some(32.0),
                    hard_min: Some(0.0),
                    hard_max: Some(128.0),
                    step: 0.5,
                    precision: Some(1),
                    unit: PropertyUnit::Pixels,
                },
            );
            Some(NumericContract::bounded(0.0, 128.0))
        }
        (_, _, Some("PostProcess"), "exposure", 0) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(-4.0),
                    soft_max: Some(4.0),
                    hard_min: Some(-16.0),
                    hard_max: Some(16.0),
                    step: 0.05,
                    precision: Some(2),
                    unit: PropertyUnit::Stops,
                },
            );
            Some(NumericContract::bounded(-16.0, 16.0))
        }
        (_, _, Some("PostProcess"), "saturation", 0) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(0.0),
                    soft_max: Some(2.0),
                    hard_min: Some(0.0),
                    hard_max: Some(8.0),
                    step: 0.02,
                    precision: Some(2),
                    unit: PropertyUnit::Multiplier,
                },
            );
            Some(NumericContract::bounded(0.0, 8.0))
        }
        (_, _, Some("PostProcess" | "PictureShowBuilder"), "grayscaleGamma", 0..=2) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(0.2),
                    soft_max: Some(4.0),
                    hard_min: Some(0.01),
                    hard_max: Some(16.0),
                    step: 0.05,
                    precision: Some(2),
                    unit: PropertyUnit::None,
                },
            );
            Some(NumericContract::bounded(min_pos, 16.0))
        }
        (_, _, Some("PictureShowBuilder"), "size", 0 | 1) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(1.0),
                    soft_max: Some(4_096.0),
                    hard_min: Some(1.0),
                    hard_max: Some(100_000.0),
                    step: 1.0,
                    precision: Some(1),
                    unit: PropertyUnit::Pixels,
                },
            );
            Some(NumericContract::bounded(min_pos, 100_000.0))
        }
        (_, Some("scene"), None, "noisePicture", 1 | 2) => {
            Some(NumericContract::bounded(1.0, 16_384.0))
        }
        (_, Some("scene"), None, "shake" | "startShake", 0 | 1) => Some(min_only(0.0)),
        (_, Some("scene"), None, "shake" | "startShake", 2) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(16.0),
                    soft_max: Some(500.0),
                    hard_min: Some(1.0),
                    hard_max: Some(60_000.0),
                    step: 10.0,
                    precision: Some(0),
                    unit: PropertyUnit::Milliseconds,
                },
            );
            Some(NumericContract::bounded(1.0, 60_000.0))
        }

        // --- Builder `.time(Duration)` in milliseconds (`0..=3_600_000` ms = `0..=3600s`) ---
        (ScriptDomain::Story, _, Some(rx), "time", 0) => {
            let max_ms = if rx.starts_with("Countdown") {
                86_400_000.0
            } else {
                3_600_000.0
            };
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(0.0),
                    soft_max: Some(5_000.0),
                    hard_min: Some(0.0),
                    hard_max: Some(max_ms),
                    step: 50.0,
                    precision: Some(0),
                    unit: PropertyUnit::Milliseconds,
                },
            );
            Some(NumericContract::bounded(0.0, max_ms))
        }

        // --- UI `UiNode` modifiers (`ui_vm/registration.rs`) ---
        (
            ScriptDomain::Ui,
            _,
            Some("UiNode"),
            "surface" | "hoveredSurface" | "color" | "overlay" | "tint",
            0..=3,
        )
        | (ScriptDomain::Ui, _, Some("UiNode"), "opacity" | "textAlign", 0) => {
            Some(NumericContract::bounded(0.0, 1.0))
        }
        (ScriptDomain::Ui, _, Some("UiNode"), "hoverBrightness", 0) => {
            Some(NumericContract::bounded(0.0, 4.0))
        }
        (ScriptDomain::Ui, _, Some("UiNode"), "gap" | "padding" | "fontSize" | "width", 0) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(0.0),
                    soft_max: Some(128.0),
                    hard_min: Some(0.0),
                    hard_max: Some(10_000.0),
                    step: 1.0,
                    precision: Some(1),
                    unit: PropertyUnit::Pixels,
                },
            );
            Some(min_only(0.0))
        }
        (ScriptDomain::Ui, _, Some("UiNode"), "lineHeight", 0) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(0.8),
                    soft_max: Some(2.5),
                    hard_min: Some(0.1),
                    hard_max: Some(10.0),
                    step: 0.05,
                    precision: Some(2),
                    unit: PropertyUnit::Multiplier,
                },
            );
            Some(min_only(min_pos))
        }
        (ScriptDomain::Ui, _, Some("UiNode"), "hoverScale" | "pressScale", 0) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(0.5),
                    soft_max: Some(2.0),
                    hard_min: Some(0.01),
                    hard_max: Some(10.0),
                    step: 0.01,
                    precision: Some(2),
                    unit: PropertyUnit::Multiplier,
                },
            );
            Some(min_only(min_pos))
        }
        (ScriptDomain::Ui, _, Some("UiNode"), "scrollSpeed", 0) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(1.0),
                    soft_max: Some(240.0),
                    hard_min: Some(0.1),
                    hard_max: Some(10_000.0),
                    step: 1.0,
                    precision: Some(1),
                    unit: PropertyUnit::Pixels,
                },
            );
            Some(min_only(min_pos))
        }
        (ScriptDomain::Ui, _, Some("UiNode"), "underlineImage", 1) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(1.0),
                    soft_max: Some(32.0),
                    hard_min: Some(0.1),
                    hard_max: Some(512.0),
                    step: 0.5,
                    precision: Some(1),
                    unit: PropertyUnit::Pixels,
                },
            );
            Some(min_only(min_pos))
        }
        (ScriptDomain::Ui, _, Some("UiNode"), "underlineImage", 2) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(-32.0),
                    soft_max: Some(32.0),
                    hard_min: Some(-1024.0),
                    hard_max: Some(1024.0),
                    step: 0.5,
                    precision: Some(1),
                    unit: PropertyUnit::Pixels,
                },
            );
            None
        }
        (ScriptDomain::Ui, _, Some("UiNode"), "hoverOffset", 0..=1) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(-64.0),
                    soft_max: Some(64.0),
                    hard_min: Some(-10_000.0),
                    hard_max: Some(10_000.0),
                    step: 1.0,
                    precision: Some(1),
                    unit: PropertyUnit::Pixels,
                },
            );
            None
        }
        (ScriptDomain::Ui, _, Some("UiNode"), "rotation", 0) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(-180.0),
                    soft_max: Some(180.0),
                    hard_min: Some(-3600.0),
                    hard_max: Some(3600.0),
                    step: 1.0,
                    precision: Some(1),
                    unit: PropertyUnit::Degrees,
                },
            );
            None
        }
        (ScriptDomain::Ui, _, Some("UiNode"), "overlayOrder", 0) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(-32.0),
                    soft_max: Some(128.0),
                    hard_min: Some(-10_000.0),
                    hard_max: Some(10_000.0),
                    step: 1.0,
                    precision: Some(0),
                    unit: PropertyUnit::None,
                },
            );
            None
        }
        (ScriptDomain::Ui, _, Some("UiNode"), "reveal", 0) => {
            set_fallback(
                authoring_slot,
                NumericRange {
                    soft_min: Some(0.0),
                    soft_max: Some(256.0),
                    hard_min: Some(0.0),
                    hard_max: Some(1_000_000.0),
                    step: 1.0,
                    precision: Some(0),
                    unit: PropertyUnit::None,
                },
            );
            Some(NumericContract::bounded(0.0, f64::from(u32::MAX)))
        }

        _ => None,
    }
}

fn resolve_native_suggested_seed(
    callable: &CallableKey,
    param_idx: usize,
) -> Option<PropertyLiteral> {
    if callable.domain != ScriptDomain::Ui || callable.receiver_type.as_deref() != Some("UiNode") {
        return None;
    }
    match (callable.public_name.as_str(), param_idx) {
        ("position", 0 | 1) => Some(PropertyLiteral::dim_px(0.0)),
        ("position", 2) => Some(PropertyLiteral::unit_enum("topLeft")),
        ("size", 0) => Some(PropertyLiteral::dim_px(320.0)),
        ("size", 1) => Some(PropertyLiteral::dim_px(80.0)),
        ("width", 0) => Some(PropertyLiteral::dim_px(320.0)),
        ("height", 0) => Some(PropertyLiteral::dim_px(80.0)),
        ("minSize" | "maxSize", 0) => Some(PropertyLiteral::dim_px(200.0)),
        ("minSize" | "maxSize", 1) => Some(PropertyLiteral::dim_px(48.0)),
        ("aspectRatio", 0) => Some(PropertyLiteral::float(1.0)),
        ("weight", 0) => Some(PropertyLiteral::float(1.0)),
        ("align" | "alignSelf", 0) => Some(PropertyLiteral::unit_enum("center")),
        ("justify", 0) => Some(PropertyLiteral::unit_enum("start")),
        ("contentAlign" | "place", 0) => Some(PropertyLiteral::unit_enum("center")),
        ("offset", 0 | 1) => Some(PropertyLiteral::float(0.0)),
        ("zIndex", 0) => Some(PropertyLiteral::int(0)),
        ("contentFit", 0) => Some(PropertyLiteral::unit_enum("contain")),
        ("viewport", 0) => Some(PropertyLiteral::unit_enum("output")),
        ("border", 0) => Some(PropertyLiteral::float(1.0)),
        ("radius", 0) => Some(PropertyLiteral::float(8.0)),
        ("rotation", 0) => Some(PropertyLiteral::float(0.0)),
        ("range", 0) => Some(PropertyLiteral::float(0.0)),
        ("range", 1) => Some(PropertyLiteral::float(1.0)),
        ("scrollSpeed", 0) => Some(PropertyLiteral::float(48.0)),
        ("initialScroll", 0) => Some(PropertyLiteral::unit_enum("start")),
        ("dragScroll", 0) => Some(PropertyLiteral::bool(true)),
        ("skin", 0) => Some(PropertyLiteral::string("ui/track")),
        ("skin", 1) => Some(PropertyLiteral::string("ui/fill")),
        ("skin", 2) => Some(PropertyLiteral::string("ui/thumb")),
        ("backgroundImage", 0) => Some(PropertyLiteral::string("bg/placeholder")),
        ("buttonImage", 0) => Some(PropertyLiteral::string("ui/button")),
        ("hoveredButtonImage", 0) => Some(PropertyLiteral::string("ui/button_hover")),
        ("hoverScale", 0) => Some(PropertyLiteral::float(1.04)),
        ("hoverOffset", 0) => Some(PropertyLiteral::float(0.0)),
        ("hoverOffset", 1) => Some(PropertyLiteral::float(-4.0)),
        ("pressScale", 0) => Some(PropertyLiteral::float(0.96)),
        ("underlineImage", 0) => Some(PropertyLiteral::string("ui/underline")),
        ("underlineImage", 1) => Some(PropertyLiteral::float(4.0)),
        ("underlineImage", 2) => Some(PropertyLiteral::float(2.0)),
        ("blend", 0) => Some(PropertyLiteral::string("alpha")),
        ("alphaBlend", 0) => Some(PropertyLiteral::string("inherit")),
        ("shader", 0) => Some(PropertyLiteral::string("shaders/effect.wgsl")),
        ("shaderParam", 0) => Some(PropertyLiteral::float(0.0)),
        ("fontFamily", 0) => Some(PropertyLiteral::string("default")),
        ("textShadow", 0) => Some(PropertyLiteral::bool(true)),
        ("reveal", 0) => Some(PropertyLiteral::int(0)),
        ("placeholder", 0) => Some(PropertyLiteral::string("Enter text...")),
        ("visible" | "enabled" | "hoveredWhenDisabled", 0) => Some(PropertyLiteral::bool(true)),
        ("pauseScene" | "pauseTimers", 0) => Some(PropertyLiteral::bool(true)),
        ("allowOverlay", 0) => Some(PropertyLiteral::string("@ui.overlay.view")),
        ("overlayOrder", 0) => Some(PropertyLiteral::int(10)),
        ("time", 0) => Some(PropertyLiteral::Number(NumericLiteral::DurationMs(300.0))),
        ("easing", 0) => Some(PropertyLiteral::unit_enum("easeOut")),
        ("transition" | "contentTransition", 0) => Some(PropertyLiteral::unit_enum("fade")),
        ("track", 0) => Some(PropertyLiteral::string("ui/anim.hson")),
        ("track", 1) => Some(PropertyLiteral::string("main")),
        _ => None,
    }
}

fn build_native_projections(
    callable: &CallableKey,
    params: &[ParamDecl],
    raw_props: Vec<PropertySchema>,
) -> Vec<ProjectedProperty> {
    // 1) `story.input` & `story.withInput`: `RecordExpand` on `ParamId(0)` -> `"InputPatch"`!
    if callable.domain == ScriptDomain::Story
        && callable.module.as_deref() == Some("story")
        && matches!(callable.public_name.as_str(), "input" | "withInput")
        && !params.is_empty()
    {
        let mut patch_prop = PropertySchema::new(
            "patch",
            ValueDomain::Struct(StructSchemaRef::from("InputPatch")),
        );
        patch_prop.empty_container_policy = EmptyContainerPolicy::Preserve;
        patch_prop.meta = UiMeta {
            label: "Input Patch".into(),
            allow_driver: true,
            expression_modes: vec![ExpressionMode::Immediate],
            ..UiMeta::default()
        };
        return vec![ProjectedProperty::new(
            ArgProjection::record_expand(ParamId(0), "InputPatch"),
            patch_prop,
        )];
    }

    // 2) Known multi-channel Color & Vector native signatures (§4.6 P0).
    if let Some(custom) = try_build_composite_native_projections(callable, params, &raw_props) {
        return custom;
    }

    // 3) Default 1:1 `ArgProjection::Single` for every non-trailing-callable parameter.
    params
        .iter()
        .zip(raw_props)
        .filter(|(param, _)| !param.is_trailing_callable)
        .map(|(param, prop)| ProjectedProperty::new(ArgProjection::single(param.id), prop))
        .collect()
}

fn try_build_composite_native_projections(
    callable: &CallableKey,
    params: &[ParamDecl],
    raw_props: &[PropertySchema],
) -> Option<Vec<ProjectedProperty>> {
    let make_color_proj = |id: &str,
                           label: &str,
                           start: u16,
                           seeds: &[(&str, f64)],
                           linear: bool,
                           encoding: ColorEncoding,
                           policy: Option<NumericPolicy>| {
        let alpha = seeds.len() == 4;
        let mut prop = PropertySchema::new(id, ValueDomain::Color);
        prop.subtype = if linear {
            PropertySubType::ColorLinear {
                alpha,
                hdr: false,
                encoding,
            }
        } else {
            PropertySubType::ColorSrgb { alpha, encoding }
        };
        prop.numeric = policy;
        prop.meta = UiMeta {
            label: label.to_owned(),
            allow_driver: true,
            expression_modes: vec![ExpressionMode::Immediate],
            ..UiMeta::default()
        };
        let channels: Vec<ChannelProjection> = seeds
            .iter()
            .copied()
            .enumerate()
            .map(|(offset, (ch_lbl, fallback_seed))| {
                let pid = ParamId(start.saturating_add(offset as u16));
                let raw_p = raw_props.get(pid.index());
                let seed = raw_p
                    .and_then(|p| p.meta.suggested_value.as_ref())
                    .and_then(PropertyLiteral::as_number)
                    .map_or(fallback_seed, NumericLiteral::to_lossy_f64);
                ChannelProjection::new(ch_lbl, pid, seed)
                    .with_numeric(raw_p.and_then(|p| p.numeric))
            })
            .collect();
        ProjectedProperty::new(ArgProjection::Composite { channels }, prop)
    };

    let make_vec_proj = |id: &str,
                         label: &str,
                         start: u16,
                         seeds: &[(&str, f64)],
                         scalar: ScalarKind,
                         subtype: PropertySubType,
                         policy: Option<NumericPolicy>| {
        let mut prop = PropertySchema::new(
            id,
            ValueDomain::VecN {
                dim: seeds.len() as u8,
                scalar,
            },
        );
        prop.subtype = subtype;
        prop.numeric = policy;
        prop.meta = UiMeta {
            label: label.to_owned(),
            allow_driver: true,
            expression_modes: vec![ExpressionMode::Immediate],
            ..UiMeta::default()
        };
        let channels: Vec<ChannelProjection> = seeds
            .iter()
            .copied()
            .enumerate()
            .map(|(offset, (ch_lbl, fallback_seed))| {
                let pid = ParamId(start.saturating_add(offset as u16));
                let raw_p = raw_props.get(pid.index());
                let seed = raw_p
                    .and_then(|p| p.meta.suggested_value.as_ref())
                    .and_then(PropertyLiteral::as_number)
                    .map_or(fallback_seed, NumericLiteral::to_lossy_f64);
                ChannelProjection::new(ch_lbl, pid, seed)
                    .with_numeric(raw_p.and_then(|p| p.numeric))
            })
            .collect();
        ProjectedProperty::new(ArgProjection::Composite { channels }, prop)
    };

    match (
        callable.domain,
        callable.module.as_deref(),
        callable.receiver_type.as_deref(),
        callable.public_name.as_str(),
        params.len(),
    ) {
        // `ActorBuilder::tint(r, g, b, a)` & `PictureShowBuilder::tint(r, g, b, a)` (0..=255)
        (_, _, Some("ActorBuilder" | "PictureShowBuilder"), "tint", 4) => Some(vec![
            make_color_proj(
                "tint",
                "Tint",
                0,
                &[("R", 255.0), ("G", 255.0), ("B", 255.0), ("A", 255.0)],
                false,
                ColorEncoding::Byte255,
                raw_props[0].numeric,
            ),
        ]),
        // `ActorBuilder::colorGrade(r, g, b, a, brightness, contrast)`
        (_, _, Some("ActorBuilder"), "colorGrade", 6) => Some(vec![
            make_color_proj(
                "tint",
                "Tint",
                0,
                &[("R", 255.0), ("G", 255.0), ("B", 255.0), ("A", 255.0)],
                false,
                ColorEncoding::Byte255,
                raw_props[0].numeric,
            ),
            ProjectedProperty::new(ArgProjection::single(ParamId(4)), raw_props[4].clone()),
            ProjectedProperty::new(ArgProjection::single(ParamId(5)), raw_props[5].clone()),
        ]),
        // `scene.tintPicture(id, r, g, b, a)`
        (_, Some("scene"), None, "tintPicture", 5) => Some(vec![
            ProjectedProperty::new(ArgProjection::single(ParamId(0)), raw_props[0].clone()),
            make_color_proj(
                "tint",
                "Tint",
                1,
                &[("R", 255.0), ("G", 255.0), ("B", 255.0), ("A", 255.0)],
                false,
                ColorEncoding::Byte255,
                raw_props[1].numeric,
            ),
        ]),
        // `CurtainBuilder::color(r, g, b)`
        (_, _, Some("CurtainBuilder"), "color", 3) => Some(vec![make_color_proj(
            "color",
            "Color",
            0,
            &[("R", 0.0), ("G", 0.0), ("B", 0.0)],
            false,
            ColorEncoding::Byte255,
            raw_props[0].numeric,
        )]),
        // `Stage::setLightColor(light, r, g, b)` (`0.0..=1.0` linear RGB)
        (_, _, Some("Stage"), "setLightColor", 4) => Some(vec![
            ProjectedProperty::new(ArgProjection::single(ParamId(0)), raw_props[0].clone()),
            make_color_proj(
                "color",
                "Light Color",
                1,
                &[("R", 1.0), ("G", 1.0), ("B", 1.0)],
                true,
                ColorEncoding::Float01,
                raw_props[1].numeric,
            ),
        ]),
        // `UiNode::border(width, r, g, b, a)` (`width` px + RGBA `0.0..=1.0`)
        (ScriptDomain::Ui, _, Some("UiNode"), "border", 5) => Some(vec![
            ProjectedProperty::new(ArgProjection::single(ParamId(0)), raw_props[0].clone()),
            make_color_proj(
                "color",
                "Border Color",
                1,
                &[("R", 1.0), ("G", 1.0), ("B", 1.0), ("A", 1.0)],
                false,
                ColorEncoding::Float01,
                raw_props[1].numeric,
            ),
        ]),
        // `UiNode::{surface, hoveredSurface, color, overlay, tint}(r, g, b, a)` (`0.0..=1.0`)
        (
            ScriptDomain::Ui,
            _,
            Some("UiNode"),
            method @ ("surface" | "hoveredSurface" | "color" | "overlay" | "tint"),
            4,
        ) => Some(vec![make_color_proj(
            method,
            &humanize_ident(method),
            0,
            &[("R", 1.0), ("G", 1.0), ("B", 1.0), ("A", 1.0)],
            false,
            ColorEncoding::Float01,
            raw_props[0].numeric,
        )]),
        // `PictureShowBuilder::size(width, height)`
        (_, _, Some("PictureShowBuilder"), "size", 2) => Some(vec![make_vec_proj(
            "size",
            "Size",
            0,
            &[("W", 1920.0), ("H", 1080.0)],
            ScalarKind::Float,
            PropertySubType::Vec2Size,
            raw_props[0].numeric,
        )]),
        // `PictureShowBuilder::slice(left, top, right, bottom)`
        (_, _, Some("PictureShowBuilder"), "slice", 4) => Some(vec![make_vec_proj(
            "slice",
            "Slice",
            0,
            &[("L", 0.0), ("T", 0.0), ("R", 0.0), ("B", 0.0)],
            ScalarKind::Float,
            PropertySubType::RectEdges4,
            raw_props[0].numeric,
        )]),
        // `CameraBuilder::offset(x, y, z)` & `Stage::shakeCamera(x, y, z)`
        (_, _, Some("CameraBuilder"), "offset", 3)
        | (_, _, Some("Stage"), "shakeCamera", 3) => Some(vec![make_vec_proj(
            &callable.public_name,
            &humanize_ident(&callable.public_name),
            0,
            &[("X", 0.0), ("Y", 0.0), ("Z", 0.0)],
            ScalarKind::Float,
            PropertySubType::Vec3Position,
            raw_props[0].numeric,
        )]),
        // `CameraBuilder::rotation(x, y, z)`
        (_, _, Some("CameraBuilder"), "rotation", 3) => Some(vec![make_vec_proj(
            "rotation",
            "Rotation",
            0,
            &[("X", 0.0), ("Y", 0.0), ("Z", 0.0)],
            ScalarKind::Float,
            PropertySubType::Vec3EulerDeg,
            raw_props[0].numeric,
        )]),
        _ => None,
    }
}

fn resolve_native_callable_role(
    callable: &CallableKey,
    meta: Option<&NativeAuthoringMeta>,
    effect: Option<NativeEffect>,
) -> CallableRole {
    if let Some(role_str) = meta.and_then(|m| m.role.as_deref()) {
        return parse_callable_role(role_str);
    }
    if effect == Some(NativeEffect::EventHandler) {
        return CallableRole::EventHandler;
    }
    match (
        callable.domain,
        callable.module.as_deref(),
        callable.receiver_type.as_deref(),
        callable.public_name.as_str(),
    ) {
        (ScriptDomain::Story, Some("story"), None, "withInput" | "withClickSkip")
        | (ScriptDomain::Story, Some("ui"), None, "withRole")
        | (ScriptDomain::Story, None, None, "seq" | "par" | "choice") => CallableRole::TrailingBody,
        (ScriptDomain::Ui, None, None, "button" | "toggle" | "choiceOptions")
        | (ScriptDomain::Ui, None, Some("UiNode"), "checked" | "hovered" | "pressed") => {
            CallableRole::ContentBuilder
        }
        _ => CallableRole::Ordinary,
    }
}

fn resolve_native_display_name(
    callable: &CallableKey,
    meta: Option<&NativeAuthoringMeta>,
) -> String {
    if let Some(rx) = callable.receiver_type.as_deref() {
        let fluent_table = native_fluent_table_meta(rx, &callable.public_name);
        if let Some((label, _, _, _, _)) = fluent_table {
            return label.to_owned();
        }
    }
    if let Some(label) = meta
        .and_then(|m| m.display_label.as_deref())
        .filter(|s| !s.trim().is_empty())
    {
        return label.to_owned();
    }
    normalize_display_label(&humanize_ident(&callable.public_name))
}

fn resolve_native_category(
    callable: &CallableKey,
    meta: Option<&NativeAuthoringMeta>,
) -> Option<String> {
    if let Some(rx) = callable.receiver_type.as_deref()
        && let Some((_, group, _, _, _)) = native_fluent_table_meta(rx, &callable.public_name)
    {
        return Some(group.to_owned());
    }
    if let Some(fluent_group) = meta
        .and_then(|m| m.fluent.as_ref())
        .and_then(|f| f.group.as_deref())
        .filter(|s| !s.trim().is_empty())
    {
        return Some(fluent_group.to_owned());
    }
    if let Some(cat) = meta
        .and_then(|m| m.category.as_deref())
        .filter(|s| !s.trim().is_empty())
    {
        return Some(cat.to_owned());
    }
    callable.module.clone()
}

fn is_type_awaitable(return_type: &str, manifest: &BuiltinManifest) -> bool {
    return_type == "Task"
        || manifest
            .selectors_for(return_type)
            .is_some_and(|mut methods| methods.any(|(m, _)| m == "await"))
}

// ---------------------------------------------------------------------------
// AST / CST Harvesting (`global struct`, `global enum`, `global fn`, `extend`)
// ---------------------------------------------------------------------------

fn harvest_ast_program(
    domain: ScriptDomain,
    namespace: Option<&str>,
    program: &Program,
    docs: &DocCommentIndex<'_>,
    bundle: &mut PluginSchemaBundle,
) {
    harvest_ast_types_only(domain, namespace, program, docs, bundle);
    harvest_ast_callables_only(domain, namespace, program, docs, bundle);
    attach_reachable_fluent_modifiers(bundle);
}

fn harvest_ast_types_only(
    domain: ScriptDomain,
    namespace: Option<&str>,
    program: &Program,
    docs: &DocCommentIndex<'_>,
    bundle: &mut PluginSchemaBundle,
) {
    for stmt in &program.statements {
        match stmt {
            Stmt::Enum {
                attributes,
                exported: true,
                name,
                variants,
                span,
                ..
            } => {
                let enum_schema =
                    harvest_ast_enum(domain, namespace, name, attributes, variants, *span, docs);
                bundle.enums.insert(enum_schema.id.clone(), enum_schema);
            }
            Stmt::Struct {
                attributes,
                exported: true,
                name,
                ty,
                span,
                ..
            } => {
                if let Some(struct_schema) =
                    harvest_ast_struct(domain, namespace, name, attributes, ty, *span, docs, bundle)
                {
                    bundle.structs.insert(struct_schema.id.clone(), struct_schema);
                }
            }
            _ => {}
        }
    }
}

fn harvest_ast_callables_only(
    domain: ScriptDomain,
    namespace: Option<&str>,
    program: &Program,
    docs: &DocCommentIndex<'_>,
    bundle: &mut PluginSchemaBundle,
) {
    let mut existing_keys: HashSet<CallableKey> =
        bundle.invocations.iter().map(|i| i.callable.clone()).collect();

    for stmt in &program.statements {
        match stmt {
            Stmt::Function {
                attributes,
                exported: true,
                name,
                parameters,
                return_type,
                span,
                ..
            } => {
                if is_internal_callable_name(name) {
                    continue;
                }
                let callable = match namespace {
                    Some(ns) if !ns.is_empty() => CallableKey::namespaced(domain, ns, name),
                    _ => CallableKey::global(domain, name),
                };
                if !existing_keys.insert(callable.clone()) {
                    continue;
                }
                let inv = harvest_ast_function_invocation(
                    domain,
                    callable,
                    attributes,
                    parameters,
                    return_type.as_ref(),
                    *span,
                    docs,
                    bundle,
                );
                bundle.invocations.push(inv);
            }
            Stmt::Extend {
                target,
                protocol,
                methods,
                ..
            } => {
                // Skip operator/protocol impls such as `extend Actor: Colon<TextTemplate>` or `Callable`.
                if protocol.is_some() {
                    continue;
                }
                let TypeExprKind::Named(receiver_name) = &target.kind else {
                    continue;
                };
                if is_primitive_non_builder_receiver(receiver_name) {
                    continue;
                }
                for method_stmt in methods {
                    let Stmt::Function {
                        attributes,
                        exported: true,
                        name: method_name,
                        parameters,
                        return_type,
                        span,
                        ..
                    } = method_stmt
                    else {
                        continue;
                    };
                    if method_name == "colon" || is_internal_callable_name(method_name) {
                        continue;
                    }
                    let callable = CallableKey::method(domain, receiver_name, method_name);
                    if !existing_keys.insert(callable.clone()) {
                        continue;
                    }
                    let inv = harvest_ast_function_invocation(
                        domain,
                        callable,
                        attributes,
                        parameters,
                        return_type.as_ref(),
                        *span,
                        docs,
                        bundle,
                    );
                    bundle.invocations.push(inv);
                }
            }
            _ => {}
        }
    }
}

fn harvest_ast_enum(
    domain: ScriptDomain,
    namespace: Option<&str>,
    name: &str,
    attributes: &[Attribute],
    variants: &[EnumVariant],
    span: Span,
    docs: &DocCommentIndex<'_>,
) -> EnumSchema {
    let parsed_attrs = ParsedDeclAttrs::from_attributes(attributes);
    let doc = docs
        .doc_before(span, attributes)
        .or(parsed_attrs.tooltip);
    let converted_variants: Vec<EnumVariantSchema> = variants
        .iter()
        .map(|variant| {
            let v_attrs = ParsedDeclAttrs::from_attributes(&variant.attributes);
            let v_doc = docs
                .doc_before(variant.span, &variant.attributes)
                .or(v_attrs.tooltip);
            let v_label = v_attrs
                .label
                .unwrap_or_else(|| humanize_ident(&variant.name));
            let payload = variant
                .fields
                .iter()
                .enumerate()
                .map(|(idx, fty)| {
                    let prop_id = format!("arg{idx}");
                    let (fdom, fsub) = ast_type_to_value_domain(fty, &IndexMapLookup::Empty);
                    let mut prop = PropertySchema::new(prop_id, fdom);
                    prop.subtype = fsub;
                    prop.meta.label = format!("Arg {}", idx + 1);
                    prop
                })
                .collect();
            EnumVariantSchema {
                name: variant.name.clone(),
                label: v_label,
                doc: v_doc,
                payload,
            }
        })
        .collect();

    let id = EnumSchemaRef::from(name);
    EnumSchema {
        id,
        public_name: name.to_owned(),
        domain,
        module: namespace.map(str::to_owned),
        doc,
        variants: if converted_variants.is_empty() {
            vec![EnumVariantSchema::unit("default", "Default")]
        } else {
            converted_variants
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn harvest_ast_struct(
    domain: ScriptDomain,
    namespace: Option<&str>,
    name: &str,
    attributes: &[Attribute],
    ty: &TypeExpr,
    span: Span,
    docs: &DocCommentIndex<'_>,
    bundle: &PluginSchemaBundle,
) -> Option<StructSchema> {
    let TypeExprKind::Record(type_fields) = &ty.kind else {
        return None;
    };
    let parsed_attrs = ParsedDeclAttrs::from_attributes(attributes);
    let doc = docs
        .doc_before(span, attributes)
        .or(parsed_attrs.tooltip);
    let semantics = parsed_attrs.record_semantics.unwrap_or(RecordSemantics::Complete);
    let empty_policy = parsed_attrs
        .empty_policy
        .unwrap_or(EmptyContainerPolicy::Preserve);

    let mut fields = Vec::with_capacity(type_fields.len());
    for (idx, tf) in type_fields.iter().enumerate() {
        fields.push(harvest_ast_struct_field(idx, tf, semantics, docs, bundle));
    }

    let id = StructSchemaRef::from(name);
    Some(StructSchema {
        id,
        public_name: name.to_owned(),
        domain,
        module: namespace.map(str::to_owned),
        doc,
        semantics,
        empty_container_policy: empty_policy,
        fields,
    })
}

fn harvest_ast_struct_field(
    idx: usize,
    tf: &TypeField,
    parent_semantics: RecordSemantics,
    docs: &DocCommentIndex<'_>,
    bundle: &PluginSchemaBundle,
) -> StructFieldSchema {
    let fattrs = ParsedDeclAttrs::from_attributes(&tf.attributes);
    let doc = docs
        .doc_before(tf.span, &tf.attributes)
        .or(fattrs.tooltip.clone());
    let lookup = IndexMapLookup::Bundle(bundle);
    let (val_domain, base_subtype) = ast_type_to_value_domain(&tf.ty, &lookup);
    let is_nullable = matches!(tf.ty.kind, TypeExprKind::Nullable(_));

    let default_const = tf
        .default
        .as_ref()
        .and_then(|expr| eval_const_default_expr(expr).ok())
        .map(|cv| const_value_to_property_literal(&cv));

    let mut prop = build_property_from_parsed_attrs(
        &tf.name,
        normalize_display_label(
            fattrs
                .label
                .as_deref()
                .unwrap_or(&humanize_ident(&tf.name)),
        ),
        (idx as i32) * 2 + 10,
        val_domain,
        base_subtype,
        doc,
        &fattrs,
    );
    if let Some(pol) = fattrs.empty_policy {
        prop.empty_container_policy = pol;
    }

    let required = default_const.is_none()
        && !is_nullable
        && matches!(parent_semantics, RecordSemantics::Complete);

    StructFieldSchema {
        name: tf.name.clone(),
        property: prop,
        required,
        default_const,
    }
}

#[allow(clippy::too_many_arguments)]
fn harvest_ast_function_invocation(
    _domain: ScriptDomain,
    callable: CallableKey,
    attributes: &[Attribute],
    parameters: &[FunctionParameter],
    return_type: Option<&TypeExpr>,
    span: Span,
    docs: &DocCommentIndex<'_>,
    bundle: &PluginSchemaBundle,
) -> InvocationSchema {
    let cattrs = ParsedDeclAttrs::from_attributes(attributes);
    let doc = docs
        .doc_before(span, attributes)
        .or(cattrs.tooltip.clone());

    let tail_params: Vec<&FunctionParameter> = parameters
        .iter()
        .enumerate()
        .filter(|(idx, p)| !(*idx == 0 && p.name == "self"))
        .map(|(_, p)| p)
        .collect();

    let return_type_name = return_type
        .map(format_ast_type_spelling)
        .unwrap_or_else(|| "Unit".into());

    let role = cattrs.role.unwrap_or_else(|| {
        if tail_params.last().is_some_and(|last| {
            let pattrs = ParsedDeclAttrs::from_attributes(&last.attributes);
            matches!(pattrs.role, Some(CallableRole::ContentBuilder))
        }) {
            CallableRole::ContentBuilder
        } else if tail_params.last().is_some_and(|last| {
            let pattrs = ParsedDeclAttrs::from_attributes(&last.attributes);
            matches!(pattrs.role, Some(CallableRole::TrailingBody))
        }) {
            CallableRole::TrailingBody
        } else {
            CallableRole::Ordinary
        }
    });

    let preview = cattrs.preview.unwrap_or(PreviewCapability::None);
    let display_name = cattrs
        .fluent
        .as_ref()
        .and_then(|f| f.label.clone())
        .or(cattrs.label.clone())
        .unwrap_or_else(|| normalize_display_label(&humanize_ident(&callable.public_name)));
    let category = cattrs
        .fluent
        .as_ref()
        .and_then(|f| f.group.clone())
        .or(cattrs.group.clone())
        .or_else(|| callable.module.clone());

    // Compute the last non-omittable parameter index so `InvocationVariantSchema::validate()`
    // never sees an omittable parameter followed by a required non-trailing parameter.
    let raw_omissions: Vec<ParameterOmission> = tail_params
        .iter()
        .enumerate()
        .map(|(idx, param)| {
            if let Some(def_expr) = &param.default
                && let Ok(cv) = eval_const_default_expr(def_expr)
            {
                return ParameterOmission::DefaultConst(const_value_to_property_literal(&cv));
            }
            let is_final = idx + 1 == tail_params.len();
            if is_final
                && param
                    .ty
                    .as_ref()
                    .is_some_and(|t| matches!(t.kind, TypeExprKind::Applied { ref name, .. } if name == "Optional"))
            {
                return ParameterOmission::ImplicitNone;
            }
            ParameterOmission::Required
        })
        .collect();

    let lookup = IndexMapLookup::Bundle(bundle);
    let mut used_external = HashSet::new();
    let mut param_decls = Vec::with_capacity(tail_params.len());
    let mut raw_props = Vec::with_capacity(tail_params.len());

    // Determine trailing callable eligibility first.
    let last_is_trailing_callable = tail_params.last().is_some_and(|last_p| {
        let pattrs = ParsedDeclAttrs::from_attributes(&last_p.attributes);
        let is_fn_ty = last_p
            .ty
            .as_ref()
            .is_some_and(|t| matches!(t.kind, TypeExprKind::Function { .. }));
        raw_omissions
            .last()
            .is_some_and(ParameterOmission::is_required)
            && (matches!(
                pattrs.role,
                Some(
                    CallableRole::TrailingBody
                        | CallableRole::ContentBuilder
                        | CallableRole::EventHandler
                )
            ) || (is_fn_ty
                && matches!(
                    role,
                    CallableRole::TrailingBody
                        | CallableRole::ContentBuilder
                        | CallableRole::EventHandler
                )))
    });

    let last_required_non_trailing = tail_params
        .iter()
        .enumerate()
        .rposition(|(idx, _)| {
            let is_tr = idx + 1 == tail_params.len() && last_is_trailing_callable;
            !is_tr && raw_omissions[idx].is_required()
        })
        .map_or(0, |idx| idx + 1);

    for (idx, param) in tail_params.iter().enumerate() {
        let pattrs = ParsedDeclAttrs::from_attributes(&param.attributes);
        let is_trailing = idx + 1 == tail_params.len() && last_is_trailing_callable;
        let omission = if is_trailing || idx < last_required_non_trailing {
            ParameterOmission::Required
        } else {
            raw_omissions[idx].clone()
        };

        let mut external = hiraku_script::runtime::snake_to_camel_case(&param.name);
        if external.is_empty() {
            external = format!("arg{}", idx + 1);
        }
        if !used_external.insert(external.clone()) {
            external = format!("{external}{}", idx + 1);
            used_external.insert(external.clone());
        }
        let mut display = pattrs
            .label
            .clone()
            .unwrap_or_else(|| normalize_display_label(&humanize_ident(&param.name)));
        if let Some(proj_override) = cattrs
            .projects
            .iter()
            .find(|p| p.record_schema.is_none() && p.params.as_slice() == [idx as u16])
            && let Some(lbl) = &proj_override.label
        {
            display.clone_from(lbl);
        }
        let type_name = param
            .ty
            .as_ref()
            .map(format_ast_type_spelling)
            .unwrap_or_else(|| "Any".into());
        let (val_domain, base_subtype) = match &param.ty {
            Some(ty) => ast_type_to_value_domain(ty, &lookup),
            None => (ValueDomain::String, PropertySubType::None),
        };

        let mut prop = build_property_from_parsed_attrs(
            &external,
            display.clone(),
            (idx as i32) * 2 + 10,
            val_domain.clone(),
            base_subtype,
            pattrs.tooltip.clone(),
            &pattrs,
        );
        if prop.meta.preview == PreviewCapability::None {
            prop.meta.preview = preview;
        }
        prop.meta.allow_driver = !is_trailing;
        let reactive_param = param.ty.as_ref().is_some_and(ast_type_is_live_dim);
        prop.meta.expression_modes = if is_trailing {
            Vec::new()
        } else if reactive_param {
            vec![
                ExpressionMode::Immediate,
                ExpressionMode::ReactiveGetter,
                ExpressionMode::ReactiveBinding,
            ]
        } else {
            vec![ExpressionMode::Immediate]
        };

        // Attach host runtime contracts on `Actor::*` wrapper methods in `dialogue.hks`
        // so `Actor::tint` / `Actor::colorGrade` / `Actor::blur` / `Actor::depth` / `Actor::scale`
        // carry the exact same `runtime_contract` as `ActorBuilder::*`!
        if callable.receiver_type.as_deref() == Some("Actor") {
            let mirror_key =
                CallableKey::method(callable.domain, "ActorBuilder", &callable.public_name);
            let mut slot = prop.numeric.map(|p| p.authoring);
            if let Some(contract) = lookup_native_runtime_contract(&mirror_key, idx, &mut slot)
                && let Some(authoring) = slot
                && NumericPolicy::with_contract(authoring, contract)
                    .validate()
                    .is_ok()
            {
                prop.numeric = Some(NumericPolicy::with_contract(authoring, contract));
            }
        }

        param_decls.push(ParamDecl {
            id: ParamId(idx as u16),
            names: ParamNames::new(param.name.clone(), external, display),
            type_name,
            domain: val_domain,
            omission,
            expression_modes: prop.meta.expression_modes.clone(),
            is_trailing_callable: is_trailing,
        });
        raw_props.push(prop);
    }

    let projections = build_ast_projections(&cattrs, &param_decls, raw_props);
    let mut used_sigs = HashSet::new();
    let sig_key = build_unique_signature_key(
        &callable.qualified_name(),
        &param_decls,
        &return_type_name,
        &mut used_sigs,
    );

    let variant = InvocationVariantSchema {
        signature: sig_key,
        params: param_decls,
        projections,
        return_type: return_type_name.clone(),
        doc: doc.clone(),
    };

    let is_top_level_builder =
        callable.receiver_type.is_none() && return_type_name.ends_with("Builder");
    let mut inv = InvocationSchema {
        callable,
        display_name,
        category,
        icon: cattrs.icon.clone(),
        doc,
        role,
        is_awaitable: return_type_name == "Actor" || return_type_name.ends_with("Builder"),
        is_statement_commit: cattrs.is_statement_commit || is_top_level_builder,
        preview,
        overloads: vec![variant],
        fluent_modifiers: Vec::new(),
    };

    // Preserve `@:fluent(...)` & sibling condition metadata in a temporary sidecar map via
    // `FluentModifierSchema` attachment when building `fluent_modifiers` & `CallableKey::method`.
    if let Some(rx) = inv.callable.receiver_type.clone() {
        let modifier = build_fluent_modifier_from_ast_invocation(&rx, &inv, &cattrs);
        inv.fluent_modifiers.push(modifier);
    }

    inv
}

fn build_ast_projections(
    cattrs: &ParsedDeclAttrs,
    params: &[ParamDecl],
    raw_props: Vec<PropertySchema>,
) -> Vec<ProjectedProperty> {
    let mut claimed = HashSet::<ParamId>::new();
    let mut projections = Vec::new();
    let mut used_ids = HashSet::<String>::new();

    // 1. Explicit `@:colorSlice(...)` projections.
    for slice in &cattrs.color_slices {
        let mut channels = Vec::with_capacity(slice.channels);
        let mut first_policy = None;
        let mut valid = true;
        for offset in 0..slice.channels {
            let pid = ParamId(slice.start.saturating_add(offset as u16));
            let Some(pdecl) = params.get(pid.index()) else {
                valid = false;
                break;
            };
            if pdecl.is_trailing_callable || claimed.contains(&pid) {
                valid = false;
                break;
            }
            if first_policy.is_none() {
                first_policy = raw_props.get(pid.index()).and_then(|p| p.numeric);
            }
            let default_seed = match slice.encoding {
                ColorEncoding::Byte255 => 255.0,
                ColorEncoding::Float01 | ColorEncoding::HexString => 1.0,
            };
            let seed = raw_props
                .get(pid.index())
                .and_then(|p| p.meta.suggested_value.as_ref())
                .and_then(PropertyLiteral::as_number)
                .map_or(default_seed, NumericLiteral::to_lossy_f64);
            let ch_numeric = raw_props.get(pid.index()).and_then(|p| p.numeric);
            let ch_label = ["R", "G", "B", "A"].get(offset).copied().unwrap_or("C");
            channels.push(ChannelProjection::new(ch_label, pid, seed).with_numeric(ch_numeric));
        }
        if valid && !channels.is_empty() {
            for ch in &channels {
                claimed.insert(ch.param);
            }
            let mut prop_id = slice.id.clone();
            if !used_ids.insert(prop_id.clone()) {
                prop_id = format!("{prop_id}_{}", projections.len() + 1);
                used_ids.insert(prop_id.clone());
            }
            let mut prop = PropertySchema::new(prop_id, ValueDomain::Color);
            prop.subtype = if slice.linear {
                PropertySubType::ColorLinear {
                    alpha: slice.alpha,
                    hdr: slice.hdr,
                    encoding: slice.encoding,
                }
            } else {
                PropertySubType::ColorSrgb {
                    alpha: slice.alpha,
                    encoding: slice.encoding,
                }
            };
            prop.numeric = first_policy;
            prop.meta = UiMeta {
                label: slice.label.clone(),
                allow_driver: true,
                expression_modes: vec![ExpressionMode::Immediate],
                ..UiMeta::default()
            };
            projections.push(ProjectedProperty::new(
                ArgProjection::Composite { channels },
                prop,
            ));
        }
    }

    // 2. Explicit `@:project(...)` projections (`Single` override, `Composite`, or `RecordExpand`).
    for proj in &cattrs.projects {
        if let Some(schema_name) = &proj.record_schema
            && proj.params.len() == 1
        {
            let pid = ParamId(proj.params[0]);
            if let Some(pdecl) = params.get(pid.index())
                && !pdecl.is_trailing_callable
                && !claimed.contains(&pid)
            {
                claimed.insert(pid);
                let mut prop_id = proj.id.clone();
                if !used_ids.insert(prop_id.clone()) {
                    prop_id = format!("{prop_id}_{}", projections.len() + 1);
                    used_ids.insert(prop_id.clone());
                }
                let mut prop = PropertySchema::new(
                    prop_id,
                    ValueDomain::Struct(StructSchemaRef::from(schema_name.as_str())),
                );
                prop.meta.label = proj
                    .label
                    .clone()
                    .unwrap_or_else(|| humanize_ident(&proj.id));
                projections.push(ProjectedProperty::new(
                    ArgProjection::record_expand(pid, schema_name.as_str()),
                    prop,
                ));
            }
        } else if proj.params.len() == 1 {
            let pid = ParamId(proj.params[0]);
            if let Some(pdecl) = params.get(pid.index())
                && !pdecl.is_trailing_callable
                && !claimed.contains(&pid)
                && let Some(mut prop) = raw_props.get(pid.index()).cloned()
            {
                claimed.insert(pid);
                let mut prop_id = proj.id.clone();
                if !used_ids.insert(prop_id.clone()) {
                    prop_id = format!("{prop_id}_{}", projections.len() + 1);
                    used_ids.insert(prop_id.clone());
                }
                prop.id = prop_id;
                if let Some(lbl) = &proj.label {
                    prop.meta.label.clone_from(lbl);
                }
                if let Some(sub) = &proj.subtype {
                    prop.subtype = sub.clone();
                    if let ValueDomain::Optional(mut inner) = prop.domain {
                        inner.subtype = sub.clone();
                        prop.domain = ValueDomain::Optional(inner);
                    }
                }
                projections.push(ProjectedProperty::new(ArgProjection::single(pid), prop));
            }
        } else if (2..=4).contains(&proj.params.len()) {
            let mut channels = Vec::with_capacity(proj.params.len());
            let mut all_int = true;
            let mut first_policy = None;
            let mut valid = true;
            for (offset, &raw_idx) in proj.params.iter().enumerate() {
                let pid = ParamId(raw_idx);
                let Some(pdecl) = params.get(pid.index()) else {
                    valid = false;
                    break;
                };
                if pdecl.is_trailing_callable || claimed.contains(&pid) {
                    valid = false;
                    break;
                }
                if !pdecl.domain.is_integer_only() {
                    all_int = false;
                }
                if first_policy.is_none() {
                    first_policy = raw_props.get(pid.index()).and_then(|p| p.numeric);
                }
                let ch_numeric = raw_props.get(pid.index()).and_then(|p| p.numeric);
                let seed = raw_props
                    .get(pid.index())
                    .and_then(|p| p.meta.suggested_value.as_ref())
                    .and_then(PropertyLiteral::as_number)
                    .map_or(0.0, NumericLiteral::to_lossy_f64);
                let ch_label = ["X", "Y", "Z", "W"]
                    .get(offset)
                    .copied()
                    .unwrap_or("C");
                channels
                    .push(ChannelProjection::new(ch_label, pid, seed).with_numeric(ch_numeric));
            }
            if valid {
                for ch in &channels {
                    claimed.insert(ch.param);
                }
                let mut prop_id = proj.id.clone();
                if !used_ids.insert(prop_id.clone()) {
                    prop_id = format!("{prop_id}_{}", projections.len() + 1);
                    used_ids.insert(prop_id.clone());
                }
                let scalar = if all_int {
                    ScalarKind::Int
                } else {
                    ScalarKind::Float
                };
                let mut prop = PropertySchema::new(
                    prop_id,
                    ValueDomain::VecN {
                        dim: channels.len() as u8,
                        scalar,
                    },
                );
                if let Some(sub) = &proj.subtype {
                    prop.subtype = sub.clone();
                }
                prop.numeric = first_policy;
                prop.meta = UiMeta {
                    label: proj
                        .label
                        .clone()
                        .unwrap_or_else(|| humanize_ident(&proj.id)),
                    allow_driver: true,
                    expression_modes: vec![ExpressionMode::Immediate],
                    ..UiMeta::default()
                };
                projections.push(ProjectedProperty::new(
                    ArgProjection::Composite { channels },
                    prop,
                ));
            }
        }
    }

    // 3. Remaining non-trailing parameters -> `ArgProjection::Single` (sorted in declaration order).
    for (param, mut prop) in params.iter().zip(raw_props) {
        if param.is_trailing_callable || claimed.contains(&param.id) {
            continue;
        }
        if !used_ids.insert(prop.id.clone()) {
            prop.id = format!("{}_{}", prop.id, param.id.0);
            used_ids.insert(prop.id.clone());
        }
        projections.push(ProjectedProperty::new(ArgProjection::single(param.id), prop));
    }

    // Keep projections ordered by their first referenced `ParamId` so Inspector rows follow declaration order.
    projections.sort_by_key(|p| {
        p.projection
            .referenced_params()
            .first()
            .copied()
            .unwrap_or(ParamId(u16::MAX))
    });
    projections
}

// ---------------------------------------------------------------------------
// Reachable Fluent Modifier Attachment & Authoritative Native Fluent Table
// ---------------------------------------------------------------------------

fn attach_reachable_fluent_modifiers(bundle: &mut PluginSchemaBundle) {
    // Collect all `FluentModifierSchema`s indexed by `receiver_type`.
    let mut modifiers_by_receiver: BTreeMap<String, Vec<FluentModifierSchema>> = BTreeMap::new();

    for inv in &mut bundle.invocations {
        let Some(rx) = inv.callable.receiver_type.clone() else {
            continue;
        };
        // If `harvest_ast_function_invocation` stashed its self-modifier on `inv.fluent_modifiers`,
        // extract it; otherwise synthesize from native method metadata!
        let modifier = if inv.fluent_modifiers.len() == 1
            && inv.fluent_modifiers[0].receiver_type == rx
            && inv.fluent_modifiers[0].method_name == inv.callable.public_name
        {
            inv.fluent_modifiers.remove(0)
        } else {
            build_fluent_modifier_from_native_invocation(&rx, inv)
        };
        modifiers_by_receiver
            .entry(rx)
            .or_default()
            .push(modifier);
    }

    for list in modifiers_by_receiver.values_mut() {
        list.sort_by(|a, b| {
            a.order
                .cmp(&b.order)
                .then_with(|| a.method_name.cmp(&b.method_name))
        });
    }

    // For every constructor invocation (`receiver_type == None`), walk reachable builder/receiver
    // types starting from `primary_return_type` (e.g. `char` -> `Actor` -> `ActorBuilder`,
    // `sfx` -> `SfxBuilder` -> `NamedSfxBuilder`, `button` -> `UiNode`) without following
    // secondary side-spawns (`Actor.voice` -> `VoiceBuilder` or `Actor.startJitter` -> `SceneEffectBuilder`).
    for inv in &mut bundle.invocations {
        if inv.callable.receiver_type.is_some() {
            continue;
        }
        let Some(first_ov) = inv.overloads.first() else {
            continue;
        };
        let root_type = first_ov.return_type.clone();
        if !modifiers_by_receiver.contains_key(&root_type) {
            continue;
        }

        let mut chain_types = vec![root_type.clone()];
        if root_type == "Actor" && modifiers_by_receiver.contains_key("ActorBuilder") {
            chain_types.push("ActorBuilder".into());
        } else if root_type == "SfxBuilder" && modifiers_by_receiver.contains_key("NamedSfxBuilder")
        {
            chain_types.push("NamedSfxBuilder".into());
        } else if root_type == "UiSfxBuilder"
            && modifiers_by_receiver.contains_key("UiNamedSfxBuilder")
        {
            chain_types.push("UiNamedSfxBuilder".into());
        }

        let mut seen_methods = HashSet::<String>::new();
        let mut collected = Vec::new();
        for rx in chain_types {
            if let Some(mods) = modifiers_by_receiver.get(&rx) {
                for m in mods {
                    if rx == "UiNode"
                        && !ui_modifier_applies_to_constructor(
                            &inv.callable.public_name,
                            &m.method_name,
                        )
                    {
                        continue;
                    }
                    if seen_methods.insert(m.method_name.clone()) {
                        collected.push(m.clone());
                    }
                }
            }
        }
        inv.fluent_modifiers = collected;
    }
}

/// Exact widget-kind modifier applicability matching `ui_vm/registration.rs` runtime checks
/// and widget semantics, preventing inapplicable modifiers (e.g. typography or hover-scale on
/// `spacer`, container `gap`/`padding` on leaf `image`/`slider`) and keeping the serialized UI
/// schema bundle well within HSON wire budgets.
fn ui_modifier_applies_to_constructor(constructor: &str, method: &str) -> bool {
    if constructor == "spacer" {
        return matches!(method, "size" | "width" | "height" | "weight" | "visible");
    }

    match method {
        // Root mount metadata modifiers: exposed on `box` in constructor fluent lists to stay
        // comfortably within HSON wire budgets; all remain canonical `UiNode::*` methods.
        "viewport"
        | "overlay"
        | "transition"
        | "allowOverlay"
        | "pauseScene"
        | "after"
        | "onUpdate"
        | "onShortcut"
        | "onAdvance"
        | "onBack"
        | "dismissible"
        | "overlayOrder"
        | "pauseTimers"
        | "contentTransition"
        | "horizontalFocus"
        | "confirmOnFaces"
        | "onTwoFingerTap"
        | "onThreeFingerPress"
        | "onSwipeUp"
        | "onSwipeDown"
        | "onSwipeLeft"
        | "onSwipeRight" => constructor == "box",

        // Container gap (`column`, `row`, `grid`, `scroll`, `choiceOptions`)
        "gap" => matches!(
            constructor,
            "column" | "row" | "grid" | "scroll" | "choiceOptions"
        ),

        // Flex container alignment (`column`, `row`, `scroll`, `choiceOptions`)
        "align" | "justify" => matches!(
            constructor,
            "column" | "row" | "scroll" | "choiceOptions"
        ),

        // 2D container alignment (`box`, `grid`)
        "contentAlign" => matches!(constructor, "box" | "grid"),

        // Core padding & clipping
        "padding" | "clip" => matches!(
            constructor,
            "box" | "column" | "row" | "grid" | "scroll" | "button" | "text"
        ),

        // Edge/axis padding shorthands & safeArea (all remain `UiNode::*` methods)
        "paddingXY" => matches!(constructor, "box" | "column" | "row" | "button"),
        "paddingX"
        | "paddingY"
        | "paddingTop"
        | "paddingRight"
        | "paddingBottom"
        | "paddingLeft" => constructor == "box",
        "safeArea" => matches!(constructor, "box" | "column"),

        // Painting chrome (`surface`, `border`, `radius`, `backgroundImage`)
        "surface" => matches!(
            constructor,
            "box" | "column" | "row" | "grid" | "scroll" | "button" | "text"
        ),
        "border" | "radius" | "backgroundImage" => {
            matches!(constructor, "box" | "column" | "row" | "button")
        }

        // Sizing constraints & flex/grid item modifiers (all remain `UiNode::*` methods)
        "minSize" | "maxSize" | "aspectRatio" | "weight" | "alignSelf" | "place" | "offset"
        | "zIndex" => matches!(
            constructor,
            "box" | "column" | "row" | "grid" | "scroll" | "button"
        ),

        // Zero-arg sizing shorthands (all remain `UiNode::*` methods)
        "fill" | "fillWidth" | "fillHeight" | "fit" => constructor == "box",

        // Animation & timeline modifiers
        "keyframes" | "repeatKeyframes" => constructor == "image",
        "animate" | "spin" | "pulse" | "bob" | "time" | "easing" | "repeatForever" => {
            matches!(constructor, "box" | "image")
        }

        // Slider-only modifiers
        "vertical" | "skin" => constructor == "slider",

        // Progress-only modifiers
        "range" => constructor == "progress",

        // Toggle-only modifiers
        "checked" => constructor == "toggle",

        // Button-only modifiers
        "hovered"
        | "pressed"
        | "onClick"
        | "onPressedChange"
        | "buttonImage"
        | "hoveredButtonImage" => constructor == "button",

        // Interactive hover/press feedback modifiers
        "hoveredSurface"
        | "hoverMask"
        | "hoverBrightness"
        | "hoveredWhenDisabled"
        | "hoverScale"
        | "hoverOffset"
        | "pressScale"
        | "onHoverChange"
        | "enabled" => matches!(
            constructor,
            "button" | "toggle" | "checkbox" | "slider" | "textInput" | "image"
        ),

        // Input widgets (`toggle`, `checkbox`, `slider`, `textInput`)
        "onChange" => matches!(constructor, "toggle" | "checkbox" | "slider" | "textInput"),
        "onCommit" => matches!(constructor, "slider" | "textInput"),

        // Placeholder (`textInput` or `image`)
        "placeholder" => matches!(constructor, "textInput" | "image"),

        // Image-only modifiers
        "track"
        | "shader"
        | "shaderParam"
        | "blend"
        | "alphaBlend"
        | "contentFit"
        | "tint"
        | "flipX" => constructor == "image",

        // Text-only modifiers
        "reveal" | "lineHeight" | "fitText" | "underlineImage" => constructor == "text",

        // Typography modifiers (text-bearing widgets)
        "fontSize" | "fontFamily" | "textAlign" | "color" | "textShadow" => matches!(
            constructor,
            "text" | "term" | "textInput" | "button"
        ),

        // Scroll-only modifiers
        "initialScroll" | "scrollSpeed" | "dragScroll" => constructor == "scroll",

        // Core universal `UiNode` modifiers (`position`, `size`, `width`, `height`, `visible`, `opacity`, `rotation`)
        _ => true,
    }
}

fn build_fluent_modifier_from_ast_invocation(
    receiver_type: &str,
    inv: &InvocationSchema,
    cattrs: &ParsedDeclAttrs,
) -> FluentModifierSchema {
    let return_type = inv
        .overloads
        .first()
        .map_or_else(|| "Unit".into(), |ov| ov.return_type.clone());
    let is_terminal = return_type != receiver_type && !return_type.ends_with("Builder");

    let (fallback_label, fallback_group, fallback_pinned, fallback_card, fallback_order) =
        native_fluent_table_meta(receiver_type, &inv.callable.public_name).unwrap_or((
            inv.display_name.as_str(),
            if is_terminal { "Actions" } else { "Properties" },
            false,
            if is_terminal {
                FluentCardinality::Sequential
            } else {
                FluentCardinality::Singleton
            },
            500,
        ));

    let fluent = cattrs.fluent.as_ref();
    let label = fluent
        .and_then(|f| f.label.clone())
        .or_else(|| cattrs.label.clone())
        .unwrap_or_else(|| fallback_label.to_owned());
    let group = fluent
        .and_then(|f| f.group.clone())
        .or_else(|| cattrs.group.clone())
        .or_else(|| Some(fallback_group.to_owned()));
    let pinned = fluent.and_then(|f| f.pinned).unwrap_or(fallback_pinned);
    let cardinality = fluent
        .and_then(|f| f.cardinality.clone())
        .unwrap_or(fallback_card);
    let order = fluent
        .and_then(|f| f.order)
        .or(cattrs.order)
        .unwrap_or(fallback_order);

    FluentModifierSchema {
        method_name: inv.callable.public_name.clone(),
        receiver_type: receiver_type.to_owned(),
        return_type,
        label,
        group,
        doc: inv.doc.clone(),
        pinned,
        cardinality,
        order,
        is_terminal,
        is_statement_commit: cattrs.is_statement_commit,
        preview: inv.preview,
        visible_when: cattrs.visible_when.clone(),
        enabled_when: cattrs.enabled_when.clone(),
        active_when: cattrs.active_when.clone(),
        overloads: inv.overloads.clone(),
    }
}

fn build_fluent_modifier_from_native_invocation(
    receiver_type: &str,
    inv: &InvocationSchema,
) -> FluentModifierSchema {
    let method_name = inv.callable.public_name.as_str();
    let return_type = inv
        .overloads
        .first()
        .map_or_else(|| "Unit".into(), |ov| ov.return_type.clone());
    let is_terminal = return_type != receiver_type && !return_type.ends_with("Builder");
    let is_commit_method = inv.is_statement_commit;

    let (label, group, pinned, cardinality, order) =
        if let Some((lbl, grp, pin, card, ord)) = native_fluent_table_meta(receiver_type, method_name)
        {
            (lbl.to_owned(), Some(grp.to_owned()), pin, card, ord)
        } else {
            let lbl = if inv.display_name.is_empty() {
                normalize_display_label(&humanize_ident(method_name))
            } else {
                inv.display_name.clone()
            };
            let grp = inv
                .category
                .clone()
                .unwrap_or_else(|| if is_terminal { "Actions".into() } else { "Properties".into() });
            let card = if is_terminal || inv.role == CallableRole::EventHandler {
                FluentCardinality::Sequential
            } else {
                FluentCardinality::Singleton
            };
            (lbl, Some(grp), false, card, 500)
        };

    let active_when = if method_name == "easing" {
        Some(ConditionExpr::Gt(
            "../time".into(),
            NumericLiteral::DurationMs(0.0),
        ))
    } else {
        None
    };

    FluentModifierSchema {
        method_name: method_name.to_owned(),
        receiver_type: receiver_type.to_owned(),
        return_type,
        label,
        group,
        doc: inv.doc.clone(),
        pinned,
        cardinality,
        order,
        is_terminal,
        is_statement_commit: is_commit_method,
        preview: inv.preview,
        visible_when: None,
        enabled_when: None,
        active_when,
        overloads: inv.overloads.clone(),
    }
}

fn native_fluent_table_meta(
    builder: &str,
    method: &str,
) -> Option<(&'static str, &'static str, bool, FluentCardinality, i32)> {
    use FluentCardinality::{OrderedList, Sequential, Singleton};
    let eg = |name: &'static str| FluentCardinality::ExclusiveGroup(name.to_owned());

    match method {
        "await" => return Some(("Await", "Execution", false, Sequential, 900)),
        "commit" => return Some(("Commit", "Execution", false, Sequential, 901)),
        "cancel" => return Some(("Cancel", "Execution", false, Sequential, 902)),
        _ => {}
    }

    let entry = match (builder, method) {
        ("Actor" | "ActorBuilder", "pose") => ("Poses", "Character", true, OrderedList, 10),
        ("Actor" | "ActorBuilder", "show") => ("Show", "Character", false, eg("visibility"), 15),
        ("Actor" | "ActorBuilder", "hide") => ("Hide", "Character", false, eg("visibility"), 16),
        ("Actor" | "ActorBuilder", "at") => ("Position", "Transform", true, Singleton, 20),
        ("Actor" | "ActorBuilder", "scale") => ("Scale", "Transform", true, Singleton, 22),
        ("Actor" | "ActorBuilder", "offset") => ("Offset", "Transform", false, Singleton, 24),
        ("Actor" | "ActorBuilder", "rotation") => ("Rotation", "Transform", false, Singleton, 26),
        ("Actor" | "ActorBuilder", "depth") => ("Depth", "Transform", false, Singleton, 28),
        ("Actor" | "ActorBuilder", "tint") => ("Tint", "Appearance", false, Singleton, 40),
        ("Actor" | "ActorBuilder", "blur") => ("Blur", "Appearance", false, Singleton, 42),
        ("Actor" | "ActorBuilder", "clip") => ("Clip", "Appearance", false, Singleton, 44),
        ("Actor" | "ActorBuilder", "colorGrade") => ("Color Grade", "Appearance", false, Singleton, 46),
        ("Actor" | "ActorBuilder", "focus") => ("Focus", "Appearance", false, Singleton, 48),
        ("Actor" | "ActorBuilder", "time") => ("Duration", "Timing", true, Singleton, 60),
        ("Actor" | "ActorBuilder", "easing") => ("Easing", "Timing", false, Singleton, 62),
        ("Actor" | "ActorBuilder", "dissolve") => ("Dissolve Mask", "Timing", false, Singleton, 64),
        ("Actor" | "ActorBuilder", "motion") => ("Motion", "Motion", true, Singleton, 76),
        ("Actor" | "ActorBuilder", "play") => ("Play Clip", "Motion", false, Sequential, 78),
        ("Actor" | "ActorBuilder", "oscillate") => ("Oscillate", "Motion", false, Sequential, 80),
        ("Actor" | "ActorBuilder", "jitter") => ("Jitter", "Motion", false, Sequential, 82),
        ("Actor" | "ActorBuilder", "startJitter") => ("Start Jitter", "Motion", false, Sequential, 84),
        ("Actor" | "ActorBuilder", "stopMotion") => ("Stop Motion", "Motion", false, Sequential, 86),
        ("Actor" | "ActorBuilder", "clearMotion") => ("Clear Motion", "Motion", false, Sequential, 88),
        ("Actor", "alias") => ("Alias", "Character", false, Sequential, 90),
        ("Actor", "clone") => ("Clone", "Character", false, Sequential, 92),
        ("Actor", "voice") => ("Voice", "Audio", false, Sequential, 94),

        ("PictureShowBuilder", "at") => ("Position", "Transform", true, Singleton, 10),
        ("PictureShowBuilder", "size") => ("Size", "Transform", true, Singleton, 12),
        ("PictureShowBuilder", "scale") => ("Scale", "Transform", true, Singleton, 14),
        ("PictureShowBuilder", "scaleAxes") => ("Scale Axes", "Transform", false, Singleton, 16),
        ("PictureShowBuilder", "rotation") => ("Rotation", "Transform", false, Singleton, 18),
        ("PictureShowBuilder", "x") => ("X", "Transform", false, Singleton, 20),
        ("PictureShowBuilder", "y") => ("Y", "Transform", false, Singleton, 22),
        ("PictureShowBuilder", "screenSpace") => ("Screen Space", "Transform", false, Singleton, 24),
        ("PictureShowBuilder", "view") => ("Camera View", "Transform", false, Singleton, 26),
        ("PictureShowBuilder", "slice") => ("Slice", "Transform", false, Singleton, 27),
        ("PictureShowBuilder", "frame") => ("Frame", "Transform", false, Singleton, 28),
        ("PictureShowBuilder", "layer") => ("Layer", "Appearance", true, Singleton, 30),
        ("PictureShowBuilder", "tint") => ("Tint", "Appearance", false, Singleton, 32),
        ("PictureShowBuilder", "blur") => ("Blur", "Appearance", false, Singleton, 34),
        ("PictureShowBuilder", "grayscaleGamma") => ("Grayscale Gamma", "Appearance", false, Singleton, 36),
        ("PictureShowBuilder", "blend") => ("Blend Mode", "Appearance", false, Singleton, 37),
        ("PictureShowBuilder", "shader") => ("Shader", "Appearance", false, Singleton, 37),
        ("PictureShowBuilder", "looped") => ("Looped", "Playback", false, Singleton, 38),
        ("PictureShowBuilder", "time") => ("Duration", "Timing", true, Singleton, 50),
        ("PictureShowBuilder", "easing") => ("Easing", "Timing", false, Singleton, 52),
        ("PictureShowBuilder", "transition") => ("Transition", "Timing", false, Singleton, 54),
        ("PictureShowBuilder", "dissolve") => ("Dissolve Mask", "Timing", false, Singleton, 55),

        ("PictureTransformBuilder", "at") => ("Position", "Transform", true, Singleton, 10),
        ("PictureTransformBuilder", "scale") => ("Scale", "Transform", true, Singleton, 12),
        ("PictureTransformBuilder", "scaleAxes") => ("Scale Axes", "Transform", false, Singleton, 14),
        ("PictureTransformBuilder", "rotation") => ("Rotation", "Transform", false, Singleton, 16),
        ("PictureTransformBuilder", "x") => ("X", "Transform", false, Singleton, 18),
        ("PictureTransformBuilder", "y") => ("Y", "Transform", false, Singleton, 20),
        ("PictureTransformBuilder", "time") => ("Duration", "Timing", true, Singleton, 50),
        ("PictureTransformBuilder", "easing") => ("Easing", "Timing", false, Singleton, 52),

        ("PictureHideBuilder", "to") => ("Exit Target", "Transform", true, Singleton, 10),
        ("PictureHideBuilder", "time") => ("Duration", "Timing", true, Singleton, 20),
        ("PictureHideBuilder", "easing") => ("Easing", "Timing", false, Singleton, 22),

        ("PictureExitBuilder" | "PictureTintBuilder", "time") => ("Duration", "Timing", true, Singleton, 10),
        ("PictureExitBuilder" | "PictureTintBuilder", "easing") => ("Easing", "Timing", false, Singleton, 12),

        ("CameraBuilder", "at") => ("Position", "Transform", true, Singleton, 10),
        ("CameraBuilder", "zoom") => ("Zoom", "Transform", true, Singleton, 12),
        ("CameraBuilder", "offset") => ("Offset", "Transform", false, Singleton, 14),
        ("CameraBuilder", "viewScale") => ("View Scale", "Transform", false, Singleton, 16),
        ("CameraBuilder", "rotation") => ("Rotation", "Transform", false, Singleton, 18),
        ("CameraBuilder", "roll") => ("Roll", "Transform", false, Singleton, 20),
        ("CameraBuilder", "projection") => ("Projection", "Transform", false, Singleton, 22),
        ("CameraBuilder", "reset") => ("Reset", "Transform", false, Singleton, 24),
        ("CameraBuilder", "blur") => ("Blur", "Appearance", false, Singleton, 30),
        ("CameraBuilder", "time") => ("Duration", "Timing", true, Singleton, 50),
        ("CameraBuilder", "easing") => ("Easing", "Timing", false, Singleton, 52),

        ("PostProcess", "blur") => ("Blur", "Appearance", true, Singleton, 10),
        ("PostProcess", "exposure") => ("Exposure", "Appearance", true, Singleton, 12),
        ("PostProcess", "saturation") => ("Saturation", "Appearance", true, Singleton, 14),
        ("PostProcess", "grayscaleGamma") => ("Grayscale Gamma", "Appearance", true, Singleton, 16),

        ("ShaderEffect", "strength") => ("Strength", "Appearance", true, Singleton, 10),
        ("ShaderEffect", "param") => ("Params", "Appearance", false, Singleton, 12),

        ("CompositionRevealBuilder", "dissolve") => ("Dissolve Mask", "Timing", true, Singleton, 10),
        ("CompositionRevealBuilder", "time") => ("Duration", "Timing", true, Singleton, 12),
        ("CompositionRevealBuilder", "easing") => ("Easing", "Timing", false, Singleton, 14),

        ("CurtainBuilder", "color") => ("Color", "Appearance", true, Singleton, 10),
        ("CurtainBuilder", "dissolve") => ("Dissolve Mask", "Timing", false, Singleton, 20),
        ("CurtainBuilder", "time") => ("Duration", "Timing", true, Singleton, 22),

        ("SceneClipBuilder", "mask") => ("Mask Texture", "Appearance", true, Singleton, 10),
        ("SceneClipBuilder", "at") => ("Position", "Transform", true, Singleton, 12),
        ("SceneClipBuilder", "rotation") => ("Rotation", "Transform", false, Singleton, 14),

        ("MusicBuilder", "volume") => ("Volume", "Audio", true, Singleton, 10),
        ("MusicBuilder", "looped") => ("Looped", "Audio", true, Singleton, 12),
        ("MusicBuilder", "channel") => ("Channel", "Audio", false, Singleton, 14),
        ("MusicBuilder", "time") => ("Fade Duration", "Timing", true, Singleton, 20),

        ("SfxBuilder" | "NamedSfxBuilder" | "UiSfxBuilder" | "UiNamedSfxBuilder", "volume") => {
            ("Volume", "Audio", true, Singleton, 10)
        }
        ("SfxBuilder" | "NamedSfxBuilder" | "UiSfxBuilder" | "UiNamedSfxBuilder", "channel") => {
            ("Channel", "Audio", false, Singleton, 12)
        }
        ("NamedSfxBuilder" | "UiNamedSfxBuilder", "looped") => {
            ("Looped", "Audio", true, Singleton, 14)
        }
        ("NamedSfxBuilder" | "UiNamedSfxBuilder", "voices") => {
            ("Max Voices", "Audio", false, Singleton, 16)
        }
        ("SfxBuilder" | "NamedSfxBuilder" | "UiSfxBuilder" | "UiNamedSfxBuilder", "time") => {
            ("Fade Duration", "Timing", false, Singleton, 20)
        }

        ("VoiceBuilder", "volume") => ("Volume", "Audio", true, Singleton, 10),
        ("VoiceBuilder", "channel") => ("Channel", "Audio", false, Singleton, 12),
        ("VoiceBuilder", "enabled") => ("Enabled", "Audio", false, Singleton, 14),

        ("AudioStopBuilder" | "AudioVolumeBuilder" | "MovieStopBuilder" | "UiAudioStopBuilder" | "UiAudioVolumeBuilder", "time") => {
            ("Fade Duration", "Timing", true, Singleton, 10)
        }

        ("DelayBuilder", "time") => ("Duration", "Timing", true, Singleton, 10),
        ("DelayBuilder", "interruptible") => ("Interruptible", "Timing", false, Singleton, 12),
        ("DelayBuilder", "unscaled") => ("Unscaled", "Timing", false, Singleton, 14),

        ("PrinterHideBuilder", "keep") => ("Keep Text", "Options", true, Singleton, 10),
        (
            "PrinterHideBuilder"
            | "UiMountBuilder"
            | "UiUnmountBuilder"
            | "SceneFadeBuilder"
            | "SceneTimedBuilder",
            "time",
        ) => ("Duration", "Timing", true, Singleton, 20),

        ("MountedUi", "unmount") => ("Unmount", "Overlay", false, Sequential, 10),
        ("MountedUi", "exists") => ("Exists", "Query", false, Sequential, 20),

        ("Stage", "place") => ("Place Actor", "Stage", false, Sequential, 10),
        ("Stage", "camera") => ("Camera", "Camera", false, Sequential, 20),
        ("Stage", "shakeCamera") => ("Shake Camera", "Camera", false, Sequential, 22),
        ("Stage", "play") => ("Play Animation", "Animation", false, Sequential, 30),
        ("Stage", "showView") => ("Show View", "Views", false, Sequential, 40),
        ("Stage", "hideView") => ("Hide View", "Views", false, Sequential, 42),
        ("Stage", "clipView") => ("Clip View", "Views", false, Sequential, 44),
        ("Stage", "setLightColor") => ("Set Light Color", "Lighting", false, Sequential, 50),
        ("Stage", "resetLightColor") => ("Reset Light Color", "Lighting", false, Sequential, 52),
        ("Stage", "setEffect") => ("Set Effect", "Effects", false, Sequential, 60),
        ("Stage", "close") => ("Close Stage", "Stage", false, Sequential, 70),

        ("StageCameraBuilder", "track") => ("View Track", "Camera", false, Singleton, 10),
        ("StageCameraBuilder", "time") => ("Duration", "Timing", true, Singleton, 20),
        ("StageCameraBuilder", "easing") => ("Easing", "Timing", false, Singleton, 22),

        ("StageShakeBuilder", "track") => ("View Track", "Camera", false, Singleton, 10),
        ("StageShakeBuilder", "randomized") => ("Randomized", "Shake", false, Singleton, 12),
        ("StageShakeBuilder", "frequency") => ("Frequency", "Shake", true, Singleton, 14),
        ("StageShakeBuilder", "damping") => ("Damping", "Shake", true, Singleton, 16),
        ("StageShakeBuilder", "time") => ("Duration", "Timing", true, Singleton, 20),
        ("StageShakeBuilder", "easing") => ("Easing", "Timing", false, Singleton, 22),

        ("StageAnimationBuilder", "looped") => ("Looped", "Playback", true, Singleton, 10),

        ("StageViewBuilder", "time") => ("Duration", "Timing", true, Singleton, 10),
        ("StageViewBuilder", "easing") => ("Easing", "Timing", false, Singleton, 12),

        ("CountdownBuilder", "time") => ("Duration", "Timing", true, Singleton, 10),
        ("CountdownBuilder", "named") => ("Name", "Timer", true, Singleton, 12),
        ("CountdownBuilder", "onExpire") => ("On Expire", "Navigation", true, Singleton, 14),
        ("CountdownBuilder", "pause") => ("Start Paused", "State", false, eg("run_state"), 20),
        ("CountdownBuilder", "resume") => ("Start Running", "State", false, eg("run_state"), 21),

        ("Countdown", "named") => ("Name", "Timer", false, Singleton, 10),
        ("Countdown", "onExpire") => ("On Expire", "Navigation", false, Singleton, 12),
        ("Countdown", "pause") => ("Pause", "State", false, eg("run_state"), 20),
        ("Countdown", "resume") => ("Resume", "State", false, eg("run_state"), 21),
        ("Countdown", "reset") => ("Reset", "Timer", false, Sequential, 30),
        ("Countdown", "dispose") => ("Dispose", "Timer", false, Sequential, 40),
        ("Countdown", "remaining") => ("Remaining", "Query", false, Sequential, 50),
        ("Countdown", "elapsed") => ("Elapsed", "Query", false, Sequential, 52),

        ("CountdownResetBuilder", "time") => ("Duration", "Timing", true, Singleton, 10),

        ("OptionBuilder", "enable") => ("Enabled", "Choice", true, Singleton, 10),
        ("OptionBuilder", "params") => ("Params", "Choice", false, Singleton, 12),

        ("UiNode", "position") => ("Position", "Layout", true, Singleton, 9),
        ("UiNode", "size") => ("Size", "Layout", true, Singleton, 10),
        ("UiNode", "width") => ("Width", "Layout", false, Singleton, 11),
        ("UiNode", "height") => ("Height", "Layout", false, Singleton, 12),
        ("UiNode", "fill") => ("Fill", "Layout", false, Singleton, 13),
        ("UiNode", "fillWidth") => ("Fill Width", "Layout", false, Singleton, 14),
        ("UiNode", "fillHeight") => ("Fill Height", "Layout", false, Singleton, 15),
        ("UiNode", "fit") => ("Fit", "Layout", false, Singleton, 16),
        ("UiNode", "minSize") => ("Min Size", "Layout", false, Singleton, 17),
        ("UiNode", "maxSize") => ("Max Size", "Layout", false, Singleton, 18),
        ("UiNode", "aspectRatio") => ("Aspect Ratio", "Layout", false, Singleton, 19),
        ("UiNode", "weight") => ("Weight", "Layout", false, Singleton, 20),
        ("UiNode", "gap") => ("Gap", "Spacing", true, Singleton, 21),
        ("UiNode", "padding") => ("Padding", "Spacing", true, Singleton, 22),
        ("UiNode", "paddingXY") => ("Padding XY", "Spacing", false, Singleton, 23),
        ("UiNode", "paddingX") => ("Padding X", "Spacing", false, Singleton, 24),
        ("UiNode", "paddingY") => ("Padding Y", "Spacing", false, Singleton, 25),
        ("UiNode", "paddingTop") => ("Padding Top", "Spacing", false, Singleton, 26),
        ("UiNode", "paddingRight") => ("Padding Right", "Spacing", false, Singleton, 27),
        ("UiNode", "paddingBottom") => ("Padding Bottom", "Spacing", false, Singleton, 28),
        ("UiNode", "paddingLeft") => ("Padding Left", "Spacing", false, Singleton, 29),
        ("UiNode", "align") => ("Align", "Alignment", true, Singleton, 21),
        ("UiNode", "justify") => ("Justify", "Alignment", true, Singleton, 22),
        ("UiNode", "alignSelf") => ("Align Self", "Alignment", false, Singleton, 23),
        ("UiNode", "contentAlign") => ("Content Align", "Alignment", true, Singleton, 24),
        ("UiNode", "place") => ("Place", "Alignment", false, Singleton, 25),
        ("UiNode", "offset") => ("Offset", "Transform", false, Singleton, 26),
        ("UiNode", "zIndex") => ("Z-Index", "Layout", false, Singleton, 27),
        ("UiNode", "safeArea") => ("Safe Area", "Layout", false, Singleton, 29),
        ("UiNode", "surface") => ("Surface", "Appearance", true, Singleton, 30),
        ("UiNode", "border") => ("Border", "Appearance", false, Singleton, 31),
        ("UiNode", "radius") => ("Corner Radius", "Appearance", false, Singleton, 31),
        ("UiNode", "hoveredSurface") => ("Hovered Surface", "Appearance", false, Singleton, 32),
        ("UiNode", "backgroundImage") => ("Background Image", "Appearance", false, Singleton, 34),
        ("UiNode", "buttonImage") => ("Button Image", "Appearance", false, Singleton, 36),
        ("UiNode", "hoveredButtonImage") => ("Hovered Button Image", "Appearance", false, Singleton, 38),
        ("UiNode", "viewport") => ("Viewport", "Mount", false, Singleton, 5),
        ("UiNode", "overlay") => ("Overlay Color", "Mount", false, Singleton, 40),
        ("UiNode", "opacity") => ("Opacity", "Appearance", true, Singleton, 42),
        ("UiNode", "contentFit") => ("Content Fit", "Appearance", false, Singleton, 43),
        ("UiNode", "tint") => ("Image Tint", "Appearance", false, Singleton, 44),
        ("UiNode", "skin") => ("Slider Skin", "Appearance", false, Singleton, 48),
        ("UiNode", "fontSize") => ("Font Size", "Typography", true, Singleton, 50),
        ("UiNode", "lineHeight") => ("Line Height", "Typography", false, Singleton, 52),
        ("UiNode", "fontFamily") => ("Font Family", "Typography", false, Singleton, 54),
        ("UiNode", "textAlign") => ("Text Align", "Typography", false, Singleton, 56),
        ("UiNode", "color") => ("Text Color", "Typography", true, Singleton, 58),
        ("UiNode", "initialScroll") => ("Initial Scroll", "Scroll", false, Singleton, 60),
        ("UiNode", "dragScroll") => ("Drag Scroll", "Scroll", false, Singleton, 62),
        ("UiNode", "hoverBrightness") => ("Hover Brightness", "Interaction", false, Singleton, 70),
        ("UiNode", "checked") => ("Checked Content", "Content", false, Singleton, 80),
        ("UiNode", "hovered") => ("Hovered Content", "Content", false, Singleton, 82),
        ("UiNode", "pressed") => ("Pressed Content", "Content", false, Singleton, 84),

        _ => return None,
    };
    Some(entry)
}

// ---------------------------------------------------------------------------
// Legacy `FluentApiSchema` Projection (100% derived from `universal_schema_bundle`)
// ---------------------------------------------------------------------------

fn intern_static_str(value: &str) -> &'static str {
    static INTERNER: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    if value.is_empty() {
        return "";
    }
    let set = INTERNER.get_or_init(|| Mutex::new(HashSet::new()));
    if let Ok(mut guard) = set.lock() {
        if let Some(&existing) = guard.get(value) {
            return existing;
        }
        let leaked: &'static str = Box::leak(value.to_owned().into_boxed_str());
        guard.insert(leaked);
        leaked
    } else {
        ""
    }
}

pub(super) fn project_fluent_api_schema(bundle: &PluginSchemaBundle) -> super::FluentApiSchema {
    // 1. Project enums (sorted by enum name).
    let mut enums_map = BTreeMap::<String, super::EnumSchema>::new();
    for en in bundle.enums.values() {
        let variants = en
            .variants
            .iter()
            .map(|v| super::EnumVariantSchema {
                name: v.name.clone(),
                params: v
                    .payload
                    .iter()
                    .map(|p| project_property_to_fluent_kind(p, None, bundle))
                    .collect(),
            })
            .collect();
        enums_map.insert(
            en.public_name.clone(),
            super::EnumSchema {
                name: en.public_name.clone(),
                variants,
            },
        );
    }

    // 2. Project builders from `CallableKey { receiver_type: Some(rx), .. }` invocations.
    let mut builders_map = BTreeMap::<String, super::FluentBuilderSchema>::new();
    for inv in &bundle.invocations {
        let Some(rx) = inv.callable.receiver_type.as_deref() else {
            continue;
        };
        if is_primitive_non_builder_receiver(rx) {
            continue;
        }
        let modifier = build_fluent_modifier_from_native_invocation_or_existing(rx, inv, bundle);
        let params = project_overloads_to_fluent_params(&inv.overloads, bundle);
        let cardinality = match &modifier.cardinality {
            FluentCardinality::Singleton => super::FluentCardinality::Singleton,
            FluentCardinality::OrderedList => super::FluentCardinality::OrderedList,
            FluentCardinality::ExclusiveGroup(g) => {
                super::FluentCardinality::ExclusiveGroup(intern_static_str(g))
            }
            FluentCardinality::Sequential => super::FluentCardinality::Sequential,
        };
        let order = u16::try_from(modifier.order.max(0)).unwrap_or(500);
        let method_schema = super::FluentMethodSchema {
            name: inv.callable.public_name.clone(),
            params,
            return_type: modifier.return_type,
            is_terminal: modifier.is_terminal,
            is_statement_commit: modifier.is_statement_commit,
            property: super::FluentPropertyMeta {
                label: intern_static_str(&modifier.label),
                group: intern_static_str(modifier.group.as_deref().unwrap_or("Properties")),
                pinned: modifier.pinned,
                cardinality,
                order,
            },
        };
        builders_map
            .entry(rx.to_owned())
            .or_insert_with(|| super::FluentBuilderSchema {
                type_name: rx.to_owned(),
                methods: Vec::new(),
            })
            .methods
            .push(method_schema);
    }

    // 3. Project `constructors` and `actions` from non-receiver `InvocationSchema`s.
    let mut constructors_map = BTreeMap::<String, super::FluentConstructorSchema>::new();
    let mut actions_map = BTreeMap::<String, super::FluentConstructorSchema>::new();

    for inv in &bundle.invocations {
        if inv.callable.receiver_type.is_some() {
            continue;
        }
        let Some(primary) = inv.overloads.first() else {
            continue;
        };
        let ret = primary.return_type.as_str();
        let callee = inv.callable.qualified_name();

        if ret != "Unit"
            && ret != "Never"
            && builders_map.contains_key(ret)
            && !enums_map.contains_key(ret)
        {
            let params = project_overloads_to_fluent_params(&inv.overloads, bundle);
            constructors_map.insert(
                callee.clone(),
                super::FluentConstructorSchema {
                    callee,
                    params,
                    builder_type: ret.to_owned(),
                },
            );
        } else if inv.callable.module.is_some() && matches!(ret, "Unit" | "Never") {
            let params = project_overloads_to_fluent_params(&inv.overloads, bundle);
            actions_map.insert(
                callee.clone(),
                super::FluentConstructorSchema {
                    callee,
                    params,
                    builder_type: ret.to_owned(),
                },
            );
        }
    }

    super::FluentApiSchema {
        constructors: constructors_map.into_values().collect(),
        actions: actions_map.into_values().collect(),
        builders: builders_map.into_values().collect(),
        enums: enums_map.into_values().collect(),
    }
}

fn build_fluent_modifier_from_native_invocation_or_existing(
    rx: &str,
    inv: &InvocationSchema,
    bundle: &PluginSchemaBundle,
) -> FluentModifierSchema {
    for ctor in &bundle.invocations {
        if let Some(found) = ctor
            .fluent_modifiers
            .iter()
            .find(|m| m.receiver_type == rx && m.method_name == inv.callable.public_name)
        {
            return found.clone();
        }
    }
    build_fluent_modifier_from_native_invocation(rx, inv)
}

fn project_overloads_to_fluent_params(
    overloads: &[InvocationVariantSchema],
    bundle: &PluginSchemaBundle,
) -> Vec<super::FluentParamSchema> {
    let min_required = overloads
        .iter()
        .map(|ov| {
            ov.params
                .iter()
                .rposition(|p| p.omission.is_required())
                .map_or(0, |idx| idx + 1)
        })
        .min()
        .unwrap_or(0);
    let max_params = overloads.iter().map(|ov| ov.params.len()).max().unwrap_or(0);

    let mut out = Vec::with_capacity(max_params);
    for idx in 0..max_params {
        let Some((owner_ov, pdecl)) = overloads
            .iter()
            .find_map(|ov| ov.params.get(idx).map(|p| (ov, p)))
        else {
            continue;
        };

        let single_prop = owner_ov.projections.iter().find_map(|proj| match &proj.projection {
            ArgProjection::Single { param } if param.index() == idx => Some(&proj.property),
            _ => None,
        });

        let kind = project_param_decl_to_fluent_kind(pdecl, single_prop, bundle);
        let optional = pdecl.omission.is_omittable() || idx >= min_required;
        let nullable = matches!(pdecl.domain, ValueDomain::Optional(_))
            || pdecl.type_name.ends_with('?')
            || overloads.iter().any(|ov| {
                ov.params.get(idx).is_some_and(|p| {
                    matches!(p.domain, ValueDomain::Optional(_)) || p.type_name.ends_with('?')
                })
            });

        out.push(super::FluentParamSchema {
            name: pdecl.names.display_label.clone(),
            kind,
            optional,
            nullable,
        });
    }
    out
}

fn project_param_decl_to_fluent_kind(
    pdecl: &ParamDecl,
    prop: Option<&PropertySchema>,
    bundle: &PluginSchemaBundle,
) -> super::FluentParamKind {
    let raw_type = pdecl.type_name.trim().trim_end_matches('?').trim();

    if raw_type == "Duration" {
        return super::FluentParamKind::Duration;
    }
    if let Some(p) = prop {
        return project_property_to_fluent_kind(p, Some(raw_type), bundle);
    }

    match &pdecl.domain {
        ValueDomain::Bool => super::FluentParamKind::Bool,
        ValueDomain::Int => super::FluentParamKind::Int,
        ValueDomain::Float => super::FluentParamKind::Float,
        ValueDomain::String => map_string_or_handle_type(raw_type, super::AssetHint::None, bundle),
        ValueDomain::Enum(er) => super::FluentParamKind::Enum {
            enum_names: vec![er.0.clone()],
        },
        ValueDomain::Optional(inner) => project_property_to_fluent_kind(inner, Some(raw_type), bundle),
        _ => super::FluentParamKind::Any,
    }
}

fn project_property_to_fluent_kind(
    prop: &PropertySchema,
    raw_type_name: Option<&str>,
    bundle: &PluginSchemaBundle,
) -> super::FluentParamKind {
    if matches!(prop.subtype, PropertySubType::DurationSec { .. })
        || raw_type_name == Some("Duration")
    {
        return super::FluentParamKind::Duration;
    }

    let hint = subtype_to_legacy_asset_hint(&prop.subtype);
    match &prop.domain {
        ValueDomain::Bool => super::FluentParamKind::Bool,
        ValueDomain::Int => super::FluentParamKind::Int,
        ValueDomain::Float => super::FluentParamKind::Float,
        ValueDomain::Enum(er) => super::FluentParamKind::Enum {
            enum_names: vec![er.0.clone()],
        },
        ValueDomain::Union { members } => {
            let mut enum_names = Vec::new();
            let mut all_enums = !members.is_empty();
            for m in members {
                if let ValueDomain::Enum(er) = &m.schema.domain {
                    if !enum_names.contains(&er.0) {
                        enum_names.push(er.0.clone());
                    }
                } else {
                    all_enums = false;
                }
            }
            if all_enums && !enum_names.is_empty() {
                super::FluentParamKind::Enum { enum_names }
            } else {
                super::FluentParamKind::Any
            }
        }
        ValueDomain::Optional(inner) => {
            let inner_hint = if !matches!(hint, super::AssetHint::None) {
                hint
            } else {
                subtype_to_legacy_asset_hint(&inner.subtype)
            };
            if matches!(inner.domain, ValueDomain::String) {
                if let Some(rt) = raw_type_name {
                    return map_string_or_handle_type(rt, inner_hint, bundle);
                }
                return super::FluentParamKind::String {
                    asset_hint: inner_hint,
                };
            }
            project_property_to_fluent_kind(inner, raw_type_name, bundle)
        }
        ValueDomain::Struct(sr) => {
            if let Some(rt) = raw_type_name
                && rt == sr.as_str()
                && sr.as_str() == "Actor"
            {
                return super::FluentParamKind::Handle {
                    type_name: sr.0.clone(),
                };
            }
            super::FluentParamKind::Any
        }
        ValueDomain::String => {
            if let Some(rt) = raw_type_name {
                map_string_or_handle_type(rt, hint, bundle)
            } else {
                super::FluentParamKind::String { asset_hint: hint }
            }
        }
        _ => super::FluentParamKind::Any,
    }
}

fn map_string_or_handle_type(
    raw_type: &str,
    hint: super::AssetHint,
    bundle: &PluginSchemaBundle,
) -> super::FluentParamKind {
    match raw_type {
        "String" | "TextTemplate" => super::FluentParamKind::String { asset_hint: hint },
        "Module" => super::FluentParamKind::String {
            asset_hint: if matches!(hint, super::AssetHint::None) {
                super::AssetHint::Script
            } else {
                hint
            },
        },
        "Any" | "Function" | "Unit" | "Never" | "" => super::FluentParamKind::Any,
        other if other.contains("->")
            || other.contains('<')
            || other.contains('|')
            || other.starts_with("__")
            || other.len() == 1 =>
        {
            super::FluentParamKind::Any
        }
        other if bundle.enums.contains_key(&EnumSchemaRef::from(other)) => {
            super::FluentParamKind::Enum {
                enum_names: vec![other.to_owned()],
            }
        }
        other => super::FluentParamKind::Handle {
            type_name: other.to_owned(),
        },
    }
}

fn subtype_to_legacy_asset_hint(subtype: &PropertySubType) -> super::AssetHint {
    match subtype {
        PropertySubType::AssetPath(kind) => match kind {
            AssetKind::Texture => super::AssetHint::Texture,
            AssetKind::Character => super::AssetHint::Character,
            AssetKind::Music => super::AssetHint::Music,
            AssetKind::Sfx => super::AssetHint::Sfx,
            AssetKind::Voice => super::AssetHint::Voice,
            AssetKind::Script => super::AssetHint::Script,
            AssetKind::Stage => super::AssetHint::Stage,
            AssetKind::Movie => super::AssetHint::Movie,
            AssetKind::Shader => super::AssetHint::Effect,
            AssetKind::Font | AssetKind::Model3d => super::AssetHint::None,
        },
        PropertySubType::ScopedCatalog(ScopedCatalogQuery::CharacterPose { .. }) => {
            super::AssetHint::CharacterPose
        }
        PropertySubType::ScopedCatalog(ScopedCatalogQuery::CharacterMotion { .. }) => {
            super::AssetHint::CharacterMotion
        }
        PropertySubType::CatalogSymbol(
            CatalogDomain::PostProcessEffect | CatalogDomain::ShaderEffect,
        ) => super::AssetHint::Effect,
        PropertySubType::CatalogSymbol(CatalogDomain::CharacterId) => super::AssetHint::Character,
        PropertySubType::CatalogSymbol(CatalogDomain::StageId) => super::AssetHint::Stage,
        _ => super::AssetHint::None,
    }
}

// ---------------------------------------------------------------------------
// Attribute Parsing Helpers (`@:fluent`, `@:range`, `@:asset`, `@:colorSlice`, etc.)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ParsedFluentAttr {
    label: Option<String>,
    group: Option<String>,
    order: Option<i32>,
    pinned: Option<bool>,
    cardinality: Option<FluentCardinality>,
}

struct ParsedColorSliceAttr {
    id: String,
    label: String,
    start: u16,
    channels: usize,
    linear: bool,
    hdr: bool,
    encoding: ColorEncoding,
    alpha: bool,
}

struct ParsedProjectAttr {
    id: String,
    params: Vec<u16>,
    label: Option<String>,
    subtype: Option<PropertySubType>,
    record_schema: Option<String>,
}

#[derive(Default)]
struct ParsedRangeAttr {
    hard_min: Option<(f64, bool)>,
    hard_max: Option<(f64, bool)>,
    soft_min: Option<(f64, bool)>,
    soft_max: Option<(f64, bool)>,
    step: Option<(f64, bool)>,
    precision: Option<u8>,
    unit: Option<PropertyUnit>,
}

#[derive(Default)]
struct ParsedDeclAttrs {
    is_statement_commit: bool,
    label: Option<String>,
    tooltip: Option<String>,
    placeholder: Option<String>,
    icon: Option<String>,
    group: Option<String>,
    order: Option<i32>,
    fluent: Option<ParsedFluentAttr>,
    range: Option<ParsedRangeAttr>,
    asset_subtype: Option<PropertySubType>,
    explicit_subtype: Option<PropertySubType>,
    scoped_catalog: Option<ScopedCatalogQuery>,
    seed: Option<PropertyLiteral>,
    quick_picks: Vec<QuickPickSpec>,
    visible_when: Option<ConditionExpr>,
    enabled_when: Option<ConditionExpr>,
    active_when: Option<ConditionExpr>,
    empty_policy: Option<EmptyContainerPolicy>,
    record_semantics: Option<RecordSemantics>,
    drawer: Option<String>,
    role: Option<CallableRole>,
    preview: Option<PreviewCapability>,
    color_slices: Vec<ParsedColorSliceAttr>,
    projects: Vec<ParsedProjectAttr>,
}

impl ParsedDeclAttrs {
    fn from_attributes(attributes: &[Attribute]) -> Self {
        let mut out = Self::default();
        for attr in attributes {
            let (pos, named) = eval_attr_args(attr);
            match attr.name.as_str() {
                "statementCommit" => out.is_statement_commit = true,
                "label" => {
                    if let Some(s) = pos
                        .first()
                        .or_else(|| named.get("text"))
                        .and_then(attr_as_str)
                    {
                        out.label = Some(s.to_owned());
                    }
                    if let Some(s) = named.get("tooltip").and_then(attr_as_str) {
                        out.tooltip = Some(s.to_owned());
                    }
                    if let Some(s) = named.get("placeholder").and_then(attr_as_str) {
                        out.placeholder = Some(s.to_owned());
                    }
                    if let Some(s) = named.get("icon").and_then(attr_as_str) {
                        out.icon = Some(s.to_owned());
                    }
                }
                "group" => {
                    if let Some(s) = pos
                        .first()
                        .or_else(|| named.get("name"))
                        .and_then(attr_as_str)
                    {
                        out.group = Some(s.to_owned());
                    }
                    if let Some(ord) = named.get("order").and_then(attr_as_i64) {
                        out.order = i32::try_from(ord).ok();
                    }
                }
                "fluent" => {
                    let mut fl = ParsedFluentAttr {
                        label: named.get("label").and_then(attr_as_str).map(str::to_owned),
                        group: named.get("group").and_then(attr_as_str).map(str::to_owned),
                        order: named
                            .get("order")
                            .and_then(attr_as_i64)
                            .and_then(|v| i32::try_from(v).ok()),
                        pinned: named.get("pinned").and_then(attr_as_bool),
                        cardinality: None,
                    };
                    if let Some(card_sym) = named.get("cardinality").and_then(attr_as_sym_or_str) {
                        fl.cardinality = Some(match card_sym {
                            "orderedList" => FluentCardinality::OrderedList,
                            "sequential" => FluentCardinality::Sequential,
                            "exclusiveGroup" => {
                                let g = named
                                    .get("exclusiveGroup")
                                    .and_then(attr_as_str)
                                    .filter(|s| !s.trim().is_empty())
                                    .unwrap_or("default");
                                FluentCardinality::ExclusiveGroup(g.to_owned())
                            }
                            _ => FluentCardinality::Singleton,
                        });
                    }
                    out.fluent = Some(fl);
                }
                "range" => {
                    out.range = Some(parse_range_attr(&pos, &named));
                }
                "asset" => {
                    if let Some(kind) = pos
                        .first()
                        .or_else(|| named.get("kind"))
                        .and_then(attr_as_sym_or_str)
                    {
                        out.asset_subtype = parse_asset_or_catalog_subtype(kind);
                    }
                }
                "subtype" => {
                    if let Some(kind) = pos
                        .first()
                        .or_else(|| named.get("kind"))
                        .and_then(attr_as_sym_or_str)
                    {
                        out.explicit_subtype = parse_subtype_with_opts(kind, &named);
                    }
                }
                "scopedCatalog" => {
                    if let Some(kind) = pos
                        .first()
                        .or_else(|| named.get("kind"))
                        .and_then(attr_as_sym_or_str)
                        && let Some(source) = pos
                            .get(1)
                            .or_else(|| named.get("source"))
                            .and_then(attr_as_str)
                    {
                        let path = RelativePropPath::from(source);
                        out.scoped_catalog = match kind {
                            "characterPose" => {
                                Some(ScopedCatalogQuery::CharacterPose { actor_source: path })
                            }
                            "characterMotion" => {
                                Some(ScopedCatalogQuery::CharacterMotion { actor_source: path })
                            }
                            "stageElement" => {
                                let elem = match named
                                    .get("elementKind")
                                    .and_then(attr_as_sym_or_str)
                                    .unwrap_or("anchor")
                                {
                                    "camera" => StageElementKind::Camera,
                                    "light" => StageElementKind::Light,
                                    "prop" => StageElementKind::Prop,
                                    _ => StageElementKind::Anchor,
                                };
                                Some(ScopedCatalogQuery::StageElement {
                                    stage_source: path,
                                    element_kind: elem,
                                })
                            }
                            _ => None,
                        };
                    }
                }
                "seed" => {
                    if let Some(val) = pos.first().or_else(|| named.get("value")) {
                        out.seed = Some(attr_const_to_property_literal(val));
                    }
                }
                "quickPicks" => {
                    let items: Vec<&AttrConstValue> = if !pos.is_empty() {
                        pos.iter().collect()
                    } else if let Some(AttrConstValue::List(list) | AttrConstValue::Tuple(list)) =
                        named.get("values")
                    {
                        list.iter().collect()
                    } else {
                        Vec::new()
                    };
                    for item in items {
                        let lit = attr_const_to_property_literal(item);
                        let label = format_property_literal_chip(&lit);
                        out.quick_picks.push(QuickPickSpec {
                            label,
                            value: lit,
                            badge: None,
                        });
                    }
                }
                "visibleWhen" => out.visible_when = parse_condition_attr(&pos, &named),
                "enabledWhen" => out.enabled_when = parse_condition_attr(&pos, &named),
                "activeWhen" => out.active_when = parse_condition_attr(&pos, &named),
                "emptyPolicy" => {
                    if let Some(pol) = pos
                        .first()
                        .or_else(|| named.get("policy"))
                        .and_then(attr_as_sym_or_str)
                    {
                        out.empty_policy = Some(match pol {
                            "pruneIfEquivalentToAbsent" => {
                                EmptyContainerPolicy::PruneIfEquivalentToAbsent
                            }
                            _ => EmptyContainerPolicy::Preserve,
                        });
                    }
                    if let Some(sem) = named.get("semantics").and_then(attr_as_sym_or_str) {
                        out.record_semantics = Some(match sem {
                            "sparseMerge" => RecordSemantics::SparseMerge,
                            "replaceWithDefaults" => RecordSemantics::ReplaceWithDefaults,
                            _ => RecordSemantics::Complete,
                        });
                    }
                }
                "drawer" => {
                    if let Some(id) = pos
                        .first()
                        .or_else(|| named.get("id"))
                        .and_then(attr_as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        out.drawer = Some(id.to_owned());
                    }
                }
                "role" => {
                    if let Some(r) = pos
                        .first()
                        .or_else(|| named.get("kind"))
                        .and_then(attr_as_sym_or_str)
                    {
                        out.role = Some(parse_callable_role(r));
                    }
                }
                "preview" => {
                    if let Some(m) = pos
                        .first()
                        .or_else(|| named.get("mode"))
                        .and_then(attr_as_sym_or_str)
                    {
                        out.preview = Some(parse_preview_mode(m));
                    }
                }
                "colorSlice" => {
                    if let Some(slice) = parse_color_slice_attr(&pos, &named) {
                        out.color_slices.push(slice);
                    }
                }
                "project" => {
                    if let Some(proj) = parse_project_attr(&pos, &named) {
                        out.projects.push(proj);
                    }
                }
                _ => {}
            }
        }
        out
    }
}

fn eval_attr_args(attr: &Attribute) -> (Vec<AttrConstValue>, BTreeMap<String, AttrConstValue>) {
    let mut pos = Vec::new();
    let mut named = BTreeMap::new();
    for arg in &attr.arguments {
        if arg.trailing {
            continue;
        }
        let Ok(val) = eval_attribute_const_expr(&attr.name, &arg.value) else {
            continue;
        };
        if let Some(lbl) = &arg.label {
            named.insert(lbl.clone(), val);
        } else {
            pos.push(val);
        }
    }
    (pos, named)
}

fn attr_as_str(val: &AttrConstValue) -> Option<&str> {
    match val {
        AttrConstValue::String(s) => Some(s.as_str()),
        _ => None,
    }
}

fn attr_as_sym_or_str(val: &AttrConstValue) -> Option<&str> {
    match val {
        AttrConstValue::Symbol(s) | AttrConstValue::String(s) => Some(s.as_str()),
        _ => None,
    }
}

fn attr_as_bool(val: &AttrConstValue) -> Option<bool> {
    match val {
        AttrConstValue::Bool(b) => Some(*b),
        _ => None,
    }
}

fn attr_as_i64(val: &AttrConstValue) -> Option<i64> {
    match val {
        AttrConstValue::Int(v) => Some(*v),
        AttrConstValue::UInt(v) => i64::try_from(*v).ok(),
        _ => None,
    }
}

/// Converts numeric or duration `AttrConstValue` into `(f64_in_schema_units, is_duration_ms)`.
fn attr_as_schema_scalar(val: &AttrConstValue) -> Option<(f64, bool)> {
    match val {
        AttrConstValue::Int(v) => Some((*v as f64, false)),
        AttrConstValue::UInt(v) => Some((*v as f64, false)),
        AttrConstValue::Float(v) if v.is_finite() => Some((*v, false)),
        AttrConstValue::Duration(d) => Some(((d.as_nanos() as f64) / 1_000_000.0, true)),
        _ => None,
    }
}

fn parse_range_attr(
    pos: &[AttrConstValue],
    named: &BTreeMap<String, AttrConstValue>,
) -> ParsedRangeAttr {
    let mut out = ParsedRangeAttr::default();
    if pos.len() == 2 {
        out.hard_min = attr_as_schema_scalar(&pos[0]);
        out.hard_max = attr_as_schema_scalar(&pos[1]);
    }
    if let Some(AttrConstValue::Tuple(pair) | AttrConstValue::List(pair)) = named.get("hard")
        && pair.len() == 2
    {
        out.hard_min = attr_as_schema_scalar(&pair[0]);
        out.hard_max = attr_as_schema_scalar(&pair[1]);
    }
    if let Some(v) = named.get("min").and_then(attr_as_schema_scalar) {
        out.hard_min = Some(v);
    }
    if let Some(v) = named.get("max").and_then(attr_as_schema_scalar) {
        out.hard_max = Some(v);
    }
    if let Some(AttrConstValue::Tuple(pair) | AttrConstValue::List(pair)) = named.get("soft")
        && pair.len() == 2
    {
        out.soft_min = attr_as_schema_scalar(&pair[0]);
        out.soft_max = attr_as_schema_scalar(&pair[1]);
    }
    if let Some(v) = named.get("softMin").and_then(attr_as_schema_scalar) {
        out.soft_min = Some(v);
    }
    if let Some(v) = named.get("softMax").and_then(attr_as_schema_scalar) {
        out.soft_max = Some(v);
    }
    out.step = named.get("step").and_then(attr_as_schema_scalar);
    out.precision = named
        .get("precision")
        .and_then(attr_as_i64)
        .and_then(|v| u8::try_from(v).ok());
    out.unit = named
        .get("unit")
        .and_then(attr_as_str)
        .map(parse_property_unit);
    out
}

fn parse_condition_attr(
    pos: &[AttrConstValue],
    named: &BTreeMap<String, AttrConstValue>,
) -> Option<ConditionExpr> {
    if let Some(is_set_path) = named.get("isSet").and_then(attr_as_str) {
        return Some(ConditionExpr::IsSet(RelativePropPath::from(is_set_path)));
    }
    let op = pos
        .first()
        .and_then(attr_as_sym_or_str)
        .or_else(|| named.get("op").and_then(attr_as_sym_or_str));
    let path_str = named
        .get("path")
        .and_then(attr_as_str)
        .or_else(|| pos.get(1).and_then(attr_as_str));

    if let Some(path_str) = path_str {
        let path = RelativePropPath::from(path_str);
        if let Some(eq_val) = named.get("eq") {
            return Some(ConditionExpr::Eq(
                path,
                attr_const_to_property_literal(eq_val),
            ));
        }
        if let Some(ne_val) = named.get("ne") {
            return Some(ConditionExpr::Ne(
                path,
                attr_const_to_property_literal(ne_val),
            ));
        }
        if let Some(gt_val) = named.get("gt")
            && let Some(num) = attr_const_to_numeric_literal(gt_val)
        {
            return Some(ConditionExpr::Gt(path, num));
        }
        if let Some(lt_val) = named.get("lt")
            && let Some(num) = attr_const_to_numeric_literal(lt_val)
        {
            return Some(ConditionExpr::Lt(path, num));
        }
        if let Some(var_name) = named.get("variant").and_then(attr_as_sym_or_str) {
            return Some(ConditionExpr::VariantIs(path, var_name.to_owned()));
        }

        let rhs = named.get("value").or_else(|| pos.get(2));
        return match op {
            Some("isSet") => Some(ConditionExpr::IsSet(path)),
            Some("eq") => rhs.map(|v| ConditionExpr::Eq(path, attr_const_to_property_literal(v))),
            Some("ne") => rhs.map(|v| ConditionExpr::Ne(path, attr_const_to_property_literal(v))),
            Some("gt") => rhs
                .and_then(attr_const_to_numeric_literal)
                .map(|n| ConditionExpr::Gt(path, n)),
            Some("lt") => rhs
                .and_then(attr_const_to_numeric_literal)
                .map(|n| ConditionExpr::Lt(path, n)),
            Some("variantIs") => rhs
                .and_then(attr_as_sym_or_str)
                .map(|v| ConditionExpr::VariantIs(path, v.to_owned())),
            _ => None,
        };
    }
    None
}

fn parse_color_slice_attr(
    pos: &[AttrConstValue],
    named: &BTreeMap<String, AttrConstValue>,
) -> Option<ParsedColorSliceAttr> {
    let start_i64 = named
        .get("start")
        .or_else(|| pos.first())
        .and_then(attr_as_i64)
        .unwrap_or(0);
    let start = u16::try_from(start_i64).ok()?;
    let channels = match named.get("channels").and_then(attr_as_i64) {
        Some(3) => 3,
        Some(4) => 4,
        None => {
            if named.get("alpha").and_then(attr_as_bool) == Some(false) {
                3
            } else {
                4
            }
        }
        _ => return None,
    };
    let alpha = named
        .get("alpha")
        .and_then(attr_as_bool)
        .unwrap_or(channels == 4);
    let linear = named.get("space").and_then(attr_as_sym_or_str) == Some("linear");
    let hdr = named.get("hdr").and_then(attr_as_bool).unwrap_or(false);
    let encoding = match named.get("encoding").and_then(attr_as_sym_or_str) {
        Some("float01") => ColorEncoding::Float01,
        Some("hexString") => ColorEncoding::HexString,
        _ => ColorEncoding::Byte255,
    };
    let id = named
        .get("id")
        .and_then(attr_as_str)
        .unwrap_or("color")
        .to_owned();
    let label = named
        .get("label")
        .and_then(attr_as_str)
        .map_or_else(|| humanize_ident(&id), str::to_owned);

    Some(ParsedColorSliceAttr {
        id,
        label,
        start,
        channels,
        linear,
        hdr,
        encoding,
        alpha,
    })
}

fn parse_project_attr(
    pos: &[AttrConstValue],
    named: &BTreeMap<String, AttrConstValue>,
) -> Option<ParsedProjectAttr> {
    let id = pos
        .first()
        .or_else(|| named.get("id"))
        .and_then(attr_as_str)?
        .to_owned();
    let mut params = Vec::new();
    if let Some(AttrConstValue::Tuple(list) | AttrConstValue::List(list)) =
        named.get("params").or_else(|| pos.get(1))
    {
        for item in list {
            let idx = u16::try_from(attr_as_i64(item)?).ok()?;
            params.push(idx);
        }
    } else if let Some(single) = named.get("param").or_else(|| pos.get(1)) {
        let idx = u16::try_from(attr_as_i64(single)?).ok()?;
        params.push(idx);
    }
    if params.is_empty() {
        return None;
    }
    let label = named.get("label").and_then(attr_as_str).map(str::to_owned);
    let subtype = named
        .get("subtype")
        .and_then(attr_as_sym_or_str)
        .and_then(|s| parse_subtype_name(s).or_else(|| parse_asset_or_catalog_subtype(s)));
    let record_schema = named
        .get("schema")
        .and_then(attr_as_sym_or_str)
        .map(str::to_owned);

    Some(ParsedProjectAttr {
        id,
        params,
        label,
        subtype,
        record_schema,
    })
}

fn build_property_from_parsed_attrs(
    id: &str,
    label: String,
    default_order: i32,
    domain: ValueDomain,
    base_subtype: PropertySubType,
    doc: Option<String>,
    attrs: &ParsedDeclAttrs,
) -> PropertySchema {
    let mut subtype = base_subtype;
    if let Some(sub) = &attrs.explicit_subtype {
        subtype = sub.clone();
    }
    if let Some(asset_sub) = &attrs.asset_subtype {
        subtype = asset_sub.clone();
    }
    if let Some(scoped) = &attrs.scoped_catalog {
        subtype = PropertySubType::ScopedCatalog(scoped.clone());
    }

    let is_int = domain.is_integer_only()
        || matches!(&domain, ValueDomain::Optional(inner) if inner.domain.is_integer_only());
    let is_dur = matches!(subtype, PropertySubType::DurationSec { .. });

    let numeric = attrs.range.as_ref().and_then(|r| {
        let hmin = r.hard_min.map(|(v, _)| v);
        let hmax = r.hard_max.map(|(v, _)| v);
        let smin = r.soft_min.map(|(v, _)| v).or(hmin);
        let smax = r.soft_max.map(|(v, _)| v).or(hmax);
        let default_step = if is_int {
            1.0
        } else if is_dur {
            10.0
        } else {
            0.01
        };
        let raw_step = r.step.map_or(default_step, |(v, _)| v);
        let step = if is_int {
            raw_step.round().max(1.0)
        } else if raw_step > 0.0 && raw_step.is_finite() {
            raw_step
        } else {
            default_step
        };
        let precision = if is_int {
            Some(0)
        } else {
            r.precision
        };
        let unit = r.unit.unwrap_or(if is_dur {
            PropertyUnit::Milliseconds
        } else {
            subtype_default_unit(&subtype)
        });
        let range = NumericRange {
            soft_min: smin,
            soft_max: smax,
            hard_min: hmin,
            hard_max: hmax,
            step,
            precision,
            unit,
        };
        range.validate().ok()?;
        if is_int && range.validate_for_integer_domain().is_err() {
            return None;
        }
        Some(NumericPolicy::authoring_only(range))
    });

    let final_domain = match domain {
        ValueDomain::Optional(mut inner) => {
            if matches!(inner.subtype, PropertySubType::None)
                && !matches!(subtype, PropertySubType::None)
            {
                inner.subtype = subtype.clone();
            }
            ValueDomain::Optional(inner)
        }
        other => other,
    };

    PropertySchema {
        id: id.to_owned(),
        domain: final_domain,
        subtype,
        numeric,
        empty_container_policy: attrs.empty_policy.unwrap_or(EmptyContainerPolicy::Preserve),
        meta: UiMeta {
            label,
            section: attrs.group.clone(),
            tooltip: doc,
            placeholder: attrs.placeholder.clone(),
            order: attrs.order.unwrap_or(default_order),
            suggested_value: attrs.seed.clone(),
            allow_driver: true,
            expression_modes: vec![ExpressionMode::Immediate],
            preview: attrs.preview.unwrap_or(PreviewCapability::None),
            quick_picks: attrs.quick_picks.clone(),
            visible_when: attrs.visible_when.clone(),
            enabled_when: attrs.enabled_when.clone(),
            active_when: attrs.active_when.clone(),
            custom_drawer: attrs.drawer.clone(),
            ..UiMeta::default()
        },
    }
}

enum IndexMapLookup<'a> {
    Empty,
    Bundle(&'a PluginSchemaBundle),
}

impl IndexMapLookup<'_> {
    fn has_enum(&self, name: &str) -> bool {
        match self {
            Self::Empty => false,
            Self::Bundle(b) => b.enums.contains_key(&EnumSchemaRef::from(name)),
        }
    }

    fn has_struct(&self, name: &str) -> bool {
        match self {
            Self::Empty => false,
            Self::Bundle(b) => b.structs.contains_key(&StructSchemaRef::from(name)),
        }
    }
}

fn ast_type_to_value_domain(
    ty: &TypeExpr,
    lookup: &IndexMapLookup<'_>,
) -> (ValueDomain, PropertySubType) {
    match &ty.kind {
        TypeExprKind::Nullable(inner) => {
            let (dom, sub) = ast_type_to_value_domain(inner, lookup);
            let mut inner_prop = PropertySchema::new("value", dom);
            inner_prop.subtype = sub.clone();
            (ValueDomain::Optional(Box::new(inner_prop)), sub)
        }
        TypeExprKind::Applied { name, arguments } if name == "Optional" && arguments.len() == 1 => {
            let (dom, sub) = ast_type_to_value_domain(&arguments[0], lookup);
            let mut inner_prop = PropertySchema::new("value", dom);
            inner_prop.subtype = sub.clone();
            (ValueDomain::Optional(Box::new(inner_prop)), sub)
        }
        TypeExprKind::Applied { name, arguments } if name == "List" && arguments.len() == 1 => {
            let (dom, sub) = ast_type_to_value_domain(&arguments[0], lookup);
            let mut item = PropertySchema::new("item", dom);
            item.subtype = sub;
            (
                ValueDomain::List {
                    item: Box::new(item),
                    min_len: None,
                    max_len: None,
                },
                PropertySubType::None,
            )
        }
        TypeExprKind::List(elem) => {
            let (dom, sub) = ast_type_to_value_domain(elem, lookup);
            let mut item = PropertySchema::new("item", dom);
            item.subtype = sub;
            (
                ValueDomain::List {
                    item: Box::new(item),
                    min_len: None,
                    max_len: None,
                },
                PropertySubType::None,
            )
        }
        TypeExprKind::Named(name) => match name.as_str() {
            "Dim" | "LiveDim" => (
                ValueDomain::Dimension,
                PropertySubType::Dimension(DimensionConstraints::size()),
            ),
            "Bool" => (ValueDomain::Bool, PropertySubType::None),
            "Int" | "UInt" => (ValueDomain::Int, PropertySubType::None),
            "Float" => (ValueDomain::Float, PropertySubType::None),
            "Percent" => (ValueDomain::Float, PropertySubType::Percentage),
            "Duration" => (
                ValueDomain::Float,
                PropertySubType::DurationSec {
                    literal_syntax: DurationSyntax::HksSuffixed,
                },
            ),
            "String" => (ValueDomain::String, PropertySubType::None),
            "TextTemplate" => (ValueDomain::String, PropertySubType::MarkupText),
            "Module" => (
                ValueDomain::String,
                PropertySubType::AssetPath(AssetKind::Script),
            ),
            other if lookup.has_enum(other) => {
                let sub = if other == "Easing" {
                    PropertySubType::Easing
                } else {
                    PropertySubType::None
                };
                (ValueDomain::Enum(EnumSchemaRef::from(other)), sub)
            }
            other if lookup.has_struct(other) => {
                (ValueDomain::Struct(StructSchemaRef::from(other)), PropertySubType::None)
            }
            _ => (ValueDomain::String, PropertySubType::None),
        },
        TypeExprKind::Tuple(items) if (2..=4).contains(&items.len()) => {
            let all_int = items
                .iter()
                .all(|t| matches!(&t.kind, TypeExprKind::Named(n) if n == "Int" || n == "UInt"));
            let all_float = items
                .iter()
                .all(|t| matches!(&t.kind, TypeExprKind::Named(n) if n == "Float" || n == "Percent"));
            if all_int {
                (
                    ValueDomain::VecN {
                        dim: items.len() as u8,
                        scalar: ScalarKind::Int,
                    },
                    PropertySubType::None,
                )
            } else if all_float {
                (
                    ValueDomain::VecN {
                        dim: items.len() as u8,
                        scalar: ScalarKind::Float,
                    },
                    PropertySubType::None,
                )
            } else {
                (ValueDomain::String, PropertySubType::None)
            }
        }
        TypeExprKind::Union(arms) => {
            if ast_union_is_dim(arms) || ast_union_is_live_dim(arms) {
                return (
                    ValueDomain::Dimension,
                    PropertySubType::Dimension(DimensionConstraints::size()),
                );
            }
            let non_unit: Vec<&TypeExpr> = arms
                .iter()
                .filter(|a| !matches!(a.kind, TypeExprKind::Unit))
                .collect();
            if non_unit.len() >= 2 {
                let mut members = Vec::with_capacity(non_unit.len());
                let mut used = HashSet::new();
                for (idx, arm) in non_unit.into_iter().enumerate() {
                    let (dom, sub) = ast_type_to_value_domain(arm, lookup);
                    let raw = format_ast_type_spelling(arm);
                    let mut member_id = hiraku_script::runtime::snake_to_camel_case(&raw);
                    if member_id.is_empty() || !used.insert(member_id.clone()) {
                        member_id = format!("member{}", idx + 1);
                        used.insert(member_id.clone());
                    }
                    let label = humanize_ident(&raw);
                    let mut prop = PropertySchema::new(member_id.clone(), dom);
                    prop.subtype = sub;
                    prop.meta.label.clone_from(&label);
                    members.push(UnionMemberSchema {
                        member_id,
                        label,
                        schema: prop,
                    });
                }
                return (ValueDomain::Union { members }, PropertySubType::None);
            }
            (ValueDomain::String, PropertySubType::None)
        }
        _ => (ValueDomain::String, PropertySubType::None),
    }
}

// ---------------------------------------------------------------------------
// Shared Type Spelling, Literal Conversion & Display Helpers
// ---------------------------------------------------------------------------

fn resolve_manifest_type_name(ty: &ScriptType, manifest: &BuiltinManifest) -> Option<String> {
    let symbols = manifest.symbols();
    match ty {
        ScriptType::Named(sym) => symbols.resolve(*sym).map(str::to_owned),
        ScriptType::Enum { name, .. } | ScriptType::Struct { name, .. } => {
            symbols.resolve(*name).map(str::to_owned)
        }
        ScriptType::Unit => Some("Unit".into()),
        ScriptType::Never => Some("Never".into()),
        ScriptType::Bool => Some("Bool".into()),
        ScriptType::Int => Some("Int".into()),
        ScriptType::UInt => Some("UInt".into()),
        ScriptType::Float => Some("Float".into()),
        ScriptType::Duration => Some("Duration".into()),
        ScriptType::String => Some("String".into()),
        ScriptType::TextTemplate => Some("TextTemplate".into()),
        ScriptType::Module => Some("Module".into()),
        ScriptType::Task => Some("Task".into()),
        ScriptType::Any => Some("Any".into()),
        ScriptType::Function => Some("() -> Unit".into()),
        ScriptType::TypeParameter(sym) => symbols.resolve(*sym).map(str::to_owned),
        _ => None,
    }
}

fn format_script_type_spelling(
    callable: &CallableKey,
    idx: usize,
    ty: &ScriptType,
    manifest: &BuiltinManifest,
) -> String {
    if callable.domain == ScriptDomain::Story {
        if callable.module.as_deref() == Some("story")
            && matches!(callable.public_name.as_str(), "input" | "withInput")
            && idx == 0
        {
            return "InputPatch".into();
        }
        if callable.module.as_deref() == Some("story")
            && callable.public_name == "goto"
            && idx == 1
        {
            return "NavigationOptions?".into();
        }
    }
    format_script_type_inner(ty, manifest)
}

fn ast_type_is_dim(ty: &TypeExpr) -> bool {
    match &ty.kind {
        TypeExprKind::Named(name) => name == "Dim",
        TypeExprKind::Union(arms) => ast_union_is_dim(arms),
        _ => false,
    }
}

fn ast_union_is_dim(arms: &[TypeExpr]) -> bool {
    let non_unit: Vec<&TypeExpr> = arms
        .iter()
        .filter(|a| !matches!(a.kind, TypeExprKind::Unit))
        .collect();
    non_unit.len() == 3
        && non_unit
            .iter()
            .any(|a| matches!(&a.kind, TypeExprKind::Named(n) if n == "Int"))
        && non_unit
            .iter()
            .any(|a| matches!(&a.kind, TypeExprKind::Named(n) if n == "Float"))
        && non_unit
            .iter()
            .any(|a| matches!(&a.kind, TypeExprKind::Named(n) if n == "Length"))
}

fn ast_type_is_dim_getter(ty: &TypeExpr) -> bool {
    matches!(
        &ty.kind,
        TypeExprKind::Function {
            contexts,
            receiver: None,
            parameters,
            result,
        } if contexts.is_empty() && parameters.is_empty() && ast_type_is_dim(result)
    )
}

fn ast_union_is_live_dim(arms: &[TypeExpr]) -> bool {
    let non_unit: Vec<&TypeExpr> = arms
        .iter()
        .filter(|a| !matches!(a.kind, TypeExprKind::Unit))
        .collect();
    if non_unit.len() == 2 {
        return (ast_type_is_dim(non_unit[0]) && ast_type_is_dim_getter(non_unit[1]))
            || (ast_type_is_dim(non_unit[1]) && ast_type_is_dim_getter(non_unit[0]));
    }
    if non_unit.len() == 4 {
        return non_unit
            .iter()
            .any(|a| matches!(&a.kind, TypeExprKind::Named(n) if n == "Int"))
            && non_unit
                .iter()
                .any(|a| matches!(&a.kind, TypeExprKind::Named(n) if n == "Float"))
            && non_unit
                .iter()
                .any(|a| matches!(&a.kind, TypeExprKind::Named(n) if n == "Length"))
            && non_unit.iter().any(|a| ast_type_is_dim_getter(a));
    }
    false
}

fn ast_type_is_live_dim(ty: &TypeExpr) -> bool {
    match &ty.kind {
        TypeExprKind::Named(name) => name == "LiveDim",
        TypeExprKind::Nullable(inner) => ast_type_is_live_dim(inner),
        TypeExprKind::Applied { name, arguments } if name == "Optional" && arguments.len() == 1 => {
            ast_type_is_live_dim(&arguments[0])
        }
        TypeExprKind::Union(arms) => ast_union_is_live_dim(arms),
        _ => false,
    }
}

fn format_script_type_inner(ty: &ScriptType, manifest: &BuiltinManifest) -> String {
    if is_live_dim_script_type(ty, manifest) {
        return "LiveDim".into();
    }
    if let Some(inner) = unwrap_hks_bindable_type(ty) {
        return format!("Bindable<{}>", format_script_type_inner(inner, manifest));
    }
    if is_dim_script_type(ty, manifest) {
        return "Dim".into();
    }
    if let Some(simple) = resolve_manifest_type_name(ty, manifest) {
        return simple;
    }
    match ty {
        ScriptType::Optional(inner) => format!("{}?", format_script_type_inner(inner, manifest)),
        ScriptType::List(inner) => format!("List<{}>", format_script_type_inner(inner, manifest)),
        ScriptType::Map(k, v) => format!(
            "Map<{}, {}>",
            format_script_type_inner(k, manifest),
            format_script_type_inner(v, manifest)
        ),
        ScriptType::TupleOf(items) => format!(
            "({})",
            items
                .iter()
                .map(|t| format_script_type_inner(t, manifest))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ScriptType::Union(arms) => arms
            .iter()
            .filter(|a| !matches!(a, ScriptType::Unit))
            .map(|t| format_script_type_inner(t, manifest))
            .collect::<Vec<_>>()
            .join(" | "),
        ScriptType::Callable {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            let params_str = parameters
                .iter()
                .map(|p| format_script_type_inner(p, manifest))
                .collect::<Vec<_>>()
                .join(", ");
            let ret_str = format_script_type_inner(result, manifest);
            let ctx_prefix = if contexts.is_empty() {
                String::new()
            } else {
                let ctx_str = contexts
                    .iter()
                    .map(|c| format_script_type_inner(c, manifest))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("@:context({ctx_str}) ")
            };
            if let Some(rx) = receiver {
                format!(
                    "{}{}.({}) -> {}",
                    ctx_prefix,
                    format_script_type_inner(rx, manifest),
                    params_str,
                    ret_str
                )
            } else {
                format!("{ctx_prefix}({params_str}) -> {ret_str}")
            }
        }
        ScriptType::Record(_) | ScriptType::PartialRecord(_) => "Record".into(),
        _ => "Any".into(),
    }
}

fn format_ast_type_spelling(ty: &TypeExpr) -> String {
    match &ty.kind {
        TypeExprKind::Unit => "Unit".into(),
        TypeExprKind::Named(name) => name.clone(),
        TypeExprKind::Nullable(inner) => format!("{}?", format_ast_type_spelling(inner)),
        TypeExprKind::List(inner) => format!("List<{}>", format_ast_type_spelling(inner)),
        TypeExprKind::Tuple(items) => format!(
            "({})",
            items
                .iter()
                .map(format_ast_type_spelling)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        TypeExprKind::Union(arms) => arms
            .iter()
            .map(format_ast_type_spelling)
            .collect::<Vec<_>>()
            .join(" | "),
        TypeExprKind::Applied { name, arguments } => {
            if name == "Optional" && arguments.len() == 1 {
                format!("{}?", format_ast_type_spelling(&arguments[0]))
            } else {
                format!(
                    "{}<{}>",
                    name,
                    arguments
                        .iter()
                        .map(format_ast_type_spelling)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
        }
        TypeExprKind::Function {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            let params_str = parameters
                .iter()
                .map(format_ast_type_spelling)
                .collect::<Vec<_>>()
                .join(", ");
            let ret_str = format_ast_type_spelling(result);
            let ctx_prefix = if contexts.is_empty() {
                String::new()
            } else {
                let ctx_str = contexts
                    .iter()
                    .map(format_ast_type_spelling)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("@:context({ctx_str}) ")
            };
            if let Some(rx) = receiver {
                format!(
                    "{}{}.({}) -> {}",
                    ctx_prefix,
                    format_ast_type_spelling(rx),
                    params_str,
                    ret_str
                )
            } else {
                format!("{ctx_prefix}({params_str}) -> {ret_str}")
            }
        }
        TypeExprKind::Member { object, name } => {
            format!("{}.{name}", format_ast_type_spelling(object))
        }
        TypeExprKind::Qualified { owner, .. } => format_ast_type_spelling(owner),
        TypeExprKind::Record(_) => "Record".into(),
    }
}

fn const_value_to_property_literal(cv: &ConstValue) -> PropertyLiteral {
    match cv {
        ConstValue::Unit | ConstValue::Null => PropertyLiteral::Null,
        ConstValue::Bool(b) => PropertyLiteral::bool(*b),
        ConstValue::Int(n) => PropertyLiteral::int(*n),
        ConstValue::UInt(n) => PropertyLiteral::uint(*n),
        ConstValue::Float(f) => PropertyLiteral::float(f.get()),
        ConstValue::Duration(d) => {
            PropertyLiteral::duration_ms((d.as_nanos() as f64) / 1_000_000.0)
        }
        ConstValue::String(s) => PropertyLiteral::string(s.clone()),
        ConstValue::EnumUnit(v) => PropertyLiteral::unit_enum(v.clone()),
        ConstValue::Tuple(items) => {
            let nums: Option<Vec<NumericLiteral>> = items
                .iter()
                .map(|i| const_value_to_property_literal(i).as_number())
                .collect();
            if let Some(vec_nums) = nums {
                PropertyLiteral::Vector(vec_nums)
            } else {
                PropertyLiteral::List(items.iter().map(const_value_to_property_literal).collect())
            }
        }
    }
}

fn attr_const_to_numeric_literal(val: &AttrConstValue) -> Option<NumericLiteral> {
    match val {
        AttrConstValue::Int(n) => Some(NumericLiteral::Int(*n)),
        AttrConstValue::UInt(n) => Some(NumericLiteral::UInt(*n)),
        AttrConstValue::Float(v) if v.is_finite() => {
            Some(NumericLiteral::Float(*v))
        }
        AttrConstValue::Duration(d) => {
            Some(NumericLiteral::DurationMs((d.as_nanos() as f64) / 1_000_000.0))
        }
        _ => None,
    }
}

fn attr_const_to_property_literal(val: &AttrConstValue) -> PropertyLiteral {
    if let Some(num) = attr_const_to_numeric_literal(val) {
        return PropertyLiteral::Number(num);
    }
    match val {
        AttrConstValue::Null => PropertyLiteral::Null,
        AttrConstValue::Bool(b) => PropertyLiteral::bool(*b),
        AttrConstValue::String(s) => PropertyLiteral::string(s.clone()),
        AttrConstValue::Symbol(s) => PropertyLiteral::unit_enum(s.clone()),
        AttrConstValue::Tuple(items) => {
            let nums: Option<Vec<NumericLiteral>> =
                items.iter().map(attr_const_to_numeric_literal).collect();
            if let Some(vec_nums) = nums {
                PropertyLiteral::Vector(vec_nums)
            } else {
                PropertyLiteral::List(items.iter().map(attr_const_to_property_literal).collect())
            }
        }
        AttrConstValue::List(items) => {
            PropertyLiteral::List(items.iter().map(attr_const_to_property_literal).collect())
        }
        AttrConstValue::Record(entries) => {
            let mut map = hiraku_script::IndexMap::new();
            for (k, v) in entries {
                map.insert(k.clone(), attr_const_to_property_literal(v));
            }
            PropertyLiteral::Record(map)
        }
        _ => PropertyLiteral::Null,
    }
}

fn format_property_literal_chip(lit: &PropertyLiteral) -> String {
    match lit {
        PropertyLiteral::Null => "null".into(),
        PropertyLiteral::Bool(b) => b.to_string(),
        PropertyLiteral::Number(NumericLiteral::Int(n)) => n.to_string(),
        PropertyLiteral::Number(NumericLiteral::UInt(n)) => n.to_string(),
        PropertyLiteral::Number(NumericLiteral::Float(v)) => format!("{v}"),
        PropertyLiteral::Number(NumericLiteral::DurationMs(ms)) => format!("{ms}ms"),
        PropertyLiteral::String(s) => s.clone(),
        PropertyLiteral::Enum { variant, .. } => format!(".{}", variant.trim_start_matches('.')),
        _ => "preset".into(),
    }
}

fn parse_callable_role(raw: &str) -> CallableRole {
    match raw {
        "trailingBody" => CallableRole::TrailingBody,
        "eventHandler" => CallableRole::EventHandler,
        "reactiveGetter" => CallableRole::ReactiveGetter,
        "contentBuilder" => CallableRole::ContentBuilder,
        _ => CallableRole::Ordinary,
    }
}

fn parse_preview_mode(raw: &str) -> PreviewCapability {
    match raw {
        "localOnly" => PreviewCapability::LocalOnly,
        "liveOverride" => PreviewCapability::LiveOverride,
        "debouncedReload" => PreviewCapability::DebouncedReload,
        "restartRequired" => PreviewCapability::RestartRequired,
        _ => PreviewCapability::None,
    }
}

fn parse_property_unit(raw: &str) -> PropertyUnit {
    match raw {
        "px" | "pixels" | "Pixels" => PropertyUnit::Pixels,
        "%" | "percent" | "Percent" => PropertyUnit::Percent,
        "deg" | "°" | "degrees" | "Degrees" => PropertyUnit::Degrees,
        "s" | "sec" | "seconds" | "Seconds" => PropertyUnit::Seconds,
        "ms" | "milliseconds" | "Milliseconds" => PropertyUnit::Milliseconds,
        "x" | "×" | "multiplier" | "Multiplier" => PropertyUnit::Multiplier,
        "ev" | "stops" | "Stops" => PropertyUnit::Stops,
        "m" | "meters" | "Meters" => PropertyUnit::Meters,
        _ => PropertyUnit::None,
    }
}

fn subtype_default_unit(sub: &PropertySubType) -> PropertyUnit {
    match sub {
        PropertySubType::Pixel => PropertyUnit::Pixels,
        PropertySubType::Percentage => PropertyUnit::Percent,
        PropertySubType::AngleDeg | PropertySubType::Vec3EulerDeg => PropertyUnit::Degrees,
        PropertySubType::DurationSec { .. } => PropertyUnit::Milliseconds,
        PropertySubType::Multiplier => PropertyUnit::Multiplier,
        _ => PropertyUnit::None,
    }
}

fn parse_subtype_name(raw: &str) -> Option<PropertySubType> {
    parse_subtype_with_opts(raw, &BTreeMap::new())
}

fn parse_subtype_with_opts(
    raw: &str,
    named: &BTreeMap<String, AttrConstValue>,
) -> Option<PropertySubType> {
    let alpha = named.get("alpha").and_then(attr_as_bool).unwrap_or(true);
    let hdr = named.get("hdr").and_then(attr_as_bool).unwrap_or(false);
    let encoding = match named.get("encoding").and_then(attr_as_sym_or_str) {
        Some("float01") => ColorEncoding::Float01,
        Some("hexString") => ColorEncoding::HexString,
        _ => ColorEncoding::Byte255,
    };
    let sub = match raw {
        "none" => PropertySubType::None,
        "factor" => PropertySubType::Factor,
        "percentage" => PropertySubType::Percentage,
        "angleDeg" => PropertySubType::AngleDeg,
        "durationSec" => PropertySubType::DurationSec {
            literal_syntax: DurationSyntax::HksSuffixed,
        },
        "pixel" => PropertySubType::Pixel,
        "multiplier" => PropertySubType::Multiplier,
        "colorSrgb" => PropertySubType::ColorSrgb { alpha, encoding },
        "colorLinear" => PropertySubType::ColorLinear {
            alpha,
            hdr,
            encoding,
        },
        "vec2Position" => PropertySubType::Vec2Position,
        "vec2Size" => PropertySubType::Vec2Size,
        "vec2Scale" => PropertySubType::Vec2Scale,
        "rectEdges4" => PropertySubType::RectEdges4,
        "vec3Position" => PropertySubType::Vec3Position,
        "vec3EulerDeg" => PropertySubType::Vec3EulerDeg,
        "markupText" => PropertySubType::MarkupText,
        "easing" => PropertySubType::Easing,
        _ => return None,
    };
    Some(sub)
}

fn parse_asset_or_catalog_subtype(raw: &str) -> Option<PropertySubType> {
    let sub = match raw {
        "texture" | "image" => PropertySubType::AssetPath(AssetKind::Texture),
        "character" => PropertySubType::AssetPath(AssetKind::Character),
        "characterPose" => PropertySubType::ScopedCatalog(ScopedCatalogQuery::CharacterPose {
            actor_source: RelativePropPath::from("../name"),
        }),
        "characterMotion" => PropertySubType::ScopedCatalog(ScopedCatalogQuery::CharacterMotion {
            actor_source: RelativePropPath::from("../name"),
        }),
        "music" | "bgm" => PropertySubType::AssetPath(AssetKind::Music),
        "sfx" | "audio" => PropertySubType::AssetPath(AssetKind::Sfx),
        "voice" => PropertySubType::AssetPath(AssetKind::Voice),
        "script" => PropertySubType::AssetPath(AssetKind::Script),
        "stage" => PropertySubType::AssetPath(AssetKind::Stage),
        "movie" | "video" => PropertySubType::AssetPath(AssetKind::Movie),
        "shader" => PropertySubType::AssetPath(AssetKind::Shader),
        "effect" => PropertySubType::CatalogSymbol(CatalogDomain::PostProcessEffect),
        "font" => PropertySubType::AssetPath(AssetKind::Font),
        "model3d" | "gltf" => PropertySubType::AssetPath(AssetKind::Model3d),
        _ => return None,
    };
    Some(sub)
}

fn humanize_ident(raw: &str) -> String {
    normalize_display_label(&hiraku_script::runtime::ident_to_display_label(raw))
}

fn normalize_display_label(raw: &str) -> String {
    raw.split_whitespace()
        .map(|word| {
            if word.eq_ignore_ascii_case("id") {
                "ID".to_owned()
            } else if word.eq_ignore_ascii_case("sfx") {
                "SFX".to_owned()
            } else if word.eq_ignore_ascii_case("ui") {
                "UI".to_owned()
            } else if word.eq_ignore_ascii_case("bgm") {
                "BGM".to_owned()
            } else {
                word.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod round3_schema_tests {
    use super::*;

    #[test]
    fn picture_transition_and_dissolve_are_independent_singleton_modifiers() {
        let bundle = universal_schema_bundle(ScriptDomain::Story);
        let bg_key = CallableKey::global(ScriptDomain::Story, "bg");
        let bg_inv = bundle.invocation(&bg_key).expect("bg invocation schema");

        let transition = bg_inv
            .fluent_modifier("transition")
            .expect("bg .transition modifier");
        let dissolve = bg_inv
            .fluent_modifier("dissolve")
            .expect("bg .dissolve modifier");

        assert_eq!(
            transition.cardinality,
            FluentCardinality::Singleton,
            "PictureShowBuilder .transition must be an independent Singleton, never grouped with .dissolve"
        );
        assert_eq!(
            dissolve.cardinality,
            FluentCardinality::Singleton,
            "PictureShowBuilder .dissolve must be an independent Singleton, never grouped with .transition"
        );
    }
}
