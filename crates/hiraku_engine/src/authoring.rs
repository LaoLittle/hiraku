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
    if !path.ends_with(".hks") {
        return None;
    }
    if path.starts_with("embedded://hiraku_engine/std/ui/") {
        Some(ScriptDomain::Ui)
    } else {
        Some(ScriptDomain::Story)
    }
}

/// Classify a `.hks` source as UI if it exports at least one `global fn ... -> UiNode`.
pub fn script_domain_for_source(path: &str, source: &str) -> Option<ScriptDomain> {
    path.ends_with(".hks").then(|| {
        if crate::script::ui_contracts::is_ui_module_source(source) {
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

/// Fast single-entry UI diagnostic check for interactive UI editing.
///
/// Only parses and compiles `entry_path` together with its direct/transitive `@`
/// UI dependencies (stubbing story scripts and sibling modal screens without
/// parsing unrelated project files), avoiding full-project recompilation on each edit.
pub fn check_ui_entry_source(
    entry_path: &str,
    sources: &[ScriptSource],
) -> Vec<hiraku_script::Diagnostic> {
    crate::script::ui::check_ui_entry_project_source(entry_path, sources)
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
    pub movies: Vec<ProjectAssetEntry>,
    pub warnings: Vec<String>,
}

/// Inspect a project directory and resolve all runtime texture, character, audio, and movie IDs
/// using the same VFS descriptors and naming rules as execution.
pub fn project_asset_catalog(asset_root: &std::path::Path) -> ProjectAssetCatalog {
    project_asset_catalog_with_overlay(asset_root, &crate::vfs::VfsOverlay::default())
}

/// Inspect a project directory with an active [`VfsOverlay`] (such as editor-generated PSD caches
/// stored under `temp/`), resolving all runtime texture, character, audio, and movie IDs.
pub fn project_asset_catalog_with_overlay(
    asset_root: &std::path::Path,
    overlay: &crate::vfs::VfsOverlay,
) -> ProjectAssetCatalog {
    let vfs = crate::vfs::HdpVfs::new_with_config(asset_root, "settings.hson", "startup.hks")
        .with_overlay(overlay.clone());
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
                    poses: def
                        .expressions
                        .into_keys()
                        .filter(|name| !name.starts_with("__"))
                        .collect(),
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

    match crate::movie::load_movie_catalog(&vfs) {
        Ok(catalog) => {
            out.movies = catalog
                .entries()
                .into_iter()
                .map(|(id, source_path)| ProjectAssetEntry { id, source_path })
                .collect();
        }
        Err(err) => out.warnings.push(format!("movies: {err}")),
    }

    out
}

/// Blend mode for a resolved character preview layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreviewBlendMode {
    #[default]
    Normal,
    Multiply,
}

/// Stencil or soft-alpha mask coverage mode for a character preview layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreviewMaskCoverage {
    #[default]
    Stencil,
    Alpha,
}

/// Mask operation applied by a character preview layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewMaskKind {
    Read,
    Write,
}

/// Optional mask configuration on a character preview layer, matching runtime rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CharacterPreviewMask {
    pub kind: PreviewMaskKind,
    pub reference: u8,
    pub visible: bool,
    pub coverage: PreviewMaskCoverage,
}

/// One resolved layer in a composed character standing-art preview, sorted back-to-front by `layer`.
#[derive(Clone, Debug, PartialEq)]
pub struct CharacterPreviewLayer {
    pub part_id: String,
    pub slot_name: Option<String>,
    pub texture_id: String,
    pub image_path: std::path::PathBuf,
    /// Optional sub-rectangle `[left, top, width, height]` in source image pixels when backed by an atlas.
    pub rect: Option<[f32; 4]>,
    /// Part center offset `[x, y]` in Hiraku Y-up pixels relative to the character origin.
    pub offset: [f32; 2],
    pub layer: f32,
    pub blend: PreviewBlendMode,
    pub mask: Option<CharacterPreviewMask>,
    pub color: [u8; 4],
}

/// A named category of poses/expressions derived structurally from a character's `.char.hson` slots.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CharacterPoseGroup {
    pub category: String,
    pub poses: Vec<String>,
}

/// Fully resolved read-only standing-art preview specification for a character and pose stack.
#[derive(Clone, Debug, PartialEq)]
pub struct CharacterPreviewSpec {
    pub character_id: String,
    pub display_name: String,
    pub applied_poses: Vec<String>,
    pub basis: Vec<String>,
    pub slots: Vec<String>,
    pub layers: Vec<CharacterPreviewLayer>,
    pub pose_groups: Vec<CharacterPoseGroup>,
}

/// Resolved read-only texture preview metadata for a texture ID declared under `textures/`.
#[derive(Clone, Debug, PartialEq)]
pub struct TexturePreviewSpec {
    pub texture_id: String,
    pub virtual_path: String,
    pub image_path: std::path::PathBuf,
    /// Optional sub-rectangle `[left, top, width, height]` in source image pixels for atlas regions.
    pub rect: Option<[f32; 4]>,
}

/// Cached read-only preview catalog for fast repeated pose composition and texture lookups in editors.
#[derive(Clone, Debug)]
pub struct AuthoringPreviewCatalog {
    asset_root: std::path::PathBuf,
    overlay: crate::vfs::VfsOverlay,
    textures: crate::texture::TextureCatalog,
    characters: crate::character::CharacterCatalog,
}

impl AuthoringPreviewCatalog {
    /// Load both texture and character catalogs from `asset_root` using the exact runtime VFS rules.
    pub fn load(asset_root: &std::path::Path) -> Result<Self, String> {
        Self::load_with_overlay(asset_root, &crate::vfs::VfsOverlay::default())
    }

    /// Load texture and character catalogs with an active [`VfsOverlay`] so redirected assets
    /// (such as PSD layers cached under `temp/`) resolve identically to runtime playback.
    pub fn load_with_overlay(
        asset_root: &std::path::Path,
        overlay: &crate::vfs::VfsOverlay,
    ) -> Result<Self, String> {
        let vfs = crate::vfs::HdpVfs::new_with_config(asset_root, "settings.hson", "startup.hks")
            .with_overlay(overlay.clone());
        let textures = crate::texture::load_texture_catalog(&vfs)
            .map_err(|err| format!("failed to load texture catalog: {err}"))?;
        let characters = crate::character::load_character_catalog(&vfs)
            .map_err(|err| format!("failed to load character catalog: {err}"))?;
        Ok(Self {
            asset_root: asset_root.to_path_buf(),
            overlay: overlay.clone(),
            textures,
            characters,
        })
    }

    pub fn asset_root(&self) -> &std::path::Path {
        &self.asset_root
    }

    pub fn character_ids(&self) -> Vec<String> {
        self.characters.characters.keys().cloned().collect()
    }

    /// Resolve a character's grouped public pose categories (presets first, then per-slot overrides).
    pub fn character_pose_groups(&self, character_id: &str) -> Result<Vec<CharacterPoseGroup>, String> {
        let def = self
            .characters
            .characters
            .get(character_id)
            .ok_or_else(|| format!("character `{character_id}` is not defined"))?;
        Ok(def
            .grouped_poses()
            .into_iter()
            .map(|(category, poses)| CharacterPoseGroup { category, poses })
            .collect())
    }

    /// Compose a character's layered standing-art preview specification for `poses`,
    /// applying the character's `basis` (or `default_expression`), recursive `expressions`,
    /// slot overrides, and texture descriptor resolution identically to the runtime.
    pub fn compose_character(
        &self,
        character_id: &str,
        poses: &[String],
    ) -> Result<CharacterPreviewSpec, String> {
        let def = self
            .characters
            .characters
            .get(character_id)
            .ok_or_else(|| format!("character `{character_id}` is not defined"))?;
        let resolved_parts = def.parts_for_expressions(poses)?;
        let layers = resolved_parts
            .into_iter()
            .map(|part| {
                let slot_name = part
                    .slot
                    .and_then(|idx| def.slot_name(idx))
                    .map(str::to_string);
                let texture_id = def
                    .part_texture_ids
                    .get(&part.id)
                    .cloned()
                    .unwrap_or_else(|| part.path.clone());
                let image_path =
                    resolve_virtual_image_path(&self.asset_root, &self.overlay, &part.path);
                let rect = part
                    .rect
                    .map(|[l, t, r, b]| [l, t, (r - l).max(0.0), (b - t).max(0.0)]);
                let blend = match part.blend {
                    crate::character::CharacterBlendMode::Normal => PreviewBlendMode::Normal,
                    crate::character::CharacterBlendMode::Multiply => PreviewBlendMode::Multiply,
                };
                let mask = part.mask.map(|m| CharacterPreviewMask {
                    kind: match m.kind {
                        crate::character::CharacterMaskKind::Read => PreviewMaskKind::Read,
                        crate::character::CharacterMaskKind::Write => PreviewMaskKind::Write,
                    },
                    reference: m.reference,
                    visible: m.visible,
                    coverage: match m.coverage {
                        crate::character::CharacterMaskCoverage::Stencil => {
                            PreviewMaskCoverage::Stencil
                        }
                        crate::character::CharacterMaskCoverage::Alpha => {
                            PreviewMaskCoverage::Alpha
                        }
                    },
                });
                CharacterPreviewLayer {
                    part_id: part.id,
                    slot_name,
                    texture_id,
                    image_path,
                    rect,
                    offset: [part.offset.x, part.offset.y],
                    layer: part.layer,
                    blend,
                    mask,
                    color: part.color,
                }
            })
            .collect();

        let pose_groups = def
            .grouped_poses()
            .into_iter()
            .map(|(category, poses)| CharacterPoseGroup { category, poses })
            .collect();

        Ok(CharacterPreviewSpec {
            character_id: character_id.to_string(),
            display_name: def.name.clone(),
            applied_poses: poses.to_vec(),
            basis: def.basis.clone(),
            slots: def.ordered_slot_names(),
            layers,
            pose_groups,
        })
    }

    /// Resolve a texture catalog ID (such as a background or still) to its backing disk image path and optional sub-rect.
    pub fn resolve_texture(&self, texture_id: &str) -> Result<TexturePreviewSpec, String> {
        let def = self
            .textures
            .resolve(texture_id)
            .ok_or_else(|| format!("texture `{texture_id}` is not defined"))?;
        let (virtual_path, rect) =
            resolve_texture_preview_target(&self.asset_root, &self.overlay, &def.path, def.rect);
        Ok(TexturePreviewSpec {
            texture_id: texture_id.to_string(),
            image_path: resolve_virtual_image_path(&self.asset_root, &self.overlay, &virtual_path),
            virtual_path,
            rect,
        })
    }

    /// Resolve all declared textures in the project for browsing/previewing.
    pub fn all_textures(&self) -> Vec<TexturePreviewSpec> {
        self.textures
            .entries_with_rects()
            .into_iter()
            .map(|(texture_id, raw_path, raw_rect)| {
                let (virtual_path, rect) = resolve_texture_preview_target(
                    &self.asset_root,
                    &self.overlay,
                    &raw_path,
                    raw_rect,
                );
                TexturePreviewSpec {
                    texture_id,
                    image_path: resolve_virtual_image_path(
                        &self.asset_root,
                        &self.overlay,
                        &virtual_path,
                    ),
                    virtual_path,
                    rect,
                }
            })
            .collect()
    }
}

fn resolve_virtual_image_path(
    asset_root: &std::path::Path,
    overlay: &crate::vfs::VfsOverlay,
    virtual_path: &str,
) -> std::path::PathBuf {
    let trimmed = virtual_path.trim_start_matches('/').replace('\\', "/");
    if let Some(target) = overlay.redirects.get(&trimmed) {
        return target.clone();
    }
    asset_root.join(trimmed)
}

fn resolve_texture_preview_target(
    asset_root: &std::path::Path,
    overlay: &crate::vfs::VfsOverlay,
    virtual_path: &str,
    rect: Option<[f32; 4]>,
) -> (String, Option<[f32; 4]>) {
    // Composite `.texture.hson` textures store the descriptor path itself; resolve their
    // base layer image for static preview when possible.
    if virtual_path.ends_with(".texture.hson") {
        let vfs = crate::vfs::HdpVfs::new_with_config(asset_root, "settings.hson", "startup.hks")
            .with_overlay(overlay.clone());
        if let Ok(source) = vfs.read_text(virtual_path)
            && let Ok(file) = hiraku_script::hson::from_str::<crate::texture::TextureFile>(&source)
            && let Some(layers) = file.layers
            && let Some(first) = layers.first()
        {
            let resolved = vfs.resolve_path(Some(virtual_path), &first.image);
            let layer_rect = rect.or_else(|| {
                first
                    .rect
                    .map(|[x, y, w, h]| [x as f32, y as f32, w as f32, h as f32])
            });
            return (resolved, layer_rect);
        }
    }
    (virtual_path.to_string(), rect)
}

/// Compose a character's layered standing-art preview specification from `asset_root`,
/// reusing runtime `basis`, recursive `expressions`, slot resolution, and texture descriptors.
pub fn compose_character_preview(
    asset_root: &std::path::Path,
    character_id: &str,
    poses: &[String],
) -> Result<CharacterPreviewSpec, String> {
    let catalog = AuthoringPreviewCatalog::load(asset_root)?;
    catalog.compose_character(character_id, poses)
}

/// Return grouped public pose categories for `character_id` under `asset_root`.
pub fn character_pose_groups(
    asset_root: &std::path::Path,
    character_id: &str,
) -> Result<Vec<CharacterPoseGroup>, String> {
    let catalog = AuthoringPreviewCatalog::load(asset_root)?;
    catalog.character_pose_groups(character_id)
}

/// Resolve a texture ID under `asset_root` to its backing disk image path and optional atlas region.
pub fn resolve_texture_preview(
    asset_root: &std::path::Path,
    texture_id: &str,
) -> Result<TexturePreviewSpec, String> {
    let catalog = AuthoringPreviewCatalog::load(asset_root)?;
    catalog.resolve_texture(texture_id)
}

/// Resolve all declared textures under `asset_root` to preview specifications.
pub fn resolve_all_texture_previews(
    asset_root: &std::path::Path,
) -> Result<Vec<TexturePreviewSpec>, String> {
    let catalog = AuthoringPreviewCatalog::load(asset_root)?;
    Ok(catalog.all_textures())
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

/// How a fluent builder method maps onto Inspector property widgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FluentCardinality {
    /// Single overrideable property (e.g. `.at`, `.scale`, `.time`, `.volume`).
    Singleton,
    /// Ordered repeatable list collected into a unified list/chip widget (e.g. `.pose(...)`).
    OrderedList,
    /// Mutually exclusive mode within a named group (e.g. `"visibility"` for `.show`/`.hide`).
    ExclusiveGroup(&'static str),
    /// Sequential or imperative step whose relative order in the call chain must be preserved.
    Sequential,
}

/// Presentation metadata describing how a fluent builder method should appear in an Inspector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FluentPropertyMeta {
    pub label: &'static str,
    pub group: &'static str,
    /// When `true`, the Inspector shows this property by default (in unset/placeholder state)
    /// and lazily inserts the fluent modifier into the script on first edit.
    pub pinned: bool,
    pub cardinality: FluentCardinality,
    pub order: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluentMethodSchema {
    pub name: String,
    pub params: Vec<FluentParamSchema>,
    pub return_type: String,
    pub is_terminal: bool,
    pub is_statement_commit: bool,
    pub property: FluentPropertyMeta,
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
        (_, Some("dissolve"), 0) | (_, Some("mask"), 0) => AssetHint::Texture,
        (_, Some("pose"), 0) => AssetHint::CharacterPose,
        (_, Some("onExpire"), 0) => AssetHint::Script,
        (_, Some("effect"), 0) | ("Stage", Some("setEffect"), 0) => AssetHint::Effect,
        ("Actor", Some("voice"), 0) | ("playback.playGuide", None, 0) => AssetHint::Voice,
        ("bg", None, 0) | ("cg", None, 0) | ("picture", None, 1) | ("scene.picture", None, 1) => {
            AssetHint::Texture
        }
        ("char", None, 0) => AssetHint::Character,
        ("bgm", None, 0) => AssetHint::Music,
        ("sfx", None, 0) => AssetHint::Sfx,
        ("voice", None, 0) => AssetHint::Voice,
        ("story.goto", None, 0) | ("story.call", None, 0) => AssetHint::Script,
        ("stage.open", None, 0) => AssetHint::Stage,
        ("movie", None, 0) | ("scene.video", None, 1) => AssetHint::Movie,
        _ => AssetHint::None,
    }
}

fn infer_fluent_property_meta(
    builder: &str,
    method: &str,
    is_terminal: bool,
) -> FluentPropertyMeta {
    use FluentCardinality::{ExclusiveGroup, OrderedList, Sequential, Singleton};
    let meta = |label: &'static str,
                group: &'static str,
                pinned: bool,
                cardinality: FluentCardinality,
                order: u16| FluentPropertyMeta {
        label,
        group,
        pinned,
        cardinality,
        order,
    };

    if method == "await" {
        return meta("Await", "Execution", false, Sequential, 900);
    }
    if method == "commit" {
        return meta("Commit", "Execution", false, Sequential, 901);
    }

    match (builder, method) {
        // Character staging (`Actor` / `ActorBuilder`)
        ("Actor" | "ActorBuilder", "pose") => meta("Poses", "Character", true, OrderedList, 10),
        ("Actor" | "ActorBuilder", "show") => {
            meta("Show", "Character", false, ExclusiveGroup("visibility"), 15)
        }
        ("Actor" | "ActorBuilder", "hide") => {
            meta("Hide", "Character", false, ExclusiveGroup("visibility"), 16)
        }
        ("Actor" | "ActorBuilder", "at") => meta("Position", "Transform", true, Singleton, 20),
        ("Actor" | "ActorBuilder", "scale") => meta("Scale", "Transform", true, Singleton, 22),
        ("Actor" | "ActorBuilder", "offset") => meta("Offset", "Transform", false, Singleton, 24),
        ("Actor" | "ActorBuilder", "rotation") => {
            meta("Rotation", "Transform", false, Singleton, 26)
        }
        ("Actor" | "ActorBuilder", "depth") => meta("Depth", "Transform", false, Singleton, 28),
        ("Actor" | "ActorBuilder", "tint") => meta("Tint", "Appearance", false, Singleton, 40),
        ("Actor" | "ActorBuilder", "blur") => meta("Blur", "Appearance", false, Singleton, 42),
        ("Actor" | "ActorBuilder", "clip") => meta("Clip", "Appearance", false, Singleton, 44),
        ("Actor" | "ActorBuilder", "colorGrade") => {
            meta("Color Grade", "Appearance", false, Singleton, 46)
        }
        ("Actor" | "ActorBuilder", "focus") => meta("Focus", "Appearance", false, Singleton, 48),
        ("Actor" | "ActorBuilder", "time") => meta("Duration", "Timing", true, Singleton, 60),
        ("Actor" | "ActorBuilder", "easing") => meta("Easing", "Timing", false, Singleton, 62),
        ("Actor" | "ActorBuilder", "dissolve") => {
            meta("Dissolve Mask", "Timing", false, Singleton, 64)
        }
        ("Actor" | "ActorBuilder", "oscillate") => {
            meta("Oscillate", "Motion", false, Sequential, 80)
        }
        ("Actor" | "ActorBuilder", "jitter") => meta("Jitter", "Motion", false, Sequential, 82),
        ("Actor" | "ActorBuilder", "startJitter") => {
            meta("Start Jitter", "Motion", false, Sequential, 84)
        }
        ("Actor" | "ActorBuilder", "stopMotion") => {
            meta("Stop Motion", "Motion", false, Sequential, 86)
        }

        // Pictures & video layers (`PictureShowBuilder` / `PictureTransformBuilder` / `PictureHideBuilder`)
        ("PictureShowBuilder", "at") => meta("Position", "Transform", true, Singleton, 10),
        ("PictureShowBuilder", "size") => meta("Size", "Transform", true, Singleton, 12),
        ("PictureShowBuilder", "scale") => meta("Scale", "Transform", true, Singleton, 14),
        ("PictureShowBuilder", "scaleAxes") => {
            meta("Scale Axes", "Transform", false, Singleton, 16)
        }
        ("PictureShowBuilder", "rotation") => meta("Rotation", "Transform", false, Singleton, 18),
        ("PictureShowBuilder", "x") => meta("X", "Transform", false, Singleton, 20),
        ("PictureShowBuilder", "y") => meta("Y", "Transform", false, Singleton, 22),
        ("PictureShowBuilder", "screenSpace") => {
            meta("Screen Space", "Transform", false, Singleton, 24)
        }
        ("PictureShowBuilder", "view") => meta("View Clip", "Transform", false, Singleton, 26),
        ("PictureShowBuilder", "slice") => meta("Slice", "Transform", false, Singleton, 27),
        ("PictureShowBuilder", "frame") => meta("Frame", "Transform", false, Singleton, 28),
        ("PictureShowBuilder", "layer") => meta("Layer", "Appearance", true, Singleton, 30),
        ("PictureShowBuilder", "tint") => meta("Tint", "Appearance", false, Singleton, 32),
        ("PictureShowBuilder", "blur") => meta("Blur", "Appearance", false, Singleton, 34),
        ("PictureShowBuilder", "grayscaleGamma") => {
            meta("Grayscale Gamma", "Appearance", false, Singleton, 36)
        }
        ("PictureShowBuilder", "looped") => meta("Looped", "Playback", false, Singleton, 38),
        ("PictureShowBuilder", "time") => meta("Duration", "Timing", true, Singleton, 50),
        ("PictureShowBuilder", "easing") => meta("Easing", "Timing", false, Singleton, 52),
        ("PictureShowBuilder", "transition") => {
            meta("Transition", "Timing", false, ExclusiveGroup("transition"), 54)
        }
        ("PictureShowBuilder", "dissolve") => meta(
            "Dissolve Mask",
            "Timing",
            false,
            ExclusiveGroup("transition"),
            55,
        ),

        ("PictureTransformBuilder", "at") => meta("Position", "Transform", true, Singleton, 10),
        ("PictureTransformBuilder", "scale") => meta("Scale", "Transform", true, Singleton, 12),
        ("PictureTransformBuilder", "scaleAxes") => {
            meta("Scale Axes", "Transform", false, Singleton, 14)
        }
        ("PictureTransformBuilder", "rotation") => {
            meta("Rotation", "Transform", false, Singleton, 16)
        }
        ("PictureTransformBuilder", "x") => meta("X", "Transform", false, Singleton, 18),
        ("PictureTransformBuilder", "y") => meta("Y", "Transform", false, Singleton, 20),
        ("PictureTransformBuilder", "time") => meta("Duration", "Timing", true, Singleton, 50),
        ("PictureTransformBuilder", "easing") => meta("Easing", "Timing", false, Singleton, 52),
        ("PictureHideBuilder", "to") => meta("Target", "Transform", true, Singleton, 10),

        // Camera & post-process
        ("CameraBuilder", "at") => meta("Position", "Transform", true, Singleton, 10),
        ("CameraBuilder", "zoom") => meta("Zoom", "Transform", true, Singleton, 12),
        ("CameraBuilder", "offset") => meta("Offset", "Transform", false, Singleton, 14),
        ("CameraBuilder", "viewScale") => meta("View Scale", "Transform", false, Singleton, 16),
        ("CameraBuilder", "rotation") => meta("Rotation", "Transform", false, Singleton, 18),
        ("CameraBuilder", "roll") => meta("Roll", "Transform", false, Singleton, 20),
        ("CameraBuilder", "projection") => meta("Projection", "Transform", false, Singleton, 22),
        ("CameraBuilder", "reset") => meta("Reset", "Transform", false, Singleton, 24),
        ("CameraBuilder", "blur") => meta("Blur", "Appearance", false, Singleton, 30),
        ("CameraBuilder", "time") => meta("Duration", "Timing", true, Singleton, 50),
        ("CameraBuilder", "easing") => meta("Easing", "Timing", false, Singleton, 52),

        ("PostProcess", "blur") => meta("Blur", "Appearance", true, Singleton, 10),
        ("PostProcess", "exposure") => meta("Exposure", "Appearance", true, Singleton, 12),
        ("PostProcess", "saturation") => meta("Saturation", "Appearance", true, Singleton, 14),
        ("PostProcess", "grayscaleGamma") => {
            meta("Grayscale Gamma", "Appearance", true, Singleton, 16)
        }

        // Composition / Curtain / Clip
        ("CompositionRevealBuilder", "dissolve") => {
            meta("Dissolve Mask", "Timing", true, Singleton, 10)
        }
        ("CompositionRevealBuilder", "time") => meta("Duration", "Timing", true, Singleton, 12),
        ("CompositionRevealBuilder", "easing") => meta("Easing", "Timing", false, Singleton, 14),

        ("CurtainBuilder", "color") => meta("Color", "Appearance", true, Singleton, 10),
        ("CurtainBuilder", "dissolve") => meta("Dissolve Mask", "Timing", false, Singleton, 20),
        ("CurtainBuilder", "time") => meta("Duration", "Timing", true, Singleton, 22),

        ("SceneClipBuilder", "mask") => meta("Mask Texture", "Appearance", true, Singleton, 10),
        ("SceneClipBuilder", "at") => meta("Position", "Transform", true, Singleton, 12),
        ("SceneClipBuilder", "rotation") => meta("Rotation", "Transform", false, Singleton, 14),

        // Audio builders
        ("MusicBuilder", "volume") => meta("Volume", "Audio", true, Singleton, 10),
        ("MusicBuilder", "looped") => meta("Looped", "Audio", true, Singleton, 12),
        ("MusicBuilder", "channel") => meta("Channel", "Audio", false, Singleton, 14),
        ("MusicBuilder", "time") => meta("Fade Duration", "Timing", true, Singleton, 20),

        ("SfxBuilder" | "NamedSfxBuilder", "volume") => meta("Volume", "Audio", true, Singleton, 10),
        ("SfxBuilder" | "NamedSfxBuilder", "channel") => {
            meta("Channel", "Audio", false, Singleton, 12)
        }
        ("NamedSfxBuilder", "looped") => meta("Looped", "Audio", true, Singleton, 14),
        ("NamedSfxBuilder", "voices") => meta("Max Voices", "Audio", false, Singleton, 16),
        ("SfxBuilder" | "NamedSfxBuilder", "time") => {
            meta("Fade Duration", "Timing", false, Singleton, 20)
        }

        ("VoiceBuilder", "volume") => meta("Volume", "Audio", true, Singleton, 10),
        ("VoiceBuilder", "channel") => meta("Channel", "Audio", false, Singleton, 12),
        ("VoiceBuilder", "enabled") => meta("Enabled", "Audio", false, Singleton, 14),

        ("AudioStopBuilder" | "AudioVolumeBuilder" | "MovieStopBuilder", "time") => {
            meta("Fade Duration", "Timing", true, Singleton, 10)
        }

        // Delay / Printer / UI Mount
        ("DelayBuilder", "time") => meta("Duration", "Timing", true, Singleton, 10),
        ("DelayBuilder", "interruptible") => meta("Interruptible", "Timing", false, Singleton, 12),
        ("DelayBuilder", "unscaled") => meta("Unscaled", "Timing", false, Singleton, 14),

        ("PrinterHideBuilder", "keep") => meta("Keep Text", "Options", false, Singleton, 10),
        ("PrinterHideBuilder" | "UiMountBuilder" | "SceneFadeBuilder" | "SceneTimedBuilder", "time") => {
            meta("Duration", "Timing", true, Singleton, 20)
        }

        // Generic fallbacks for common method names across any other builder
        (_, "at") => meta("Position", "Transform", false, Singleton, 20),
        (_, "size") => meta("Size", "Transform", false, Singleton, 22),
        (_, "scale") => meta("Scale", "Transform", false, Singleton, 24),
        (_, "rotation") => meta("Rotation", "Transform", false, Singleton, 26),
        (_, "layer") => meta("Layer", "Appearance", false, Singleton, 30),
        (_, "tint") => meta("Tint", "Appearance", false, Singleton, 32),
        (_, "blur") => meta("Blur", "Appearance", false, Singleton, 34),
        (_, "volume") => meta("Volume", "Audio", false, Singleton, 40),
        (_, "looped") => meta("Looped", "Playback", false, Singleton, 42),
        (_, "time") => meta("Duration", "Timing", true, Singleton, 60),
        (_, "easing") => meta("Easing", "Timing", false, Singleton, 62),
        (_, "dissolve") => meta("Dissolve Mask", "Timing", false, Singleton, 64),
        _ => meta(
            "",
            if is_terminal { "Actions" } else { "Properties" },
            false,
            if is_terminal { Sequential } else { Singleton },
            500,
        ),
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
            ScriptType::Module => FluentParamKind::String {
                asset_hint: if matches!(asset_hint, AssetHint::None) {
                    AssetHint::Script
                } else {
                    asset_hint
                },
            },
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

fn convert_signature_params(
    builtin_id: hiraku_script::BuiltinId,
    sig: &hiraku_script::FunctionSignature,
    manifest: &BuiltinManifest,
    known_enums: &std::collections::BTreeMap<String, EnumSchema>,
    callee_or_selector: &str,
    method: Option<&str>,
) -> Vec<FluentParamSchema> {
    let overloads = manifest.overloads(builtin_id).unwrap_or(&[]);
    let min_required = std::iter::once(sig)
        .chain(overloads.iter())
        .map(|s| {
            s.parameters
                .iter()
                .take_while(|ty| !matches!(ty, ScriptType::Optional(_)))
                .count()
        })
        .min()
        .unwrap_or(0);
    let max_params = std::iter::once(sig)
        .chain(overloads.iter())
        .map(|s| s.parameters.len())
        .max()
        .unwrap_or(0);

    (0..max_params)
        .map(|idx| {
            let ty = sig
                .parameters
                .get(idx)
                .or_else(|| overloads.iter().find_map(|ov| ov.parameters.get(idx)))
                .expect("parameter index is bounded by max_params");
            let mut param = convert_param_type(
                ty,
                manifest,
                known_enums,
                infer_asset_hint(callee_or_selector, method, idx),
            );
            if idx >= min_required {
                param.optional = true;
            }
            param
        })
        .collect()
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
    let mut named_receiver_methods = BTreeMap::<String, Vec<(&str, hiraku_script::BuiltinId)>>::new();

    for (callee, builtin_id) in manifest.names() {
        if callee == "intrinsics" || callee.starts_with("intrinsics.") {
            continue;
        }
        let Some(sig) = manifest.signature(builtin_id) else {
            continue;
        };
        if let Some(receiver_ty) = &sig.receiver {
            if let ScriptType::Named(sym) = receiver_ty
                && manifest.foreign_nominal(*sym).is_none()
                && let Some(receiver_name) = symbols.resolve(*sym)
            {
                builder_types.insert(receiver_name.to_string());
                named_receiver_methods
                    .entry(receiver_name.to_string())
                    .or_default()
                    .push((callee, builtin_id));
            }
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
        let params = convert_signature_params(builtin_id, sig, &manifest, &enums, callee, None);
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
        let mut has_receiver_member = false;
        for (method_name, builtin_id) in methods {
            let Some(sig) = manifest.signature(builtin_id) else {
                continue;
            };
            if sig.receiver.is_some() {
                has_receiver_member = true;
                continue;
            }
            has_static_member = true;
            let callee = format!("{selector_name}.{method_name}");
            let return_name = resolve_type_name(&sig.result, &manifest);
            let is_handle_result = matches!(
                sig.result,
                ScriptType::Named(sym) if manifest.foreign_nominal(sym).is_none()
            );
            if !is_handle_result && !matches!(sig.result, ScriptType::Unit | ScriptType::Never) {
                continue;
            }
            let Some(builder_type) = return_name else {
                continue;
            };
            let params = convert_signature_params(builtin_id, sig, &manifest, &enums, &callee, None);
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
        } else if has_receiver_member {
            builder_types.insert(selector_name.to_string());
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
                        let property = infer_fluent_property_meta(
                            target_name,
                            method_name.as_str(),
                            is_terminal,
                        );
                        method_schemas.push(FluentMethodSchema {
                            name: method_name.clone(),
                            params: converted_params,
                            return_type: return_type_name,
                            is_terminal,
                            is_statement_commit: false,
                            property,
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
        let selector_methods = manifest
            .selectors_for(&selector)
            .into_iter()
            .flatten()
            .filter(|(_, builtin_id)| {
                manifest
                    .signature(*builtin_id)
                    .is_some_and(|sig| sig.receiver.is_some())
            });
        let extra_receiver_methods = named_receiver_methods
            .get(&selector)
            .into_iter()
            .flatten()
            .copied();

        let existing_names: BTreeSet<String> = builders
            .get(&selector)
            .map(|b| b.methods.iter().map(|m| m.name.clone()).collect())
            .unwrap_or_default();
        let mut seen_names = existing_names;
        let mut method_schemas = Vec::new();
        for (method_name, builtin_id) in selector_methods.chain(extra_receiver_methods) {
            if !seen_names.insert(method_name.to_string()) {
                continue;
            }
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
            let params = convert_signature_params(
                builtin_id,
                sig,
                &manifest,
                &enums,
                &selector,
                Some(method_name),
            );
            let property = infer_fluent_property_meta(&selector, method_name, is_terminal);
            method_schemas.push(FluentMethodSchema {
                name: method_name.to_string(),
                params,
                return_type,
                is_terminal,
                is_statement_commit,
                property,
            });
        }
        if !method_schemas.is_empty() {
            builders
                .entry(selector.clone())
                .or_insert_with(|| FluentBuilderSchema {
                    type_name: selector,
                    methods: Vec::new(),
                })
                .methods
                .extend(method_schemas);
        }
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
                source: "let name: String = @common.alice()".into(),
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
        assert_eq!(
            script_domain_for_source("ui/alice.hks", "global fn alice() -> UiNode { canvas {} }"),
            Some(ScriptDomain::Ui)
        );
        assert_eq!(
            script_domain_for_source("screens/alice.hks", "global fn alice() -> UiNode { canvas {} }"),
            Some(ScriptDomain::Ui)
        );
        assert_eq!(
            script_domain_for_source("scripts/alice.hks", "\"hello\""),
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
        assert_eq!(module.namespace.as_deref(), None);
        hiraku_script::parse_program(&module.source).expect("embedded UI library");
    }

    #[test]
    fn check_ui_sources_isolates_imported_ui_libraries_per_entry_contract() {
        let sources = vec![
            ScriptSource {
                path: "ui/shared_unit.hks".into(),
                namespace: None,
                source: r#"
                    global fn renderClose(close: Fn() -> Unit) -> UiNode {
                        canvas {
                            button { text("Close") }.onClick { close() }
                        }.onBack { close() }
                    }
                "#
                .into(),
            },
            ScriptSource {
                path: "ui/unit_screen.hks".into(),
                namespace: None,
                source: r#"
                    let .{ renderClose } = @shared_unit
                    global fn main(close: Fn() -> Unit) -> UiNode {
                        renderClose(close)
                    }
                "#
                .into(),
            },
            ScriptSource {
                path: "ui/string_screen.hks".into(),
                namespace: None,
                source: r#"
                    global fn pick(close: Fn(String) -> Unit) -> UiNode {
                        canvas {
                            button { text("Pick") }.onClick { close("picked") }
                        }.onBack { close("") }
                    }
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

    #[test]
    fn fluent_api_schema_covers_all_story_constructors_builders_and_enums() {
        let schema = fluent_api_schema();

        // Private intrinsics must never leak into public authoring constructors.
        assert!(
            schema
                .constructors
                .iter()
                .all(|c| !c.callee.starts_with("intrinsics")),
            "internal intrinsics must not be exposed as authoring constructors"
        );

        // 1) Core staging, picture, composition, curtain, video, movie, camera, audio,
        //    printer, UI overlay, stage, navigation, and timing constructors.
        let expected_constructors: &[(&str, &str)] = &[
            ("bg", "PictureShowBuilder"),
            ("cg", "PictureShowBuilder"),
            ("char", "Actor"),
            ("scene.picture", "PictureShowBuilder"),
            ("scene.transformPicture", "PictureTransformBuilder"),
            ("scene.hidePicture", "PictureHideBuilder"),
            ("scene.tintPicture", "PictureTintBuilder"),
            ("scene.noisePicture", "SceneEffectBuilder"),
            ("scene.captureComposition", "SceneEffectBuilder"),
            ("scene.revealComposition", "CompositionRevealBuilder"),
            ("scene.curtain", "CurtainBuilder"),
            ("scene.shake", "SceneTimedBuilder"),
            ("scene.startShake", "Unit"),
            ("scene.stopShake", "Unit"),
            ("scene.clearPictures", "SceneEffectBuilder"),
            ("scene.hideCharacters", "SceneFadeBuilder"),
            ("scene.video", "PictureShowBuilder"),
            ("scene.clipRect", "SceneClipBuilder"),
            ("scene.clipPicture", "SceneEffectBuilder"),
            ("scene.removeClip", "SceneEffectBuilder"),
            ("scene.blurPicture", "SceneFadeBuilder"),
            ("scene.movePicture", "PictureTransformBuilder"),
            ("scene.pivotPicture", "SceneEffectBuilder"),
            ("scene.oscillatePicture", "SceneTimedBuilder"),
            ("scene.startPictureJitter", "SceneEffectBuilder"),
            ("scene.stopPictureMotion", "SceneEffectBuilder"),
            ("scene.waitPictureReady", "SceneEffectBuilder"),
            ("scene.postProcess", "SceneEffectBuilder"),
            ("scene.postProcessPicture", "SceneEffectBuilder"),
            ("movie", "MovieBuilder"),
            ("movie.stop", "MovieStopBuilder"),
            ("camera", "CameraBuilder"),
            ("bgm", "MusicBuilder"),
            ("sfx", "SfxBuilder"),
            ("voice", "VoiceBuilder"),
            ("audio.stop", "AudioStopBuilder"),
            ("audio.volume", "AudioVolumeBuilder"),
            ("audio.stopVoice", "Unit"),
            ("playback.playGuide", "Unit"),
            ("delay", "DelayBuilder"),
            ("printer.hide", "PrinterHideBuilder"),
            ("printer.show", "Unit"),
            ("printer.clear", "Unit"),
            ("printer.keep", "Unit"),
            ("ui.mount", "UiMountBuilder"),
            ("ui.set", "Unit"),
            ("stage.open", "StageLoadBuilder"),
            ("clock.countdown", "CountdownBuilder"),
            ("story.goto", "Never"),
            ("story.call", "Unit"),
            ("story.sceneTitles", "Unit"),
            ("storage.save", "Unit"),
            ("storage.load", "Unit"),
            ("storage.delete", "Unit"),
            ("storage.setSuspendSlot", "Unit"),
        ];
        for (callee, expected_builder) in expected_constructors {
            let ctor = schema
                .constructor(callee)
                .unwrap_or_else(|| panic!("expected constructor `{callee}` in schema"));
            assert_eq!(
                ctor.builder_type, *expected_builder,
                "constructor `{callee}` builder_type mismatch"
            );
        }

        // Verify constructor AssetHints and optional overload arities.
        let assert_ctor_hint = |callee: &str, idx: usize, expected_hint: AssetHint| {
            let ctor = schema.constructor(callee).expect(callee);
            assert_eq!(
                ctor.params[idx].kind,
                FluentParamKind::String {
                    asset_hint: expected_hint
                },
                "constructor `{callee}` param {idx} expected AssetHint::{expected_hint:?}"
            );
        };
        assert_ctor_hint("bg", 0, AssetHint::Texture);
        assert_ctor_hint("cg", 0, AssetHint::Texture);
        assert_ctor_hint("char", 0, AssetHint::Character);
        assert_ctor_hint("scene.picture", 0, AssetHint::None);
        assert_ctor_hint("scene.picture", 1, AssetHint::Texture);
        assert_ctor_hint("scene.video", 0, AssetHint::None);
        assert_ctor_hint("scene.video", 1, AssetHint::Movie);
        assert_ctor_hint("movie", 0, AssetHint::Movie);
        assert_ctor_hint("bgm", 0, AssetHint::Music);
        assert_ctor_hint("sfx", 0, AssetHint::Sfx);
        assert_ctor_hint("voice", 0, AssetHint::Voice);
        assert_ctor_hint("playback.playGuide", 0, AssetHint::Voice);
        assert_ctor_hint("stage.open", 0, AssetHint::Stage);
        assert_ctor_hint("story.goto", 0, AssetHint::Script);
        assert_ctor_hint("story.call", 0, AssetHint::Script);

        let movie_stop = schema.constructor("movie.stop").expect("movie.stop");
        assert_eq!(movie_stop.params.len(), 1);
        assert!(movie_stop.params[0].optional);

        let ui_mount = schema.constructor("ui.mount").expect("ui.mount");
        assert_eq!(ui_mount.params.len(), 2);
        assert!(!ui_mount.params[0].optional);
        assert!(ui_mount.params[1].optional);

        let audio_stop = schema.constructor("audio.stop").expect("audio.stop");
        assert_eq!(
            audio_stop.params[0].kind,
            FluentParamKind::Enum {
                enum_names: vec!["AudioStopTarget".into()],
            }
        );

        // 2) Builder methods & modifiers across all domains.
        let assert_builder_methods = |builder_name: &str, expected_methods: &[&str]| {
            let builder = schema
                .builder(builder_name)
                .unwrap_or_else(|| panic!("expected builder `{builder_name}` in schema"));
            for method_name in expected_methods {
                assert!(
                    builder.methods.iter().any(|m| m.name == *method_name),
                    "builder `{builder_name}` missing method `{method_name}`"
                );
            }
        };

        assert_builder_methods(
            "Actor",
            &[
                "pose",
                "show",
                "hide",
                "at",
                "depth",
                "scale",
                "rotation",
                "easing",
                "clip",
                "blur",
                "tint",
                "colorGrade",
                "dissolve",
                "oscillate",
                "jitter",
                "startJitter",
                "stopMotion",
                "offset",
                "focus",
                "time",
                "alias",
                "clone",
                "voice",
            ],
        );
        assert_builder_methods(
            "ActorBuilder",
            &[
                "pose",
                "show",
                "hide",
                "at",
                "depth",
                "scale",
                "rotation",
                "easing",
                "clip",
                "blur",
                "tint",
                "colorGrade",
                "dissolve",
                "oscillate",
                "jitter",
                "stopMotion",
                "offset",
                "focus",
                "time",
                "commit",
                "await",
            ],
        );
        assert_builder_methods(
            "PictureShowBuilder",
            &[
                "at",
                "size",
                "layer",
                "scale",
                "scaleAxes",
                "rotation",
                "easing",
                "blur",
                "tint",
                "grayscaleGamma",
                "dissolve",
                "transition",
                "screenSpace",
                "view",
                "slice",
                "frame",
                "x",
                "y",
                "looped",
                "time",
                "commit",
                "await",
            ],
        );
        assert_builder_methods(
            "PictureTransformBuilder",
            &[
                "at",
                "x",
                "y",
                "scale",
                "scaleAxes",
                "rotation",
                "time",
                "easing",
                "commit",
                "await",
            ],
        );
        assert_builder_methods("PictureHideBuilder", &["to", "time", "easing", "commit", "await"]);
        assert_builder_methods("PictureExitBuilder", &["time", "easing", "commit", "await"]);
        assert_builder_methods("PictureTintBuilder", &["time", "easing", "commit", "await"]);
        assert_builder_methods(
            "CompositionRevealBuilder",
            &["dissolve", "time", "easing", "commit", "await"],
        );
        assert_builder_methods(
            "CurtainBuilder",
            &["color", "dissolve", "time", "commit", "await"],
        );
        assert_builder_methods("SceneFadeBuilder", &["time", "commit", "await"]);
        assert_builder_methods("SceneTimedBuilder", &["time", "commit", "await"]);
        assert_builder_methods("SceneEffectBuilder", &["commit", "await"]);
        assert_builder_methods(
            "SceneClipBuilder",
            &["mask", "at", "rotation", "commit", "await"],
        );
        assert_builder_methods(
            "CameraBuilder",
            &[
                "at",
                "offset",
                "zoom",
                "viewScale",
                "blur",
                "rotation",
                "roll",
                "projection",
                "reset",
                "time",
                "easing",
                "commit",
                "await",
            ],
        );
        assert_builder_methods(
            "PostProcess",
            &["blur", "exposure", "saturation", "grayscaleGamma"],
        );
        assert_builder_methods(
            "MusicBuilder",
            &["channel", "looped", "volume", "time", "commit", "await"],
        );
        assert_builder_methods("SfxBuilder", &["channel", "volume", "time", "commit", "await"]);
        assert_builder_methods(
            "NamedSfxBuilder",
            &["channel", "looped", "voices", "volume", "time", "commit", "await"],
        );
        assert_builder_methods(
            "VoiceBuilder",
            &["channel", "volume", "enabled", "commit", "await"],
        );
        assert_builder_methods("AudioStopBuilder", &["time", "commit", "await"]);
        assert_builder_methods("AudioVolumeBuilder", &["time", "commit", "await"]);
        assert_builder_methods("MovieBuilder", &["commit", "await"]);
        assert_builder_methods("MovieStopBuilder", &["time", "commit", "await"]);
        assert_builder_methods(
            "DelayBuilder",
            &["time", "interruptible", "unscaled", "commit", "await"],
        );
        assert_builder_methods("PrinterHideBuilder", &["keep", "time", "commit", "await"]);
        assert_builder_methods("UiMountBuilder", &["time", "commit", "await"]);
        assert_builder_methods("ChoiceOption", &["enable", "params"]);

        // Verify key builder method AssetHints & transitions.
        let assert_method_hint =
            |builder_name: &str, method_name: &str, idx: usize, expected_hint: AssetHint| {
                let method = schema
                    .builder(builder_name)
                    .expect(builder_name)
                    .methods
                    .iter()
                    .find(|m| m.name == method_name)
                    .unwrap_or_else(|| panic!("{builder_name}.{method_name} missing"));
                assert_eq!(
                    method.params[idx].kind,
                    FluentParamKind::String {
                        asset_hint: expected_hint
                    },
                    "{builder_name}.{method_name} param {idx} expected AssetHint::{expected_hint:?}"
                );
            };
        assert_method_hint("Actor", "pose", 0, AssetHint::CharacterPose);
        assert_method_hint("ActorBuilder", "pose", 0, AssetHint::CharacterPose);
        assert_method_hint("Actor", "dissolve", 0, AssetHint::Texture);
        assert_method_hint("ActorBuilder", "dissolve", 0, AssetHint::Texture);
        assert_method_hint("Actor", "voice", 0, AssetHint::Voice);
        assert_method_hint("PictureShowBuilder", "dissolve", 0, AssetHint::Texture);
        assert_method_hint("CompositionRevealBuilder", "dissolve", 0, AssetHint::Texture);
        assert_method_hint("CurtainBuilder", "dissolve", 0, AssetHint::Texture);
        assert_method_hint("SceneClipBuilder", "mask", 0, AssetHint::Texture);
        assert_method_hint("Stage", "setEffect", 0, AssetHint::Effect);
        assert_method_hint("CountdownBuilder", "onExpire", 0, AssetHint::Script);

        let sfx_channel = schema
            .builder("SfxBuilder")
            .unwrap()
            .methods
            .iter()
            .find(|m| m.name == "channel")
            .unwrap();
        assert_eq!(sfx_channel.return_type, "NamedSfxBuilder");
        assert!(!sfx_channel.is_terminal);

        let pic_looped = schema
            .builder("PictureShowBuilder")
            .unwrap()
            .methods
            .iter()
            .find(|m| m.name == "looped")
            .unwrap();
        assert_eq!(pic_looped.params.len(), 1);
        assert_eq!(pic_looped.params[0].kind, FluentParamKind::Bool);
        assert!(!pic_looped.is_terminal);

        // Verify property-centric Inspector metadata (pinned, cardinality, groups).
        let actor_pose = schema
            .builder("Actor")
            .unwrap()
            .methods
            .iter()
            .find(|m| m.name == "pose")
            .unwrap();
        assert_eq!(actor_pose.property.cardinality, FluentCardinality::OrderedList);
        assert!(actor_pose.property.pinned);
        assert_eq!(actor_pose.property.label, "Poses");

        let actor_at = schema
            .builder("ActorBuilder")
            .unwrap()
            .methods
            .iter()
            .find(|m| m.name == "at")
            .unwrap();
        assert_eq!(actor_at.property.cardinality, FluentCardinality::Singleton);
        assert!(actor_at.property.pinned);
        assert_eq!(actor_at.property.group, "Transform");

        let actor_show = schema
            .builder("ActorBuilder")
            .unwrap()
            .methods
            .iter()
            .find(|m| m.name == "show")
            .unwrap();
        assert_eq!(
            actor_show.property.cardinality,
            FluentCardinality::ExclusiveGroup("visibility")
        );

        let pic_at = schema
            .builder("PictureShowBuilder")
            .unwrap()
            .methods
            .iter()
            .find(|m| m.name == "at")
            .unwrap();
        assert!(pic_at.property.pinned);
        assert_eq!(pic_at.property.group, "Transform");

        // 3) Enum schemas and variants match runtime registrations.
        let assert_enum_variants = |enum_name: &str, expected_variants: &[(&str, usize)]| {
            let en = schema
                .enum_schema(enum_name)
                .unwrap_or_else(|| panic!("expected enum `{enum_name}` in schema"));
            for (variant_name, arity) in expected_variants {
                assert!(
                    en.variants
                        .iter()
                        .any(|v| v.name == *variant_name && v.params.len() == *arity),
                    "enum `{enum_name}` missing variant `.{variant_name}` with {arity} param(s); found: {:?}",
                    en.variants
                );
            }
        };

        assert_enum_variants("AudioStopTarget", &[("bgm", 0), ("named", 1)]);
        assert_enum_variants("PictureTransition", &[("tween", 0), ("fade", 0)]);
        assert_enum_variants(
            "Easing",
            &[
                ("linear", 0),
                ("easeIn", 0),
                ("easeOut", 0),
                ("easeInOut", 0),
                ("smoothStep", 0),
                ("cubicBezier", 4),
            ],
        );
        assert_enum_variants("Point", &[("pos", 2), ("rel", 2)]);
        assert_enum_variants("ActorSlot", &[("left", 0), ("center", 0), ("right", 0)]);
        assert_enum_variants(
            "CameraScope",
            &[("background", 0), ("scene", 0), ("canvas", 0), ("ui", 0)],
        );
        assert_enum_variants(
            "CameraProjection",
            &[("orthographic", 0), ("perspective", 0)],
        );
        assert_enum_variants("PostProcess", &[("identity", 0)]);
        assert_enum_variants("ViewClip", &[("full", 0), ("left", 2), ("right", 2)]);
        assert_enum_variants(
            "NavigationResetValue",
            &[("none", 0), ("presentation", 0), ("session", 0)],
        );
        assert_enum_variants(
            "UiRole",
            &[
                ("loading", 0),
                ("title", 0),
                ("settings", 0),
                ("dialogue", 0),
                ("choice", 0),
                ("menu", 0),
                ("history", 0),
                ("book", 0),
                ("save", 0),
                ("load", 0),
                ("gallery", 0),
            ],
        );
    }

    #[test]
    fn compose_character_preview_resolves_basis_recursive_expressions_slot_overrides_and_textures() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "hiraku-authoring-preview-test-{}-{}",
            std::process::id(),
            id
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("characters")).unwrap();
        std::fs::create_dir_all(root.join("textures/characters")).unwrap();
        std::fs::create_dir_all(root.join("textures/backgrounds")).unwrap();

        std::fs::write(
            root.join("settings.hson"),
            r#".{ texturesDir: "textures", charactersDir: "characters" }"#,
        )
        .unwrap();
        std::fs::write(
            root.join("textures/characters/hero.texture.hson"),
            r#".{
                image: "hero_atlas.png",
                regions: .{
                    "hero/body": (0.0, 0.0, 400.0, 800.0),
                    "hero/arm_down": (400.0, 0.0, 120.0, 300.0),
                    "hero/arm_wave": (520.0, 0.0, 140.0, 320.0),
                    "hero/eyes_normal": (660.0, 0.0, 100.0, 40.0),
                    "hero/eyes_smile": (660.0, 40.0, 100.0, 40.0),
                    "hero/hair_mask": (660.0, 80.0, 100.0, 40.0),
                    "hero/mouth_closed": (660.0, 120.0, 60.0, 30.0),
                    "hero/mouth_open": (660.0, 150.0, 60.0, 30.0),
                    "hero/sweat": (660.0, 180.0, 30.0, 30.0),
                }
            }"#,
        )
        .unwrap();
        std::fs::write(
            root.join("textures/backgrounds/courtyard.texture.hson"),
            r#".{ name: "bg/courtyard", image: "courtyard.png" }"#,
        )
        .unwrap();
        std::fs::write(
            root.join("characters/Hero.char.hson"),
            r#".{
                name: "hero",
                slots: ["body", "arm", "eyes", "hair", "mouth", "sweat"],
                parts: .{
                    "body_base": .{ texture: "hero/body", slot: "body", offset: (0.0, -100.0), layer: 1.0 },
                    "arm_down": .{ texture: "hero/arm_down", slot: "arm", offset: (120.0, 20.0), layer: 5.0 },
                    "arm_wave": .{ texture: "hero/arm_wave", slot: "arm", offset: (140.0, 60.0), layer: 6.0 },
                    "eyes_normal": .{ texture: "hero/eyes_normal", slot: "eyes", offset: (0.0, 260.0), layer: 10.0, mask: .{ kind: "write", ref: 1 } },
                    "eyes_smile": .{ texture: "hero/eyes_smile", slot: "eyes", offset: (0.0, 260.0), layer: 10.0, mask: .{ kind: "write", ref: 1 } },
                    "hair_overlay": .{ texture: "hero/hair_mask", slot: "hair", offset: (0.0, 260.0), layer: 11.0, mask: .{ kind: "read", ref: 1 }, color: [255, 255, 255, 96] },
                    "mouth_closed": .{ texture: "hero/mouth_closed", slot: "mouth", offset: (0.0, 210.0), layer: 8.0 },
                    "mouth_open": .{ texture: "hero/mouth_open", slot: "mouth", offset: (0.0, 210.0), layer: 8.0 },
                    "sweat_drop": .{ texture: "hero/sweat", slot: "sweat", offset: (55.0, 250.0), layer: 12.0, blend: "multiply" },
                },
                expressions: .{
                    "__clear_sweat": .{ slot: "sweat", parts: [] },
                    "Arm1": .{ parts: ["arm_down"] },
                    "Arm2": .{ parts: ["arm_wave"] },
                    "Arm10": .{ parts: ["arm_wave"] },
                    "SweatOn": .{ parts: ["sweat_drop"] },
                    "SweatOff": .{ expressions: ["__clear_sweat"] },
                    "Normal": .{ expressions: ["eyes_normal", "hair_overlay", "mouth_closed", "SweatOff"] },
                    "Happy": .{ expressions: ["eyes_smile", "hair_overlay", "mouth_open", "SweatOn"] },
                    "Default": .{ expressions: ["Normal"] },
                },
                basis: ["body_base", "Arm1", "Default"],
            }"#,
        )
        .unwrap();

        // 1) Default basis resolution (no extra poses)
        let default_spec =
            compose_character_preview(&root, "hero", &[]).expect("basis preview resolves");
        let default_ids: Vec<&str> = default_spec
            .layers
            .iter()
            .map(|l| l.part_id.as_str())
            .collect();
        assert_eq!(
            default_ids,
            vec!["body_base", "arm_down", "mouth_closed", "eyes_normal", "hair_overlay"],
            "layers must be sorted back-to-front by layer ascending"
        );
        assert_eq!(
            default_spec.layers[0].image_path,
            root.join("textures/characters/hero_atlas.png")
        );
        assert_eq!(default_spec.layers[0].texture_id, "hero/body");
        assert_eq!(default_spec.layers[0].rect, Some([0.0, 0.0, 400.0, 800.0]));
        assert_eq!(default_spec.layers[0].offset, [0.0, -100.0]);
        assert_eq!(
            default_spec.layers[3].mask,
            Some(CharacterPreviewMask {
                kind: PreviewMaskKind::Write,
                reference: 1,
                visible: true,
                coverage: PreviewMaskCoverage::Stencil,
            })
        );
        assert_eq!(default_spec.layers[4].color, [255, 255, 255, 96]);

        // 2) Recursive expression + stacked arm override + slot clear
        let stacked = compose_character_preview(
            &root,
            "hero",
            &["Happy".into(), "Arm2".into(), "SweatOff".into()],
        )
        .expect("stacked pose preview resolves");
        let stacked_ids: Vec<&str> = stacked.layers.iter().map(|l| l.part_id.as_str()).collect();
        assert_eq!(
            stacked_ids,
            vec!["body_base", "arm_wave", "mouth_open", "eyes_smile", "hair_overlay"]
        );

        // 3) Verify multiply blend on SweatOn
        let sweaty = compose_character_preview(&root, "hero", &["Happy".into()])
            .expect("happy pose includes sweat");
        let sweat_layer = sweaty
            .layers
            .iter()
            .find(|l| l.part_id == "sweat_drop")
            .expect("sweat layer present");
        assert_eq!(sweat_layer.blend, PreviewBlendMode::Multiply);
        assert_eq!(sweat_layer.slot_name.as_deref(), Some("sweat"));

        // 4) Pose grouping filters internal __ expressions and natural-sorts Arm1, Arm2, Arm10
        let groups = character_pose_groups(&root, "hero").expect("pose groups");
        assert_eq!(groups[0].category, "Presets");
        assert!(groups[0].poses.contains(&"Default".to_string()));
        assert!(groups[0].poses.contains(&"Happy".to_string()));
        assert!(groups[0].poses.contains(&"Normal".to_string()));
        let arm_group = groups
            .iter()
            .find(|g| g.category == "arm")
            .expect("arm slot group");
        assert_eq!(arm_group.poses, vec!["Arm1", "Arm2", "Arm10"]);
        let sweat_group = groups
            .iter()
            .find(|g| g.category == "sweat")
            .expect("sweat slot group");
        assert_eq!(sweat_group.poses, vec!["SweatOff", "SweatOn"]);
        assert!(
            groups
                .iter()
                .all(|g| g.poses.iter().all(|p| !p.starts_with("__"))),
            "internal __ expressions must not leak into user-facing pose groups"
        );

        // 5) Texture resolution for background & atlas region
        let bg = resolve_texture_preview(&root, "bg/courtyard").expect("bg texture resolves");
        assert_eq!(bg.image_path, root.join("textures/backgrounds/courtyard.png"));
        assert_eq!(bg.rect, None);

        let region = resolve_texture_preview(&root, "hero/eyes_smile").expect("region resolves");
        assert_eq!(region.image_path, root.join("textures/characters/hero_atlas.png"));
        assert_eq!(region.rect, Some([660.0, 40.0, 100.0, 40.0]));

        let all = resolve_all_texture_previews(&root).expect("all textures");
        assert!(all.iter().any(|t| t.texture_id == "bg/courtyard"));
        assert!(all.iter().any(|t| t.texture_id == "hero/body"));

        let _ = std::fs::remove_dir_all(&root);
    }
}
