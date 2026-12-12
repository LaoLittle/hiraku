//! Read-only script API descriptions for editor and language-service integrations.
//!
//! These descriptions come from the same native registries and embedded HKS
//! modules used by the runtime. They do not instantiate a VM, grant capabilities,
//! or execute project source.

use hiraku_script::{BuiltinManifest, ScriptSource, ScriptType};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptDomain {
    Story,
    Ui,
}

impl ScriptDomain {
    /// Public native capabilities granted by the host to authored code in this
    /// domain. Privileged library capabilities are deliberately excluded.
    pub fn allows_capability(self, capability: &str) -> bool {
        self.capabilities().contains(&capability)
    }

    pub(crate) fn capabilities(self) -> &'static [&'static str] {
        match self {
            Self::Story => &["storage.story.blocking", "storage.read"],
            Self::Ui => &["storage.ui.queued", "storage.read"],
        }
    }
}

pub fn script_domain(path: &str) -> Option<ScriptDomain> {
    path.ends_with(".hks").then(|| {
        if hiraku_ui::is_ui_source_path(path) {
            ScriptDomain::Ui
        } else {
            ScriptDomain::Story
        }
    })
}

pub fn check_story_sources(sources: Vec<ScriptSource>) -> Vec<hiraku_script::Diagnostic> {
    check_story_sources_impl(sources, None)
}

/// Runs a trusted tooling pass with the same standard library and capability
/// policy as normal story compilation. Observations are valid only when this
/// check returns no error diagnostics; the pass never executes script code.
pub fn check_story_sources_with_hir_pass(
    sources: Vec<ScriptSource>,
    pass: &mut dyn hiraku_script::hir::HirPass,
) -> Vec<hiraku_script::Diagnostic> {
    check_story_sources_impl(sources, Some(pass))
}

fn check_story_sources_impl(
    sources: Vec<ScriptSource>,
    pass: Option<&mut dyn hiraku_script::hir::HirPass>,
) -> Vec<hiraku_script::Diagnostic> {
    let mut diagnostics = Vec::new();
    for source in &sources {
        if let Ok(program) = hiraku_script::parse_program(&source.source) {
            diagnostics.extend(
                program
                    .warnings
                    .iter()
                    .map(|warning| warning.diagnostic(hiraku_script::SourceId::new(&source.path))),
            );
        }
    }
    if let Err(errors) = crate::script::story::compile_library_project_with_pass(sources, pass) {
        diagnostics.extend(errors.into_iter().map(|error| {
            let source = hiraku_script::SourceId::new(error.path);
            let mut diagnostic = error.error.diagnostic(source.clone());
            if diagnostic.labels.is_empty() {
                diagnostic
                    .labels
                    .push(hiraku_script::DiagnosticLabel::primary(source, 0..0));
            }
            diagnostic
        }));
    }
    diagnostics
}

pub fn check_ui_source(path: &str, source: &str) -> Vec<hiraku_script::Diagnostic> {
    let mut diagnostics = Vec::new();
    match hiraku_script::parse_program(source) {
        Ok(program) => diagnostics.extend(program.warnings.iter()
            .map(|warning| warning.diagnostic(hiraku_script::SourceId::new(path)))),
        Err(errors) => return errors.into_iter()
            .map(|error| error.diagnostic(hiraku_script::SourceId::new(path))).collect(),
    }
    diagnostics.extend(crate::script::ui::check_ui_source(path, source));
    diagnostics
}

/// Check each UI entry independently against one shared project library catalog.
/// Story model inference and neutral-library classification run once.
pub fn check_ui_sources(sources: Vec<ScriptSource>) -> Vec<hiraku_script::Diagnostic> {
    crate::script::ui::check_ui_project_sources(sources)
}

/// Native signatures and standard-library declarations for one script domain.
///
/// Completion clients must omit the reserved `intrinsics` namespace and native
/// functions whose required capability is not allowed by the selected
/// [`ScriptDomain`]. Public domain capabilities do not expose privileged natives.
/// Script sources retain their namespace so imported names resolve consistently
/// with actual compilation. Project globals and imports must be added separately.
pub struct ScriptApi {
    pub manifest: BuiltinManifest,
    pub sources: Vec<ScriptSource>,
}

/// Describe story (`false`) or declarative UI (`true`) scripting without loading
/// game assets. Reuse this result; native registration need not run per keystroke.
pub fn script_api(ui: bool) -> ScriptApi {
    if ui {
        let (manifest, source) = crate::script::ui::authoring_api();
        ScriptApi {
            manifest,
            sources: vec![source, crate::script::story::profile_source(ScriptDomain::Ui)],
        }
    } else {
        ScriptApi {
            manifest: crate::script::capabilities::story_manifest(),
            sources: vec![
                crate::script::story::dialogue_source(),
                crate::script::story::profile_source(ScriptDomain::Story),
            ],
        }
    }
}

/// One engine-resolved asset identifier together with its backing virtual path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectAssetEntry {
    pub id: String,
    pub source_path: String,
}

/// One engine-resolved character definition with its declared pose/expression names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectCharacterEntry {
    pub id: String,
    pub display_name: String,
    pub poses: Vec<String>,
}

/// Read-only asset catalog resolved using the exact same loaders as the runtime.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectAssetCatalog {
    pub textures: Vec<ProjectAssetEntry>,
    pub characters: Vec<ProjectCharacterEntry>,
    pub music: Vec<ProjectAssetEntry>,
    pub sfx: Vec<ProjectAssetEntry>,
    pub voices: Vec<ProjectAssetEntry>,
    pub warnings: Vec<String>,
}

/// Inspect a project directory and resolve all runtime texture, character, and audio IDs
/// using the same VFS descriptors and naming rules as execution.
pub fn project_asset_catalog(asset_root: &std::path::Path) -> ProjectAssetCatalog {
    let vfs = crate::vfs::HdpVfs::new_with_config(asset_root, "settings.hson", "startup.hks");
    let mut out = ProjectAssetCatalog::default();

    match crate::texture::load_texture_catalog(&vfs) {
        Ok(catalog) => {
            out.textures = catalog
                .entries()
                .into_iter()
                .map(|(id, source_path)| ProjectAssetEntry { id, source_path })
                .collect();
        }
        Err(err) => out.warnings.push(format!("textures: {err}")),
    }

    match crate::character::load_character_catalog(&vfs) {
        Ok(catalog) => {
            out.characters = catalog
                .characters
                .into_iter()
                .map(|(id, def)| ProjectCharacterEntry {
                    id,
                    display_name: def.name,
                    poses: def.expressions.into_keys().collect(),
                })
                .collect();
        }
        Err(err) => out.warnings.push(format!("characters: {err}")),
    }

    match crate::audio::load_audio_catalog(&vfs) {
        Ok(catalog) => {
            out.music = catalog
                .music_entries()
                .into_iter()
                .map(|(id, source_path)| ProjectAssetEntry { id, source_path })
                .collect();
            out.sfx = catalog
                .sfx_entries()
                .into_iter()
                .map(|(id, source_path)| ProjectAssetEntry { id, source_path })
                .collect();
            out.voices = catalog
                .voice_entries()
                .into_iter()
                .map(|(id, source_path)| ProjectAssetEntry { id, source_path })
                .collect();
        }
        Err(err) => out.warnings.push(format!("audio: {err}")),
    }

    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnumVariantSchema {
    pub name: String,
    pub params: Vec<FluentParamKind>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnumSchema {
    pub name: String,
    pub variants: Vec<EnumVariantSchema>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetHint {
    None,
    Texture,
    Character,
    CharacterPose,
    Music,
    Sfx,
    Voice,
    Script,
    Stage,
    Movie,
    Effect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FluentParamKind {
    Bool,
    Int,
    Float,
    Duration,
    String { asset_hint: AssetHint },
    Enum { enum_names: Vec<String> },
    Handle { type_name: String },
    Any,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluentParamSchema {
    pub kind: FluentParamKind,
    pub optional: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluentMethodSchema {
    pub name: String,
    pub params: Vec<FluentParamSchema>,
    pub return_type: String,
    pub is_terminal: bool,
    pub is_statement_commit: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluentConstructorSchema {
    pub callee: String,
    pub params: Vec<FluentParamSchema>,
    pub builder_type: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluentBuilderSchema {
    pub type_name: String,
    pub methods: Vec<FluentMethodSchema>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluentApiSchema {
    pub constructors: Vec<FluentConstructorSchema>,
    pub builders: Vec<FluentBuilderSchema>,
    pub enums: Vec<EnumSchema>,
}

impl FluentApiSchema {
    pub fn constructor(&self, callee: &str) -> Option<&FluentConstructorSchema> {
        self.constructors.iter().find(|entry| entry.callee == callee)
    }

    pub fn builder(&self, type_name: &str) -> Option<&FluentBuilderSchema> {
        self.builders.iter().find(|entry| entry.type_name == type_name)
    }

    pub fn enum_schema(&self, name: &str) -> Option<&EnumSchema> {
        self.enums.iter().find(|entry| entry.name == name)
    }
}

fn infer_asset_hint(callee_or_selector: &str, method: Option<&str>, param_index: usize) -> AssetHint {
    match (callee_or_selector, method, param_index) {
        (_, Some("dissolve"), 0) => AssetHint::Texture,
        (_, Some("pose"), 0) => AssetHint::CharacterPose,
        (_, Some("onExpire"), 0) => AssetHint::Script,
        (_, Some("effect"), 0) => AssetHint::Effect,
        ("bg", None, 0) | ("cg", None, 0) | ("picture", None, 1) | ("scene.picture", None, 1) => {
            AssetHint::Texture
        }
        ("char", None, 0) => AssetHint::Character,
        ("bgm", None, 0) => AssetHint::Music,
        ("sfx", None, 0) => AssetHint::Sfx,
        ("voice", None, 0) => AssetHint::Voice,
        ("story.goto", None, 0) | ("story.call", None, 0) => AssetHint::Script,
        ("stage.open", None, 0) => AssetHint::Stage,
        ("movie", None, 0) => AssetHint::Movie,
        _ => AssetHint::None,
    }
}

fn resolve_type_name(ty: &ScriptType, manifest: &BuiltinManifest) -> Option<String> {
    let symbols = manifest.symbols();
    match ty {
        ScriptType::Named(sym) => symbols.resolve(*sym).map(str::to_string),
        ScriptType::Enum { name, .. } | ScriptType::Struct { name, .. } => {
            symbols.resolve(*name).map(str::to_string)
        }
        ScriptType::Unit => Some("Unit".into()),
        ScriptType::Never => Some("Never".into()),
        ScriptType::Bool => Some("Bool".into()),
        ScriptType::Int => Some("Int".into()),
        ScriptType::UInt => Some("UInt".into()),
        ScriptType::Float => Some("Float".into()),
        ScriptType::Percent => Some("Percent".into()),
        ScriptType::Duration => Some("Duration".into()),
        ScriptType::String | ScriptType::TextTemplate => Some("String".into()),
        _ => None,
    }
}

fn collect_enum_names(
    ty: &ScriptType,
    manifest: &BuiltinManifest,
    known_enums: &std::collections::BTreeMap<String, EnumSchema>,
    out: &mut Vec<String>,
) -> bool {
    let symbols = manifest.symbols();
    match ty {
        ScriptType::Enum { name, .. } => {
            if let Some(name) = symbols.resolve(*name) {
                let owned = name.to_string();
                if !out.contains(&owned) {
                    out.push(owned);
                }
                return true;
            }
            false
        }
        ScriptType::Named(sym) => {
            if let Some(name) = symbols.resolve(*sym)
                && known_enums.contains_key(name)
            {
                let owned = name.to_string();
                if !out.contains(&owned) {
                    out.push(owned);
                }
                return true;
            }
            if let Some(nominal) = manifest.foreign_nominal(*sym) {
                return collect_enum_names(nominal, manifest, known_enums, out);
            }
            false
        }
        ScriptType::Union(members) => {
            let mut all_enums = !members.is_empty();
            for member in members {
                if matches!(member, ScriptType::Unit) {
                    continue;
                }
                if !collect_enum_names(member, manifest, known_enums, out) {
                    all_enums = false;
                }
            }
            all_enums && !out.is_empty()
        }
        _ => false,
    }
}

fn convert_param_type(
    ty: &ScriptType,
    manifest: &BuiltinManifest,
    known_enums: &std::collections::BTreeMap<String, EnumSchema>,
    asset_hint: AssetHint,
) -> FluentParamSchema {
    let (inner, optional) = match ty {
        ScriptType::Optional(inner) => (inner.as_ref(), true),
        other => (other, false),
    };
    let mut enum_names = Vec::new();
    let kind = if collect_enum_names(inner, manifest, known_enums, &mut enum_names) {
        FluentParamKind::Enum { enum_names }
    } else {
        match inner {
            ScriptType::Bool => FluentParamKind::Bool,
            ScriptType::Int | ScriptType::UInt => FluentParamKind::Int,
            ScriptType::Float | ScriptType::Percent => FluentParamKind::Float,
            ScriptType::Duration => FluentParamKind::Duration,
            ScriptType::String | ScriptType::TextTemplate => {
                FluentParamKind::String { asset_hint }
            }
            ScriptType::Named(sym) => FluentParamKind::Handle {
                type_name: manifest
                    .symbols()
                    .resolve(*sym)
                    .unwrap_or("Handle")
                    .to_string(),
            },
            _ => FluentParamKind::Any,
        }
    };
    FluentParamSchema { kind, optional }
}

fn convert_type_expr(
    ty: &hiraku_script::ast::TypeExpr,
    enums: &std::collections::BTreeMap<String, EnumSchema>,
    asset_hint: AssetHint,
) -> FluentParamSchema {
    use hiraku_script::ast::TypeExprKind;
    let (inner, optional) = match &ty.kind {
        TypeExprKind::Nullable(inner) => (inner.as_ref(), true),
        _ => (ty, false),
    };
    let kind = match &inner.kind {
        TypeExprKind::Named(name) => match name.as_str() {
            "Bool" => FluentParamKind::Bool,
            "Int" | "UInt" => FluentParamKind::Int,
            "Float" | "Percent" => FluentParamKind::Float,
            "Duration" => FluentParamKind::Duration,
            "String" | "TextTemplate" => FluentParamKind::String { asset_hint },
            other if enums.contains_key(other) => FluentParamKind::Enum {
                enum_names: vec![other.to_string()],
            },
            other => FluentParamKind::Handle {
                type_name: other.to_string(),
            },
        },
        TypeExprKind::Union(members) => {
            let mut enum_names = Vec::new();
            let mut all_enums = !members.is_empty();
            for member in members {
                if matches!(member.kind, TypeExprKind::Unit) {
                    continue;
                }
                if let TypeExprKind::Named(name) = &member.kind
                    && enums.contains_key(name.as_str())
                {
                    if !enum_names.contains(name) {
                        enum_names.push(name.clone());
                    }
                } else {
                    all_enums = false;
                }
            }
            if all_enums && !enum_names.is_empty() {
                FluentParamKind::Enum { enum_names }
            } else {
                FluentParamKind::Any
            }
        }
        _ => FluentParamKind::Any,
    };
    FluentParamSchema { kind, optional }
}

/// Inspect the story scripting manifest and standard modules, returning all
/// fluent constructors, chainable builder selectors/methods, and enum schemas.
pub fn fluent_api_schema() -> FluentApiSchema {
    use hiraku_script::ast::{Stmt, TypeExprKind};
    use std::collections::{BTreeMap, BTreeSet};

    let api = script_api(false);
    let manifest = api.manifest;
    let symbols = manifest.symbols();
    let statement_commits = manifest.statement_commits();

    let empty_enums = BTreeMap::<String, EnumSchema>::new();
    let mut enums = BTreeMap::<String, EnumSchema>::new();
    // 1) Collect enums defined via `hks_define!` static members (e.g. `.fade`, `.pos(x, y)`).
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
        let result_name = resolve_type_name(&sig.result, &manifest);
        if result_name.as_deref() != Some(owner_name) {
            continue;
        }
        let params = sig
            .parameters
            .iter()
            .map(|param_ty| convert_param_type(param_ty, &manifest, &empty_enums, AssetHint::None).kind)
            .collect();
        let entry = enums.entry(owner_name.to_string()).or_insert_with(|| EnumSchema {
            name: owner_name.to_string(),
            variants: Vec::new(),
        });
        if !entry.variants.iter().any(|v| v.name == variant_name) {
            entry.variants.push(EnumVariantSchema {
                name: variant_name.to_string(),
                params,
            });
        }
    }
    // 2) Collect structural ScriptType::Enum schemas from manifest signatures and nominals.
    let mut register_enum = |ty: &ScriptType| {
        if let ScriptType::Enum { name, variants, .. } = ty {
            let Some(enum_name) = symbols.resolve(*name) else {
                return;
            };
            let converted_variants = variants
                .iter()
                .map(|(variant_name, payload)| EnumVariantSchema {
                    name: variant_name.clone(),
                    params: payload
                        .iter()
                        .map(|param_ty| {
                            convert_param_type(param_ty, &manifest, &empty_enums, AssetHint::None).kind
                        })
                        .collect(),
                })
                .collect();
            enums.entry(enum_name.to_string()).or_insert_with(|| EnumSchema {
                name: enum_name.to_string(),
                variants: converted_variants,
            });
        }
    };
    manifest.visit_enum_schemas(&mut register_enum);
    for ty in manifest.foreign_nominals().values() {
        register_enum(ty);
    }

    let mut constructors = BTreeMap::<String, FluentConstructorSchema>::new();
    let mut builder_types = BTreeSet::<String>::new();

    for (callee, builtin_id) in manifest.names() {
        let Some(sig) = manifest.signature(builtin_id) else {
            continue;
        };
        if sig.receiver.is_some() {
            continue;
        }
        let Some(ScriptType::Named(sym)) = Some(&sig.result) else {
            continue;
        };
        if manifest.foreign_nominal(*sym).is_some() {
            continue;
        }
        let Some(builder_type) = symbols.resolve(*sym).map(str::to_string) else {
            continue;
        };
        let params = sig
            .parameters
            .iter()
            .enumerate()
            .map(|(idx, ty)| {
                convert_param_type(ty, &manifest, &enums, infer_asset_hint(callee, None, idx))
            })
            .collect();
        builder_types.insert(builder_type.clone());
        constructors.insert(
            callee.to_string(),
            FluentConstructorSchema {
                callee: callee.to_string(),
                params,
                builder_type,
            },
        );
    }

    let mut namespace_types = BTreeSet::<String>::new();
    for selector_name in manifest.selectors() {
        if selector_name == "intrinsics" || selector_name.starts_with("intrinsics.") {
            continue;
        }
        let Some(methods) = manifest.selectors_for(selector_name) else {
            continue;
        };
        let mut has_static_member = false;
        for (method_name, builtin_id) in methods {
            let Some(sig) = manifest.signature(builtin_id) else {
                continue;
            };
            if sig.receiver.is_some() {
                continue;
            }
            has_static_member = true;
            let callee = format!("{selector_name}.{method_name}");
            let return_name = resolve_type_name(&sig.result, &manifest);
            let is_handle_result = matches!(
                sig.result,
                ScriptType::Named(sym) if manifest.foreign_nominal(sym).is_none()
            );
            if !is_handle_result && !matches!(sig.result, ScriptType::Unit) {
                continue;
            }
            let Some(builder_type) = return_name else {
                continue;
            };
            let params = sig
                .parameters
                .iter()
                .enumerate()
                .map(|(idx, ty)| {
                    convert_param_type(ty, &manifest, &enums, infer_asset_hint(&callee, None, idx))
                })
                .collect();
            if is_handle_result {
                builder_types.insert(builder_type.clone());
            }
            constructors.insert(
                callee.clone(),
                FluentConstructorSchema {
                    callee,
                    params,
                    builder_type,
                },
            );
        }
        if has_static_member {
            namespace_types.insert(selector_name.to_string());
        }
    }

    let mut visited = BTreeSet::<String>::new();
    let mut builders = BTreeMap::<String, FluentBuilderSchema>::new();

    for source in &api.sources {
        let Ok(program) = hiraku_script::parse::parse_program(&source.source) else {
            continue;
        };
        for stmt in &program.statements {
            match stmt {
                Stmt::Function {
                    exported: true,
                    name,
                    parameters,
                    return_type: Some(ret),
                    ..
                } => {
                    let TypeExprKind::Named(builder_type) = &ret.kind else {
                        continue;
                    };
                    if matches!(
                        builder_type.as_str(),
                        "Unit" | "Never" | "Bool" | "Int" | "UInt" | "Float" | "Percent" | "Duration" | "String" | "TextTemplate"
                    ) || enums.contains_key(builder_type.as_str())
                    {
                        continue;
                    }
                    let converted_params = parameters
                        .iter()
                        .enumerate()
                        .map(|(idx, param)| match &param.ty {
                            Some(ty) => convert_type_expr(
                                ty,
                                &enums,
                                infer_asset_hint(name.as_str(), None, idx),
                            ),
                            None => FluentParamSchema {
                                kind: FluentParamKind::Any,
                                optional: false,
                            },
                        })
                        .collect();
                    builder_types.insert(builder_type.clone());
                    constructors
                        .entry(name.clone())
                        .or_insert_with(|| FluentConstructorSchema {
                            callee: name.clone(),
                            params: converted_params,
                            builder_type: builder_type.clone(),
                        });
                }
                Stmt::Extend {
                    target, methods, ..
                } => {
                    let TypeExprKind::Named(target_name) = &target.kind else {
                        continue;
                    };
                    let mut method_schemas = Vec::new();
                    for method_stmt in methods {
                        let Stmt::Function {
                            exported: true,
                            name: method_name,
                            parameters,
                            return_type,
                            ..
                        } = method_stmt
                        else {
                            continue;
                        };
                        if method_name == "colon" {
                            continue;
                        }
                        let tail_params: Vec<_> = parameters
                            .iter()
                            .enumerate()
                            .filter(|(idx, p)| !(*idx == 0 && p.name == "self"))
                            .map(|(_, p)| p)
                            .collect();
                        let converted_params = tail_params
                            .iter()
                            .enumerate()
                            .map(|(idx, param)| match &param.ty {
                                Some(ty) => convert_type_expr(
                                    ty,
                                    &enums,
                                    infer_asset_hint(target_name, Some(method_name.as_str()), idx),
                                ),
                                None => FluentParamSchema {
                                    kind: FluentParamKind::Any,
                                    optional: false,
                                },
                            })
                            .collect();
                        let return_type_name = return_type
                            .as_ref()
                            .and_then(|ty| match &ty.kind {
                                TypeExprKind::Named(n) => Some(n.clone()),
                                TypeExprKind::Unit => Some("Unit".to_string()),
                                _ => None,
                            })
                            .unwrap_or_else(|| "Unit".to_string());
                        if !matches!(
                            return_type_name.as_str(),
                            "Unit" | "Never" | "Bool" | "Int" | "UInt" | "Float" | "Percent" | "Duration" | "String" | "TextTemplate"
                        ) && !namespace_types.contains(&return_type_name)
                        {
                            builder_types.insert(return_type_name.clone());
                        }
                        let is_terminal = return_type_name != *target_name
                            && !return_type_name.ends_with("Builder");
                        method_schemas.push(FluentMethodSchema {
                            name: method_name.clone(),
                            params: converted_params,
                            return_type: return_type_name,
                            is_terminal,
                            is_statement_commit: false,
                        });
                    }
                    if !method_schemas.is_empty() {
                        builder_types.insert(target_name.clone());
                        builders
                            .entry(target_name.clone())
                            .or_insert_with(|| FluentBuilderSchema {
                                type_name: target_name.clone(),
                                methods: Vec::new(),
                            })
                            .methods
                            .extend(method_schemas);
                    }
                }
                _ => {}
            }
        }
    }

    // Transitively include any builder types returned by methods on already-known builders
    // (e.g. Actor -> ActorBuilder, SfxBuilder -> NamedSfxBuilder, etc.).
    let mut queue: Vec<String> = builder_types.iter().cloned().collect();
    while let Some(selector) = queue.pop() {
        if !visited.insert(selector.clone()) || namespace_types.contains(&selector) {
            continue;
        }
        let Some(methods) = manifest.selectors_for(&selector) else {
            continue;
        };
        let mut method_schemas = Vec::new();
        for (method_name, builtin_id) in methods {
            let Some(sig) = manifest.signature(builtin_id) else {
                continue;
            };
            let return_type = resolve_type_name(&sig.result, &manifest)
                .unwrap_or_else(|| "Any".to_string());
            let is_statement_commit = statement_commits.contains(&builtin_id);
            let is_terminal = return_type != selector && !return_type.ends_with("Builder");
            if let ScriptType::Named(sym) = sig.result {
                if manifest.foreign_nominal(sym).is_none()
                    && !namespace_types.contains(&return_type)
                    && !visited.contains(&return_type)
                {
                    queue.push(return_type.clone());
                }
            }
            let params = sig
                .parameters
                .iter()
                .enumerate()
                .map(|(idx, ty)| {
                    convert_param_type(
                        ty,
                        &manifest,
                        &enums,
                        infer_asset_hint(&selector, Some(method_name), idx),
                    )
                })
                .collect();
            method_schemas.push(FluentMethodSchema {
                name: method_name.to_string(),
                params,
                return_type,
                is_terminal,
                is_statement_commit,
            });
        }
        builders
            .entry(selector.clone())
            .or_insert_with(|| FluentBuilderSchema {
                type_name: selector,
                methods: Vec::new(),
            })
            .methods
            .extend(method_schemas);
    }

    FluentApiSchema {
        constructors: constructors.into_values().collect(),
        builders: builders.into_values().collect(),
        enums: enums.into_values().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn structured_project_errors_keep_cross_module_types_and_source_ranges() {
        let errors = check_story_sources(vec![
            ScriptSource {
                path: "common.hks".into(),
                namespace: None,
                source: "global fn alice() -> Int { 7 }".into(),
            },
            ScriptSource {
                path: "main.hks".into(),
                namespace: None,
                source: "let name: String = alice()".into(),
            },
        ]);
        assert!(!errors.is_empty());
        assert!(errors.iter().any(|error| {
            error.labels.iter().any(|label| {
                label.source.as_str() == "main.hks" && label.span.end > label.span.start
            })
        }));
        assert!(errors.iter().any(|error| error.message.contains("String")));
        assert!(errors.iter().all(|error| !error.message.contains('\u{1b}')));
    }
    #[test]
    fn authoring_hir_observation_preserves_the_intrinsic_capability_policy() {
        #[derive(Default)]
        struct Observer(usize);
        impl hiraku_script::hir::HirPass for Observer {
            fn run<'hir>(
                &mut self,
                _: &'hir hiraku_script::HirArena,
                _: &mut hiraku_script::HirProgram<'hir>,
                _: &BuiltinManifest,
            ) -> Result<(), Vec<hiraku_script::CompileError>> {
                self.0 += 1;
                Ok(())
            }
        }
        let source = |text: &str| {
            vec![ScriptSource {
                path: "alice.hks".into(),
                namespace: None,
                source: text.into(),
            }]
        };
        let mut observer = Observer::default();
        assert!(
            check_story_sources_with_hir_pass(
                source("let alice = char(\"alice\"); alice.focus(false)"),
                &mut observer
            )
            .is_empty()
        );
        assert!(observer.0 > 0);
        assert!(
            !check_story_sources_with_hir_pass(
                source("intrinsics.engine.narrate(\"Hello\")"),
                &mut observer
            )
            .is_empty()
        );
        for operation in ["submitActor", "awaitActor"] {
            let errors = check_story_sources_with_hir_pass(
                source(&format!("intrinsics.engine.{operation}(.{{}})")),
                &mut observer,
            );
            assert!(errors.iter().any(|error| error.severity == hiraku_script::Severity::Error), "{errors:?}");
        }
    }
    #[test]
    fn script_domains_match_runtime_project_routing() {
        for path in [
            "ui/alice.hks",
            "screens/alice.ui.hks",
            "hdp://main.hdp/ui/alice.hks",
        ] {
            assert_eq!(script_domain(path), Some(ScriptDomain::Ui));
        }
        assert_eq!(
            script_domain("scripts/alice.hks"),
            Some(ScriptDomain::Story)
        );
        assert_eq!(script_domain("alice.char.hson"), None);
    }

    #[test]
    fn persistent_objects_have_the_same_typed_api_in_both_domains() {
        for ui in [false, true] {
            let mut api = script_api(ui);
            let domain = if ui { ScriptDomain::Ui } else { ScriptDomain::Story };
            assert!(api.sources.iter().all(|source| script_domain(&source.path) == Some(domain)));
            api.sources.push(ScriptSource {
                path: "main.hks".into(),
                namespace: None,
                source: r#"
                    import profile
                    struct Alice { name: String, score: Int }
                    let loaded: Alice = profile.read("alice") ?: default()
                    profile.write("alice", loaded)
                "#
                .into(),
            });
            if ui {
                hiraku_ui::UiDocument::compile_checked("main.hks", api.sources.clone(), &api.manifest)
                    .expect("UI-domain profile queries pass document neutrality checks");
            }
            let mut policy = hiraku_script::ProjectLinkPolicy::default();
            if !ui {
                let path = &api.sources[0].path;
                policy.grant(path, "scene.actor");
                policy.grant(path, "dialogue.write");
            }
            hiraku_script::compile_project_with_policy(api.sources, &api.manifest, &policy)
                .expect("persistent API compiles and links for both story and UI");
        }
    }

    #[test]
    fn ui_description_exposes_widgets_and_read_only_model_types() {
        let api = script_api(true);
        assert!(api.manifest.globals().contains_key("dialogue"));
        assert!(api.manifest.globals().contains_key("time"));
        assert!(api.manifest.resolve("button").is_some());
        let module = &api.sources[0];
        assert_eq!(module.namespace.as_deref(), Some("ui.widgets"));
        hiraku_script::parse_program(&module.source).expect("embedded UI library");
    }

    #[test]
    fn check_ui_sources_isolates_imported_ui_libraries_per_entry_contract() {
        let sources = vec![
            ScriptSource {
                path: "ui/shared-unit.ui.hks".into(),
                namespace: None,
                source: r#"
                    module demo.sharedUnit
                    import ui.widgets.*
                    global fn renderClose() -> UiNode {
                        canvas {
                            button { text("Close") }.onClick { ui.close(()) }
                        }.onBack { ui.close(()) }
                    }
                "#
                .into(),
            },
            ScriptSource {
                path: "ui/unit-screen.ui.hks".into(),
                namespace: None,
                source: r#"
                    import demo.sharedUnit.renderClose
                    renderClose()
                "#
                .into(),
            },
            ScriptSource {
                path: "ui/string-screen.ui.hks".into(),
                namespace: None,
                source: r#"
                    import ui.widgets.*
                    type Result = String
                    canvas {
                        button { text("Pick") }.onClick { ui.close("picked") }
                    }.onBack { ui.close("") }
                "#
                .into(),
            },
        ];
        let diags = check_ui_sources(sources);
        assert!(
            diags.is_empty(),
            "UI libraries not imported by a String-returning entry must not be checked against its ui.close contract: {diags:?}"
        );
    }

    #[test]
    fn fluent_api_schema_exposes_builders_and_enums_from_manifest() {
        let schema = fluent_api_schema();
        for callee in [
            "camera",
            "bg",
            "cg",
            "char",
            "scene.curtain",
            "bgm",
            "sfx",
            "audio.stop",
            "delay",
        ] {
            assert!(
                schema.constructor(callee).is_some(),
                "expected constructor {callee} in schema"
            );
        }
        let actor = schema
            .builder("Actor")
            .expect("Actor methods from dialogue.hks in schema");
        assert!(actor.methods.iter().any(|m| m.name == "pose"));
        assert!(actor.methods.iter().any(|m| m.name == "at"));

        let actor_builder = schema
            .builder("ActorBuilder")
            .expect("ActorBuilder methods in schema");
        assert!(actor_builder.methods.iter().any(|m| m.name == "pose"));
        assert!(actor_builder.methods.iter().any(|m| m.name == "at"));
        assert!(actor_builder.methods.iter().any(|m| m.name == "show"));

        let pic_builder = schema
            .builder("PictureShowBuilder")
            .expect("PictureShowBuilder methods in schema");
        assert!(pic_builder.methods.iter().any(|m| m.name == "transition"));

        let transition_enum = schema
            .enum_schema("PictureTransition")
            .expect("PictureTransition enum in schema");
        assert!(transition_enum.variants.iter().any(|v| v.name == "fade"));
        assert!(schema.enum_schema("Easing").is_some());
        let point_enum = schema.enum_schema("Point").expect("Point enum in schema");
        assert!(
            point_enum
                .variants
                .iter()
                .any(|v| v.name == "pos" && v.params.len() == 2)
        );
        assert!(schema.enum_schema("ActorSlot").is_some());
        assert!(schema.enum_schema("CameraScope").is_some());
    }
}
