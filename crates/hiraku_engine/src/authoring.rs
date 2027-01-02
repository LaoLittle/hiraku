//! Read-only script API descriptions for editor and language-service integrations.
//!
//! These descriptions come from the same native registries and embedded HKS
//! modules used by the runtime. They do not instantiate a VM, grant capabilities,
//! or execute project source.

use hiraku_script::{BuiltinManifest, ScriptSource};

pub mod authoring_schema;
pub mod hson_schemas;
pub mod lint;

pub use authoring_schema::{
    IntoHarvestModule, harvest_script_module_schemas, universal_schema_bundle,
};
pub use hiraku_schema::{PluginSchemaBundle, ScriptDomain as SchemaDomain};
pub use hson_schemas::{data_schema_bundle, hson_document_root_schema};
pub use lint::{
    CODE_AUTHORING_HARD_RANGE_EXCEEDED, CODE_RUNTIME_CONTRACT_VIOLATION, check_authoring_literals,
    check_authoring_literals_with_bundles,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptDomain {
    Story,
    Ui,
}

impl From<ScriptDomain> for hiraku_schema::ScriptDomain {
    fn from(domain: ScriptDomain) -> Self {
        match domain {
            ScriptDomain::Story => Self::Story,
            ScriptDomain::Ui => Self::Ui,
        }
    }
}

impl TryFrom<hiraku_schema::ScriptDomain> for ScriptDomain {
    type Error = ();

    fn try_from(domain: hiraku_schema::ScriptDomain) -> Result<Self, Self::Error> {
        match domain {
            hiraku_schema::ScriptDomain::Story => Ok(Self::Story),
            hiraku_schema::ScriptDomain::Ui => Ok(Self::Ui),
            hiraku_schema::ScriptDomain::Data => Err(()),
        }
    }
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
    check_story_sources_impl(sources, None, &crate::script::custom_modules::CustomNativeModules::default())
}

/// Checks story `.hks` sources against built-in capabilities plus host-registered
/// [`crate::CustomNativeModules`].
pub fn check_story_sources_with_modules(
    sources: Vec<ScriptSource>,
    modules: &crate::script::custom_modules::CustomNativeModules,
) -> Vec<hiraku_script::Diagnostic> {
    check_story_sources_impl(sources, None, modules)
}

/// Runs a trusted tooling pass with the same standard library and capability
/// policy as normal story compilation. Observations are valid only when this
/// check returns no error diagnostics; the pass never executes script code.
pub fn check_story_sources_with_hir_pass(
    sources: Vec<ScriptSource>,
    pass: &mut dyn hiraku_script::hir::HirPass,
) -> Vec<hiraku_script::Diagnostic> {
    check_story_sources_impl(
        sources,
        Some(pass),
        &crate::script::custom_modules::CustomNativeModules::default(),
    )
}

fn check_story_sources_impl(
    sources: Vec<ScriptSource>,
    pass: Option<&mut dyn hiraku_script::hir::HirPass>,
    modules: &crate::script::custom_modules::CustomNativeModules,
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
    if let Err(errors) =
        crate::script::story::compile_library_project_with_pass_and_modules(sources, pass, modules)
    {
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
    check_ui_source_with_modules(
        path,
        source,
        &crate::script::custom_modules::CustomNativeModules::default(),
    )
}

/// Checks one standalone UI `.hks` source against built-ins plus host-registered
/// [`crate::CustomNativeModules`].
pub fn check_ui_source_with_modules(
    path: &str,
    source: &str,
    modules: &crate::script::custom_modules::CustomNativeModules,
) -> Vec<hiraku_script::Diagnostic> {
    let mut diagnostics = Vec::new();
    match hiraku_script::parse_program(source) {
        Ok(program) => diagnostics.extend(program.warnings.iter()
            .map(|warning| warning.diagnostic(hiraku_script::SourceId::new(path)))),
        Err(errors) => return errors.into_iter()
            .map(|error| error.diagnostic(hiraku_script::SourceId::new(path))).collect(),
    }
    diagnostics.extend(crate::script::ui::check_ui_source_with_modules(path, source, modules));
    diagnostics
}

/// Check each UI entry independently against one shared project library catalog.
/// Story model inference and neutral-library classification run once.
pub fn check_ui_sources(sources: Vec<ScriptSource>) -> Vec<hiraku_script::Diagnostic> {
    crate::script::ui::check_ui_project_sources(sources)
}

/// Same as [`check_ui_sources`], including host-registered [`crate::CustomNativeModules`].
pub fn check_ui_sources_with_modules(
    sources: Vec<ScriptSource>,
    modules: &crate::script::custom_modules::CustomNativeModules,
) -> Vec<hiraku_script::Diagnostic> {
    crate::script::ui::check_ui_project_sources_with_modules(sources, modules)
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

/// Same as [`check_ui_entry_source`], including host-registered [`crate::CustomNativeModules`].
pub fn check_ui_entry_source_with_modules(
    entry_path: &str,
    sources: &[ScriptSource],
    modules: &crate::script::custom_modules::CustomNativeModules,
) -> Vec<hiraku_script::Diagnostic> {
    crate::script::ui::check_ui_entry_project_source_with_modules(entry_path, sources, modules)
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
    script_api_with_modules(ui, &crate::script::custom_modules::CustomNativeModules::default())
}

/// Same as [`script_api`], including host-registered [`crate::CustomNativeModules`].
pub fn script_api_with_modules(
    ui: bool,
    modules: &crate::script::custom_modules::CustomNativeModules,
) -> ScriptApi {
    if ui {
        let (manifest, source) = crate::script::ui::authoring_api_with_modules(modules);
        ScriptApi {
            manifest,
            sources: vec![
                source,
                crate::script::story::ui_types_source(ScriptDomain::Ui),
                crate::script::story::profile_source(ScriptDomain::Ui),
            ],
        }
    } else {
        ScriptApi {
            manifest: crate::script::capabilities::story_manifest_with_modules(modules),
            sources: vec![
                crate::script::story::dialogue_source(),
                crate::script::story::ui_types_source(ScriptDomain::Story),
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

/// One engine-resolved character definition with its actor mode, declared pose/expression names,
/// declared motion IDs, and optional 3D glTF model virtual path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectCharacterEntry {
    pub id: String,
    pub display_name: String,
    pub kind: String,
    pub poses: Vec<String>,
    pub motions: Vec<String>,
    pub model_path: Option<String>,
}

impl Default for ProjectCharacterEntry {
    fn default() -> Self {
        Self {
            id: String::new(),
            display_name: String::new(),
            kind: "layered2d".to_string(),
            poses: Vec::new(),
            motions: Vec::new(),
            model_path: None,
        }
    }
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
                .map(|(id, def)| {
                    let kind = def.kind.as_str().to_string();
                    let poses = def.public_pose_names();
                    let motions = def.motions.keys().cloned().collect();
                    let model_path = def.gltf.as_ref().map(|g| g.model.clone());
                    ProjectCharacterEntry {
                        id,
                        display_name: def.name,
                        kind,
                        poses,
                        motions,
                        model_path,
                    }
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

/// Authoring semantic type of a texture, matching `textureType` in `.texture.hson`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PreviewTextureType {
    #[default]
    Color,
    Mask,
    Data,
}

impl From<crate::texture::artwork::TextureType> for PreviewTextureType {
    fn from(value: crate::texture::artwork::TextureType) -> Self {
        match value {
            crate::texture::artwork::TextureType::Color => Self::Color,
            crate::texture::artwork::TextureType::Mask => Self::Mask,
            crate::texture::artwork::TextureType::Data => Self::Data,
        }
    }
}

/// Authored color space of a texture, matching `colorSpace` in `.texture.hson`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PreviewColorSpace {
    #[default]
    Srgb,
    Linear,
}

impl From<crate::texture::artwork::ColorSpace> for PreviewColorSpace {
    fn from(value: crate::texture::artwork::ColorSpace) -> Self {
        match value {
            crate::texture::artwork::ColorSpace::Srgb => Self::Srgb,
            crate::texture::artwork::ColorSpace::Linear => Self::Linear,
        }
    }
}

/// Returns true when `path` refers to a `.texture.hson` descriptor (ignoring any `#label` suffix).
pub fn is_texture_hson_str(path: &str) -> bool {
    crate::texture::composite::is_texture_hson_str(path)
}

/// Validates a texture descriptor `image` reference using the exact runtime catalog/loader rules
/// (rejecting nested `.texture.hson` including `inner.texture.hson#label.png`, URI schemes,
/// trailing `#`, `#label` sub-assets, and malformed `AssetPath` syntax).
pub fn validate_texture_image_reference(raw: &str, resolved: Option<&str>) -> Result<(), String> {
    crate::texture::composite::validate_texture_image_reference(raw, resolved, false)
}

/// Normalizes a relative virtual asset path using `/` separators while rejecting rooted paths,
/// URI schemes, `#` sub-asset labels, drive prefixes, and `..` traversals escaping the project asset root.
pub fn normalize_virtual_asset_path(raw: &str) -> Result<String, String> {
    crate::texture::composite::normalize_virtual_asset_path(raw)
}

/// Resolves a composite `.texture.hson` layer path against its descriptor's virtual path using
/// the exact same containment rules as runtime composite loading.
pub fn resolve_composite_layer_virtual_path(
    descriptor_virtual_path: &str,
    relative: &str,
) -> Result<String, String> {
    crate::texture::composite::resolve_layer_virtual_path(descriptor_virtual_path, relative)
}

/// One resolved layer in a composed character standing-art preview, sorted back-to-front by `layer`.
#[derive(Clone, Debug, PartialEq)]
pub struct CharacterPreviewLayer {
    pub part_id: String,
    pub slot_name: Option<String>,
    pub texture_id: String,
    /// Authoritative virtual path within the project asset root (never redirected to physical disk).
    pub virtual_path: String,
    /// Originating `.texture.hson` descriptor virtual path when backed by a texture descriptor (T6).
    pub descriptor_path: Option<String>,
    pub image_path: std::path::PathBuf,
    /// Optional sub-rectangle `[left, top, width, height]` in source image pixels when backed by an atlas.
    pub rect: Option<[f32; 4]>,
    /// Part center offset `[x, y]` in Hiraku Y-up pixels relative to the character origin.
    pub offset: [f32; 2],
    pub layer: f32,
    pub blend: PreviewBlendMode,
    pub mask: Option<CharacterPreviewMask>,
    pub color: [u8; 4],
    pub texture_type: PreviewTextureType,
    pub color_space: PreviewColorSpace,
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
    /// Originating `.texture.hson` descriptor virtual path when backed by a texture descriptor (T6).
    pub descriptor_path: Option<String>,
    pub image_path: std::path::PathBuf,
    /// Optional sub-rectangle `[left, top, width, height]` in source image pixels for atlas regions.
    pub rect: Option<[f32; 4]>,
    pub texture_type: PreviewTextureType,
    pub color_space: PreviewColorSpace,
}

/// Resolves the project's configured `texturesDir` virtual path using runtime `settings.hson` rules,
/// falling back to `"textures"` when `settings.hson` is absent or invalid.
///
/// Inspects `overlay` by reference for `"settings.hson"` without cloning `overlay`'s file buffers.
pub fn resolve_textures_dir_virtual_path(
    asset_root: &std::path::Path,
    overlay: Option<&crate::vfs::VfsOverlay>,
) -> String {
    let mut vfs = crate::vfs::HdpVfs::new_with_config(asset_root, "settings.hson", "startup.hks");
    if let Some(ov) = overlay
        && let Some(override_res) =
            crate::vfs::lookup_overlay_settings_override(ov, "settings.hson")
    {
        match override_res {
            Ok(pinned_bytes) => {
                vfs = vfs.with_pinned_settings_bytes(pinned_bytes);
            }
            Err(()) => return "textures".to_string(),
        }
    }
    vfs.load_textures_dir_path()
        .map(|p| p.trim_start_matches('/').replace('\\', "/"))
        .unwrap_or_else(|_| "textures".to_string())
}

/// Cached read-only preview catalog for fast repeated pose composition and texture lookups in editors.
#[derive(Clone, Debug)]
pub struct AuthoringPreviewCatalog {
    asset_root: std::path::PathBuf,
    overlay: std::sync::Arc<crate::vfs::VfsOverlay>,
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
        let overlay_arc = vfs.overlay();
        let textures = crate::texture::load_texture_catalog(&vfs)
            .map_err(|err| format!("failed to load texture catalog: {err}"))?;
        let characters = crate::character::load_character_catalog(&vfs)
            .map_err(|err| format!("failed to load character catalog: {err}"))?;
        Ok(Self {
            asset_root: asset_root.to_path_buf(),
            overlay: overlay_arc,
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

    /// Return the actor mode (`"layered2d"`, `"video"`, or `"gltf"`) for `character_id`.
    pub fn character_kind(&self, character_id: &str) -> Result<&'static str, String> {
        let def = self
            .characters
            .characters
            .get(character_id)
            .ok_or_else(|| format!("character `{character_id}` is not defined"))?;
        Ok(def.kind.as_str())
    }

    /// Return sorted motion IDs declared on `character_id`.
    pub fn character_motions(&self, character_id: &str) -> Result<Vec<String>, String> {
        let def = self
            .characters
            .characters
            .get(character_id)
            .ok_or_else(|| format!("character `{character_id}` is not defined"))?;
        Ok(def.motions.keys().cloned().collect())
    }

    /// Return the resolved on-disk `.glb`/`.gltf` model path for a `"gltf"` character (`None` for other modes).
    pub fn character_model_path(
        &self,
        character_id: &str,
    ) -> Result<Option<std::path::PathBuf>, String> {
        let def = self
            .characters
            .characters
            .get(character_id)
            .ok_or_else(|| format!("character `{character_id}` is not defined"))?;
        Ok(def
            .gltf
            .as_ref()
            .map(|g| resolve_virtual_image_path(&self.asset_root, &self.overlay, &g.model)))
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
                let meta = self.textures.metadata_for_path(&part.path);
                let texture_type = PreviewTextureType::from(meta.texture_type);
                let color_space = PreviewColorSpace::from(
                    meta.color_space
                        .unwrap_or(crate::texture::artwork::ColorSpace::Srgb),
                );
                let virtual_path = part.path.trim_start_matches('/').replace('\\', "/");
                let descriptor_path = self
                    .textures
                    .resolve(&texture_id)
                    .and_then(|def| def.descriptor_path.as_deref())
                    .map(|p| p.trim_start_matches('/').replace('\\', "/"));
                CharacterPreviewLayer {
                    part_id: part.id,
                    slot_name,
                    texture_id,
                    virtual_path,
                    descriptor_path,
                    image_path,
                    rect,
                    offset: [part.offset.x, part.offset.y],
                    layer: part.layer,
                    blend,
                    mask,
                    color: part.color,
                    texture_type,
                    color_space,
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

    /// Resolve a texture catalog ID (such as a background, still, atlas region, or composite
    /// `.texture.hson`) to its authoritative virtual path, disk path, region rect, and color
    /// metadata without collapsing composite descriptors to their first layer.
    pub fn resolve_texture(&self, texture_id: &str) -> Result<TexturePreviewSpec, String> {
        let def = self
            .textures
            .resolve(texture_id)
            .ok_or_else(|| format!("texture `{texture_id}` is not defined"))?;
        Ok(self.build_texture_preview_spec(
            texture_id.to_string(),
            &def.path,
            def.rect,
            def.descriptor_path.as_deref(),
        ))
    }

    /// Resolve all declared textures in the project for browsing/previewing, preserving
    /// authoritative `.texture.hson` composite paths, atlas regions, and color metadata.
    pub fn all_textures(&self) -> Vec<TexturePreviewSpec> {
        self.textures
            .entries_with_details()
            .into_iter()
            .map(|(texture_id, raw_path, raw_rect, descriptor_path)| {
                self.build_texture_preview_spec(
                    texture_id,
                    &raw_path,
                    raw_rect,
                    descriptor_path.as_deref(),
                )
            })
            .collect()
    }

    fn build_texture_preview_spec(
        &self,
        texture_id: String,
        raw_path: &str,
        rect: Option<[f32; 4]>,
        raw_descriptor_path: Option<&str>,
    ) -> TexturePreviewSpec {
        let meta = self.textures.metadata_for_path(raw_path);
        let virtual_path = raw_path.trim_start_matches('/').replace('\\', "/");
        let descriptor_path =
            raw_descriptor_path.map(|p| p.trim_start_matches('/').replace('\\', "/"));
        TexturePreviewSpec {
            texture_id,
            image_path: resolve_virtual_image_path(&self.asset_root, &self.overlay, &virtual_path),
            virtual_path,
            descriptor_path,
            rect,
            texture_type: PreviewTextureType::from(meta.texture_type),
            color_space: PreviewColorSpace::from(
                meta.color_space
                    .unwrap_or(crate::texture::artwork::ColorSpace::Srgb),
            ),
        }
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
    CharacterMotion,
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
    pub name: String,
    pub kind: FluentParamKind,
    /// Whether the argument may be omitted at the call site (trailing native
    /// `Option<T>` or overload-shortened argument).
    pub optional: bool,
    /// Whether the argument explicitly accepts `null` (`T?` / `Option<T>`).
    /// Distinct from `optional`: script-defined `T?` parameters (such as
    /// `Actor.clip(String?)` and `Actor.focus(Bool?)`) are nullable but cannot
    /// be omitted (`optional: false, nullable: true`).
    pub nullable: bool,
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
    /// Non-builder `Unit`/`Never`-returning namespace actions (such as `storage.*`,
    /// `story.{sceneTitles,input,markScene,markOrigin}`, `playback.playGuide`,
    /// `printer.{show,clear,keep,speed}`, `ui.set`, `audio.*Voice`, `scene.{startShake,stopShake}`).
    /// Kept separate from `constructors` so fluent chain parsers do not misclassify them.
    pub actions: Vec<FluentConstructorSchema>,
    pub builders: Vec<FluentBuilderSchema>,
    pub enums: Vec<EnumSchema>,
}

impl FluentApiSchema {
    pub fn constructor(&self, callee: &str) -> Option<&FluentConstructorSchema> {
        self.constructors.iter().find(|entry| entry.callee == callee)
    }

    pub fn action(&self, callee: &str) -> Option<&FluentConstructorSchema> {
        self.actions.iter().find(|entry| entry.callee == callee)
    }

    pub fn builder(&self, type_name: &str) -> Option<&FluentBuilderSchema> {
        self.builders.iter().find(|entry| entry.type_name == type_name)
    }

    pub fn enum_schema(&self, name: &str) -> Option<&EnumSchema> {
        self.enums.iter().find(|entry| entry.name == name)
    }
}

/// Inspect the story scripting manifest and standard modules, returning all
/// fluent constructors, chainable builder selectors/methods, and enum schemas.
///
/// Projected directly from [`universal_schema_bundle`] (`hiraku_schema::ScriptDomain::Story`)
/// so all Inspector and authoring clients share one unified source of truth.
pub fn fluent_api_schema() -> FluentApiSchema {
    let bundle = universal_schema_bundle(hiraku_schema::ScriptDomain::Story);
    authoring_schema::project_fluent_api_schema(&bundle)
}

/// Summary of animation clips, morph target (blend shape) names, and mesh-bearing node names
/// extracted from a `.glb` or `.gltf` asset without GPU or Bevy world initialization.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GltfAssetSummary {
    pub animation_clips: Vec<String>,
    pub morph_target_names: Vec<String>,
    pub mesh_nodes: Vec<String>,
}

/// Inspects raw `.glb` (glTF 2.0 binary container) or `.gltf` (UTF-8 JSON) bytes on the CPU and
/// extracts declared animation clip names, morph target names, and mesh-bearing node names.
pub fn inspect_gltf_asset(bytes: &[u8]) -> Result<GltfAssetSummary, String> {
    const GLB_MAGIC: &[u8; 4] = b"glTF";
    const GLB_CHUNK_JSON: u32 = 0x4E4F_534A;

    let json_bytes = if bytes.starts_with(GLB_MAGIC) {
        if bytes.len() < 20 {
            return Err("truncated GLB header (expected at least 20 bytes)".to_string());
        }
        let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if version != 2 {
            return Err(format!("unsupported GLB version {version} (expected 2)"));
        }
        let total_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        if total_len < 20 || total_len > bytes.len() {
            return Err(format!(
                "invalid GLB byte length {total_len} for buffer of {} bytes",
                bytes.len()
            ));
        }
        let chunk0_len = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
        let chunk0_type = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        if chunk0_type != GLB_CHUNK_JSON {
            return Err("GLB first chunk must be a JSON chunk (0x4E4F534A)".to_string());
        }
        let chunk0_end = 20usize
            .checked_add(chunk0_len)
            .filter(|&end| end <= total_len)
            .ok_or_else(|| "GLB JSON chunk exceeds container length".to_string())?;
        &bytes[20..chunk0_end]
    } else {
        bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)
    };

    let json_str = std::str::from_utf8(json_bytes)
        .map_err(|err| format!("glTF JSON is not valid UTF-8: {err}"))?;
    let root = gltf_json::parse(json_str)?;
    let Some(root_obj) = root.as_object() else {
        return Err("glTF JSON root must be an object".to_string());
    };

    if let Some(version) = root_obj
        .get("asset")
        .and_then(gltf_json::JsonVal::as_object)
        .and_then(|asset| asset.get("version"))
        .and_then(gltf_json::JsonVal::as_str)
        && !version.trim().starts_with("2.")
    {
        return Err(format!(
            "unsupported glTF asset version `{version}` (expected 2.x)"
        ));
    }

    let mut summary = GltfAssetSummary::default();
    let push_unique = |list: &mut Vec<String>, candidate: &str| {
        let trimmed = candidate.trim();
        if !trimmed.is_empty() && !list.iter().any(|existing| existing == trimmed) {
            list.push(trimmed.to_string());
        }
    };

    // 1) Animation clips (`animations[*].name`, falling back to `Animation{idx}` when unnamed).
    if let Some(animations) = root_obj
        .get("animations")
        .and_then(gltf_json::JsonVal::as_array)
    {
        for (idx, anim) in animations.iter().enumerate() {
            let Some(anim_obj) = anim.as_object() else {
                continue;
            };
            if let Some(name) = anim_obj
                .get("name")
                .and_then(gltf_json::JsonVal::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                push_unique(&mut summary.animation_clips, name);
            } else {
                push_unique(&mut summary.animation_clips, &format!("Animation{idx}"));
            }
        }
    }

    // 2) Morph target names (`meshes[*].extras.targetNames`, `primitives[*].extras.targetNames`,
    //    `primitives[*].targets[*].name`, and `nodes[*].extras.targetNames`).
    let meshes = root_obj
        .get("meshes")
        .and_then(gltf_json::JsonVal::as_array);
    if let Some(meshes) = meshes {
        for mesh in meshes {
            let Some(mesh_obj) = mesh.as_object() else {
                continue;
            };
            let before_count = summary.morph_target_names.len();
            if let Some(names) = mesh_obj
                .get("extras")
                .and_then(gltf_json::JsonVal::as_object)
                .and_then(|extras| extras.get("targetNames"))
                .and_then(gltf_json::JsonVal::as_array)
            {
                for item in names {
                    if let Some(name) = item.as_str() {
                        push_unique(&mut summary.morph_target_names, name);
                    }
                }
            }
            let mut max_unnamed_targets = 0usize;
            if let Some(primitives) = mesh_obj
                .get("primitives")
                .and_then(gltf_json::JsonVal::as_array)
            {
                for prim in primitives {
                    let Some(prim_obj) = prim.as_object() else {
                        continue;
                    };
                    if let Some(names) = prim_obj
                        .get("extras")
                        .and_then(gltf_json::JsonVal::as_object)
                        .and_then(|extras| extras.get("targetNames"))
                        .and_then(gltf_json::JsonVal::as_array)
                    {
                        for item in names {
                            if let Some(name) = item.as_str() {
                                push_unique(&mut summary.morph_target_names, name);
                            }
                        }
                    }
                    if let Some(targets) = prim_obj
                        .get("targets")
                        .and_then(gltf_json::JsonVal::as_array)
                    {
                        max_unnamed_targets = max_unnamed_targets.max(targets.len());
                        for target in targets {
                            if let Some(name) = target
                                .as_object()
                                .and_then(|t| t.get("name"))
                                .and_then(gltf_json::JsonVal::as_str)
                            {
                                push_unique(&mut summary.morph_target_names, name);
                            }
                        }
                    }
                }
            }
            if summary.morph_target_names.len() == before_count && max_unnamed_targets > 0 {
                for idx in 0..max_unnamed_targets {
                    push_unique(&mut summary.morph_target_names, &format!("morph_{idx}"));
                }
            }
        }
    }

    // 3) Mesh-bearing nodes (`nodes[*]` with integer `"mesh"` index) + node-level `extras.targetNames`.
    if let Some(nodes) = root_obj.get("nodes").and_then(gltf_json::JsonVal::as_array) {
        for (node_idx, node) in nodes.iter().enumerate() {
            let Some(node_obj) = node.as_object() else {
                continue;
            };
            if let Some(names) = node_obj
                .get("extras")
                .and_then(gltf_json::JsonVal::as_object)
                .and_then(|extras| extras.get("targetNames"))
                .and_then(gltf_json::JsonVal::as_array)
            {
                for item in names {
                    if let Some(name) = item.as_str() {
                        push_unique(&mut summary.morph_target_names, name);
                    }
                }
            }
            let Some(mesh_idx) = node_obj.get("mesh").and_then(gltf_json::JsonVal::as_usize) else {
                continue;
            };
            let node_name = node_obj
                .get("name")
                .and_then(gltf_json::JsonVal::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(name) = node_name {
                push_unique(&mut summary.mesh_nodes, name);
            } else if let Some(mesh_name) = meshes
                .and_then(|list| list.get(mesh_idx))
                .and_then(gltf_json::JsonVal::as_object)
                .and_then(|m| m.get("name"))
                .and_then(gltf_json::JsonVal::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                push_unique(&mut summary.mesh_nodes, mesh_name);
            } else {
                push_unique(&mut summary.mesh_nodes, &format!("Node{node_idx}"));
            }
        }
    }

    Ok(summary)
}

mod gltf_json {
    const MAX_DEPTH: usize = 128;

    pub(super) struct JsonObj(Vec<(String, JsonVal)>);

    impl JsonObj {
        pub(super) fn get(&self, key: &str) -> Option<&JsonVal> {
            self.0.iter().find_map(|(k, v)| (k == key).then_some(v))
        }
    }

    pub(super) enum JsonVal {
        Null,
        Bool,
        Number(f64),
        Str(String),
        Array(Vec<JsonVal>),
        Object(JsonObj),
    }

    impl JsonVal {
        pub(super) fn as_object(&self) -> Option<&JsonObj> {
            match self {
                Self::Object(obj) => Some(obj),
                _ => None,
            }
        }

        pub(super) fn as_array(&self) -> Option<&[JsonVal]> {
            match self {
                Self::Array(arr) => Some(arr),
                _ => None,
            }
        }

        pub(super) fn as_str(&self) -> Option<&str> {
            match self {
                Self::Str(s) => Some(s),
                _ => None,
            }
        }

        pub(super) fn as_usize(&self) -> Option<usize> {
            match self {
                Self::Number(n) if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 => {
                    let idx = *n as usize;
                    (idx as f64 == *n).then_some(idx)
                }
                _ => None,
            }
        }
    }

    pub(super) fn parse(input: &str) -> Result<JsonVal, String> {
        let mut parser = Parser {
            bytes: input.as_bytes(),
            src: input,
            pos: 0,
        };
        parser.skip_ws();
        let value = parser.parse_value(0)?;
        parser.skip_ws();
        // GLB JSON chunks pad with spaces (`0x20`) or occasional trailing NUL bytes (`0x00`).
        while parser.pos < parser.bytes.len() && parser.bytes[parser.pos] == 0 {
            parser.pos += 1;
            parser.skip_ws();
        }
        if parser.pos != parser.bytes.len() {
            return Err(format!(
                "unexpected trailing data in glTF JSON at byte {}",
                parser.pos
            ));
        }
        Ok(value)
    }

    struct Parser<'a> {
        bytes: &'a [u8],
        src: &'a str,
        pos: usize,
    }

    impl<'a> Parser<'a> {
        fn skip_ws(&mut self) {
            while let Some(&b) = self.bytes.get(self.pos) {
                if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }

        fn peek(&self) -> Option<u8> {
            self.bytes.get(self.pos).copied()
        }

        fn parse_value(&mut self, depth: usize) -> Result<JsonVal, String> {
            if depth > MAX_DEPTH {
                return Err("glTF JSON exceeds maximum nesting depth".to_string());
            }
            self.skip_ws();
            let Some(b) = self.peek() else {
                return Err(format!("unexpected end of glTF JSON at byte {}", self.pos));
            };
            match b {
                b'{' => self.parse_object(depth + 1),
                b'[' => self.parse_array(depth + 1),
                b'"' => self.parse_string().map(JsonVal::Str),
                b't' => {
                    if self.bytes.get(self.pos..self.pos + 4) == Some(b"true") {
                        self.pos += 4;
                        Ok(JsonVal::Bool)
                    } else {
                        Err(format!("invalid literal at byte {}", self.pos))
                    }
                }
                b'f' => {
                    if self.bytes.get(self.pos..self.pos + 5) == Some(b"false") {
                        self.pos += 5;
                        Ok(JsonVal::Bool)
                    } else {
                        Err(format!("invalid literal at byte {}", self.pos))
                    }
                }
                b'n' => {
                    if self.bytes.get(self.pos..self.pos + 4) == Some(b"null") {
                        self.pos += 4;
                        Ok(JsonVal::Null)
                    } else {
                        Err(format!("invalid literal at byte {}", self.pos))
                    }
                }
                b'-' | b'0'..=b'9' => self.parse_number().map(JsonVal::Number),
                _ => Err(format!(
                    "unexpected byte 0x{b:02X} in glTF JSON at offset {}",
                    self.pos
                )),
            }
        }

        fn parse_object(&mut self, depth: usize) -> Result<JsonVal, String> {
            self.pos += 1; // '{'
            self.skip_ws();
            let mut entries = Vec::new();
            if self.peek() == Some(b'}') {
                self.pos += 1;
                return Ok(JsonVal::Object(JsonObj(entries)));
            }
            loop {
                self.skip_ws();
                if self.peek() != Some(b'"') {
                    return Err(format!("expected JSON object key at byte {}", self.pos));
                }
                let key = self.parse_string()?;
                self.skip_ws();
                if self.peek() != Some(b':') {
                    return Err(format!("expected ':' after object key at byte {}", self.pos));
                }
                self.pos += 1;
                let val = self.parse_value(depth)?;
                entries.push((key, val));
                self.skip_ws();
                match self.peek() {
                    Some(b',') => {
                        self.pos += 1;
                    }
                    Some(b'}') => {
                        self.pos += 1;
                        return Ok(JsonVal::Object(JsonObj(entries)));
                    }
                    _ => {
                        return Err(format!(
                            "expected ',' or '}}' in JSON object at byte {}",
                            self.pos
                        ));
                    }
                }
            }
        }

        fn parse_array(&mut self, depth: usize) -> Result<JsonVal, String> {
            self.pos += 1; // '['
            self.skip_ws();
            let mut items = Vec::new();
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(JsonVal::Array(items));
            }
            loop {
                items.push(self.parse_value(depth)?);
                self.skip_ws();
                match self.peek() {
                    Some(b',') => {
                        self.pos += 1;
                    }
                    Some(b']') => {
                        self.pos += 1;
                        return Ok(JsonVal::Array(items));
                    }
                    _ => {
                        return Err(format!(
                            "expected ',' or ']' in JSON array at byte {}",
                            self.pos
                        ));
                    }
                }
            }
        }

        fn parse_hex4(&mut self) -> Result<u16, String> {
            let slice = self
                .bytes
                .get(self.pos..self.pos + 4)
                .ok_or_else(|| "truncated \\uXXXX escape in glTF JSON".to_string())?;
            let mut val = 0u16;
            for &b in slice {
                let digit = match b {
                    b'0'..=b'9' => (b - b'0') as u16,
                    b'a'..=b'f' => (b - b'a' + 10) as u16,
                    b'A'..=b'F' => (b - b'A' + 10) as u16,
                    _ => return Err("invalid hex digit in \\uXXXX escape".to_string()),
                };
                val = (val << 4) | digit;
            }
            self.pos += 4;
            Ok(val)
        }

        fn parse_string(&mut self) -> Result<String, String> {
            self.pos += 1; // opening '"'
            let mut out = String::new();
            let mut chunk_start = self.pos;
            while let Some(&b) = self.bytes.get(self.pos) {
                match b {
                    b'"' => {
                        if let Some(seg) = self.src.get(chunk_start..self.pos) {
                            out.push_str(seg);
                        }
                        self.pos += 1;
                        return Ok(out);
                    }
                    b'\\' => {
                        if let Some(seg) = self.src.get(chunk_start..self.pos) {
                            out.push_str(seg);
                        }
                        self.pos += 1;
                        let Some(&esc) = self.bytes.get(self.pos) else {
                            return Err("unterminated escape sequence in glTF JSON".to_string());
                        };
                        self.pos += 1;
                        match esc {
                            b'"' => out.push('"'),
                            b'\\' => out.push('\\'),
                            b'/' => out.push('/'),
                            b'b' => out.push('\u{0008}'),
                            b'f' => out.push('\u{000C}'),
                            b'n' => out.push('\n'),
                            b'r' => out.push('\r'),
                            b't' => out.push('\t'),
                            b'u' => {
                                let code = self.parse_hex4()?;
                                if (0xD800..=0xDBFF).contains(&code) {
                                    if self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u") {
                                        self.pos += 2;
                                        let low = self.parse_hex4()?;
                                        if (0xDC00..=0xDFFF).contains(&low) {
                                            let combined = 0x10000
                                                + (((code as u32 - 0xD800) << 10)
                                                    | (low as u32 - 0xDC00));
                                            if let Some(ch) = char::from_u32(combined) {
                                                out.push(ch);
                                            } else {
                                                out.push('\u{FFFD}');
                                            }
                                        } else {
                                            out.push('\u{FFFD}');
                                        }
                                    } else {
                                        out.push('\u{FFFD}');
                                    }
                                } else if let Some(ch) = char::from_u32(code as u32) {
                                    out.push(ch);
                                } else {
                                    out.push('\u{FFFD}');
                                }
                            }
                            _ => {
                                return Err(format!(
                                    "invalid JSON string escape '\\{}'",
                                    esc as char
                                ));
                            }
                        }
                        chunk_start = self.pos;
                    }
                    0x00..=0x1F => {
                        return Err("unescaped control character in JSON string".to_string());
                    }
                    _ => {
                        self.pos += 1;
                    }
                }
            }
            Err("unterminated string in glTF JSON".to_string())
        }

        fn parse_number(&mut self) -> Result<f64, String> {
            let start = self.pos;
            if self.peek() == Some(b'-') {
                self.pos += 1;
            }
            match self.peek() {
                Some(b'0') => {
                    self.pos += 1;
                }
                Some(b'1'..=b'9') => {
                    self.pos += 1;
                    while matches!(self.peek(), Some(b'0'..=b'9')) {
                        self.pos += 1;
                    }
                }
                _ => return Err(format!("invalid JSON number at byte {start}")),
            }
            if self.peek() == Some(b'.') {
                self.pos += 1;
                if !matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(format!("invalid JSON fraction at byte {}", self.pos));
                }
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            if matches!(self.peek(), Some(b'e' | b'E')) {
                self.pos += 1;
                if matches!(self.peek(), Some(b'+' | b'-')) {
                    self.pos += 1;
                }
                if !matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(format!("invalid JSON exponent at byte {}", self.pos));
                }
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            let raw = self
                .src
                .get(start..self.pos)
                .ok_or_else(|| format!("invalid JSON number slice at byte {start}"))?;
            raw.parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| format!("invalid or non-finite JSON number `{raw}`"))
        }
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
            script_domain_for_source("ui/alice.hks", "global fn alice() -> UiNode { box {} }"),
            Some(ScriptDomain::Ui)
        );
        assert_eq!(
            script_domain_for_source("screens/alice.hks", "global fn alice() -> UiNode { box {} }"),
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
        assert!(api.manifest.resolve("text").is_some());
        let module = &api.sources[0];
        assert!(module.source.contains("global fn button("));
        assert!(module.source.contains("global fn box("));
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
                    global fn renderClose(closer: Closer<Unit>) -> UiNode {
                        box {
                            button { text("Close") }.onClick { closer.close(()) }
                        }.onBack { closer.close(()) }
                    }
                "#
                .into(),
            },
            ScriptSource {
                path: "ui/unit_screen.hks".into(),
                namespace: None,
                source: r#"
                    let .{ renderClose } = @shared_unit
                    @:context(modal: Modal<Unit, Unit>)
                    global fn main() -> UiNode {
                        renderClose(modal.closer)
                    }
                "#
                .into(),
            },
            ScriptSource {
                path: "ui/string_screen.hks".into(),
                namespace: None,
                source: r#"
                    @:context(modal: Modal<Unit, String>)
                    global fn pick() -> UiNode {
                        box {
                            button { text("Pick") }.onClick { modal.closer.close("picked") }
                        }.onBack { modal.closer.close("") }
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
        //    printer, UI overlay, stage, and timing builder constructors (no Unit/Never).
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
            ("delay", "DelayBuilder"),
            ("printer.hide", "PrinterHideBuilder"),
            ("printer.waitForReveal", "PrinterRevealOperation"),
            ("ui.mount", "UiMountBuilder"),
            ("stage.open", "StageLoadBuilder"),
            ("clock.countdown", "CountdownBuilder"),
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

        // Non-builder Unit/Never namespace actions must be kept in `actions`, NOT `constructors`.
        let expected_actions: &[(&str, &str)] = &[
            ("scene.startShake", "Unit"),
            ("scene.stopShake", "Unit"),
            ("audio.stopVoice", "Unit"),
            ("audio.pauseVoice", "Unit"),
            ("audio.resumeVoice", "Unit"),
            ("playback.playGuide", "Unit"),
            ("printer.show", "Unit"),
            ("printer.clear", "Unit"),
            ("printer.keep", "Unit"),
            ("printer.speed", "Unit"),
            ("ui.set", "Unit"),
            ("story.goto", "Never"),
            ("story.call", "Unit"),
            ("story.sceneTitles", "Unit"),
            ("story.input", "Unit"),
            ("story.markScene", "Unit"),
            ("story.markOrigin", "Unit"),
            ("storage.save", "Unit"),
            ("storage.load", "Unit"),
            ("storage.delete", "Unit"),
            ("storage.setSuspendSlot", "Unit"),
        ];
        for (callee, expected_ret) in expected_actions {
            assert!(
                schema.constructor(callee).is_none(),
                "non-builder action `{callee}` must not appear in `constructors`"
            );
            let action = schema
                .action(callee)
                .unwrap_or_else(|| panic!("expected action `{callee}` in schema.actions"));
            assert_eq!(
                action.builder_type, *expected_ret,
                "action `{callee}` return type mismatch"
            );
        }

        // Verify constructor & action AssetHints and optional overload arities.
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
        let assert_action_hint = |callee: &str, idx: usize, expected_hint: AssetHint| {
            let action = schema.action(callee).expect(callee);
            assert_eq!(
                action.params[idx].kind,
                FluentParamKind::String {
                    asset_hint: expected_hint
                },
                "action `{callee}` param {idx} expected AssetHint::{expected_hint:?}"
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
        assert_ctor_hint("stage.open", 0, AssetHint::Stage);
        assert_action_hint("playback.playGuide", 0, AssetHint::Voice);
        assert_action_hint("story.goto", 0, AssetHint::Script);
        assert_action_hint("story.call", 0, AssetHint::Script);

        let movie_stop = schema.constructor("movie.stop").expect("movie.stop");
        assert_eq!(movie_stop.params.len(), 1);
        assert!(movie_stop.params[0].optional);

        let ui_mount = schema.constructor("ui.mount").expect("ui.mount");
        assert_eq!(ui_mount.params.len(), 2);
        assert!(!ui_mount.params[0].optional);
        assert!(!ui_mount.params[1].optional);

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
                "motion",
                "play",
                "clearMotion",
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
                "motion",
                "play",
                "clearMotion",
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
        assert_builder_methods("OptionBuilder", &["enable", "params"]);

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
        assert_method_hint("Actor", "motion", 0, AssetHint::CharacterMotion);
        assert_method_hint("ActorBuilder", "motion", 0, AssetHint::CharacterMotion);
        assert_method_hint("Actor", "play", 0, AssetHint::CharacterMotion);
        assert_method_hint("ActorBuilder", "play", 0, AssetHint::CharacterMotion);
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
    }

    #[test]
    fn fluent_api_schema_populates_named_params_nullable_flags_and_filters_unit_non_builders() {
        let schema = fluent_api_schema();

        // 1) B2: Every constructor must return a real builder/handle type with registered methods.
        for ctor in &schema.constructors {
            assert_ne!(
                ctor.builder_type, "Unit",
                "Unit-returning `{}` must not be a fluent constructor",
                ctor.callee
            );
            assert_ne!(
                ctor.builder_type, "Never",
                "Never-returning `{}` must not be a fluent constructor",
                ctor.callee
            );
            assert!(
                schema.builder(&ctor.builder_type).is_some(),
                "constructor `{}` targets unknown builder `{}`",
                ctor.callee,
                ctor.builder_type
            );
        }

        // 2) B7: Every parameter across constructors, actions, and builders must have a
        //    non-empty human-readable name (never a generic `Arg N` fallback).
        let mut generic_params = Vec::new();
        for ctor in schema.constructors.iter().chain(schema.actions.iter()) {
            for (idx, param) in ctor.params.iter().enumerate() {
                if param.name.is_empty() || param.name.starts_with("Arg ") {
                    generic_params.push(format!("{}[{idx}] = `{}`", ctor.callee, param.name));
                }
            }
        }
        for builder in &schema.builders {
            for method in &builder.methods {
                for (idx, param) in method.params.iter().enumerate() {
                    if param.name.is_empty() || param.name.starts_with("Arg ") {
                        generic_params.push(format!(
                            "{}.{}[{idx}] = `{}`",
                            builder.type_name, method.name, param.name
                        ));
                    }
                }
            }
        }
        assert!(
            generic_params.is_empty(),
            "parameters must not have empty or generic `Arg N` names: {generic_params:?}"
        );

        let param_names = |builder_name: &str, method_name: &str| -> Vec<String> {
            schema
                .builder(builder_name)
                .unwrap_or_else(|| panic!("missing builder `{builder_name}`"))
                .methods
                .iter()
                .find(|m| m.name == method_name)
                .unwrap_or_else(|| panic!("missing `{builder_name}.{method_name}`"))
                .params
                .iter()
                .map(|p| p.name.clone())
                .collect()
        };
        let ctor_param_names = |callee: &str| -> Vec<String> {
            schema
                .constructor(callee)
                .unwrap_or_else(|| panic!("missing constructor `{callee}`"))
                .params
                .iter()
                .map(|p| p.name.clone())
                .collect()
        };

        assert_eq!(param_names("Actor", "tint"), vec!["Red", "Green", "Blue", "Alpha"]);
        assert_eq!(
            param_names("Actor", "colorGrade"),
            vec!["Red", "Green", "Blue", "Alpha", "Brightness", "Contrast"]
        );
        assert_eq!(param_names("Actor", "dissolve"), vec!["Mask", "Softness"]);
        assert_eq!(
            param_names("Actor", "oscillate"),
            vec!["Amplitude", "Period X", "Period Y"]
        );
        assert_eq!(param_names("Actor", "jitter"), vec!["Amplitude", "Interval"]);
        assert_eq!(
            param_names("PictureShowBuilder", "frame"),
            vec!["X", "Y", "Scale", "Rotation", "Layer"]
        );
        assert_eq!(
            param_names("PictureShowBuilder", "slice"),
            vec!["Left", "Top", "Right", "Bottom"]
        );
        assert_eq!(param_names("PictureShowBuilder", "size"), vec!["Width", "Height"]);
        assert_eq!(param_names("CameraBuilder", "offset"), vec!["X", "Y", "Z"]);
        assert_eq!(param_names("CameraBuilder", "rotation"), vec!["X", "Y", "Z"]);
        assert_eq!(ctor_param_names("scene.picture"), vec!["ID", "Texture"]);
        assert_eq!(
            ctor_param_names("scene.noisePicture"),
            vec!["ID", "Width", "Height", "Interval"]
        );
        assert_eq!(ctor_param_names("scene.shake"), vec!["X", "Y", "Interval"]);
        assert_eq!(ctor_param_names("scene.clipRect"), vec!["Name", "Width", "Height"]);
        assert_eq!(param_names("Stage", "place"), vec!["Actor", "Anchor"]);
        assert_eq!(param_names("Stage", "camera"), vec!["Camera"]);
        assert_eq!(param_names("Stage", "shakeCamera"), vec!["X", "Y", "Z"]);
        assert_eq!(
            param_names("Stage", "setLightColor"),
            vec!["Light", "Red", "Green", "Blue"]
        );
        assert_eq!(param_names("Stage", "setEffect"), vec!["Effect", "Enabled"]);
        assert_eq!(param_names("Stage", "clipView"), vec!["View", "Clip"]);

        // 3) B6: Nullable (`T?`) vs omissible (`optional`) distinction.
        let actor_clip = &schema
            .builder("Actor")
            .unwrap()
            .methods
            .iter()
            .find(|m| m.name == "clip")
            .unwrap()
            .params[0];
        assert!(!actor_clip.optional, "Actor.clip(String?) cannot omit its argument");
        assert!(actor_clip.nullable, "Actor.clip(String?) accepts null");

        let actor_focus = &schema
            .builder("Actor")
            .unwrap()
            .methods
            .iter()
            .find(|m| m.name == "focus")
            .unwrap()
            .params[0];
        assert!(!actor_focus.optional, "Actor.focus(Bool?) cannot omit its argument");
        assert!(actor_focus.nullable, "Actor.focus(Bool?) accepts null");

        let actor_builder_clip = &schema
            .builder("ActorBuilder")
            .unwrap()
            .methods
            .iter()
            .find(|m| m.name == "clip")
            .unwrap()
            .params[0];
        assert!(actor_builder_clip.optional);
        assert!(actor_builder_clip.nullable);

        let pic_dissolve = &schema
            .builder("PictureShowBuilder")
            .unwrap()
            .methods
            .iter()
            .find(|m| m.name == "dissolve")
            .unwrap()
            .params;
        assert!(!pic_dissolve[0].optional && !pic_dissolve[0].nullable);
        assert!(pic_dissolve[1].optional && pic_dissolve[1].nullable);

        let ui_mount = schema.constructor("ui.mount").unwrap();
        assert!(!ui_mount.params[0].optional && !ui_mount.params[0].nullable);
        assert!(
            !ui_mount.params[1].optional && !ui_mount.params[1].nullable,
            "ui.mount has a single signature taking required (component, props)"
        );

        let movie_stop = schema.constructor("movie.stop").unwrap();
        assert!(movie_stop.params[0].optional && movie_stop.params[0].nullable);

        let suspend_slot = schema.action("storage.setSuspendSlot").unwrap();
        assert!(suspend_slot.params[0].optional && suspend_slot.params[0].nullable);
    }

    #[test]
    fn fluent_api_schema_exposes_wave2_stage_countdown_mounted_ui_movie_and_printer_metadata() {
        let schema = fluent_api_schema();

        let assert_methods = |builder_name: &str, expected: &[&str]| {
            let b = schema
                .builder(builder_name)
                .unwrap_or_else(|| panic!("expected builder `{builder_name}`"));
            for name in expected {
                let m = b
                    .methods
                    .iter()
                    .find(|m| m.name == *name)
                    .unwrap_or_else(|| panic!("builder `{builder_name}` missing `{name}`"));
                assert!(
                    !m.property.label.is_empty(),
                    "{builder_name}.{name} must have explicit property label metadata"
                );
            }
        };

        // 3D Stage & Stage*Builders
        assert_methods(
            "Stage",
            &[
                "place",
                "camera",
                "shakeCamera",
                "play",
                "showView",
                "hideView",
                "clipView",
                "setLightColor",
                "resetLightColor",
                "setEffect",
                "close",
            ],
        );
        assert_methods("StageLoadBuilder", &["commit", "await"]);
        assert_methods("StageLoadOperation", &["await", "cancel"]);
        assert_methods("StageCameraBuilder", &["track", "time", "easing", "commit", "await"]);
        assert_methods(
            "StageShakeBuilder",
            &["track", "randomized", "frequency", "damping", "time", "easing", "commit", "await"],
        );
        assert_methods("StageAnimationBuilder", &["looped", "commit", "await"]);
        assert_methods("StageViewBuilder", &["time", "easing", "commit", "await"]);

        // Countdown
        assert_methods(
            "CountdownBuilder",
            &["time", "named", "onExpire", "pause", "resume", "commit"],
        );
        assert_methods(
            "Countdown",
            &["named", "onExpire", "pause", "resume", "reset", "dispose", "remaining", "elapsed"],
        );
        assert_methods("CountdownResetBuilder", &["time", "commit"]);

        // MountedUi / UiMountBuilder / UiUnmountBuilder
        assert_methods("UiMountBuilder", &["time", "commit", "await"]);
        assert_methods("MountedUi", &["unmount", "exists", "await"]);
        assert_methods("UiUnmountBuilder", &["time", "commit", "await"]);
        assert_methods("UiUnmountOperation", &["await", "cancel"]);

        // MovieOperation / MovieStopBuilder
        assert_methods("MovieBuilder", &["commit", "await"]);
        assert_methods("MovieStopBuilder", &["time", "commit", "await"]);
        assert_methods("MovieOperation", &["await", "cancel"]);
        assert_methods("MovieStopOperation", &["await", "cancel"]);

        // PrinterHideBuilder / PrinterRevealOperation
        assert_methods("PrinterHideBuilder", &["keep", "time", "commit", "await"]);
        assert_methods("PrinterHideOperation", &["await", "cancel"]);
        assert_methods("PrinterRevealOperation", &["await", "cancel"]);

        let printer_keep = schema
            .builder("PrinterHideBuilder")
            .unwrap()
            .methods
            .iter()
            .find(|m| m.name == "keep")
            .unwrap();
        assert!(printer_keep.property.pinned);
        assert_eq!(printer_keep.property.label, "Keep Text");

        let pic_view = schema
            .builder("PictureShowBuilder")
            .unwrap()
            .methods
            .iter()
            .find(|m| m.name == "view")
            .unwrap();
        assert_eq!(pic_view.property.label, "Camera View");

        // Verify Stage.setEffect uses AssetHint::Effect and stage.open uses AssetHint::Stage
        assert_eq!(
            schema.constructor("stage.open").unwrap().params[0].kind,
            FluentParamKind::String {
                asset_hint: AssetHint::Stage
            }
        );
        let stage_effect = schema
            .builder("Stage")
            .unwrap()
            .methods
            .iter()
            .find(|m| m.name == "setEffect")
            .unwrap();
        assert_eq!(
            stage_effect.params[0].kind,
            FluentParamKind::String {
                asset_hint: AssetHint::Effect
            }
        );
        assert_eq!(stage_effect.params[1].kind, FluentParamKind::Bool);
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

    #[test]
    fn t5_t10_authoritative_catalog_preserves_composite_alias_regions_and_color_metadata() {
        let root = std::env::temp_dir().join(format!(
            "hiraku_authoring_t5_t10_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("textures/stand")).unwrap();
        std::fs::write(root.join("settings.hson"), ".{ texturesDir: \"textures\" }\n").unwrap();
        std::fs::write(
            root.join("textures/stand/sheet_01.texture.hson"),
            r#".{
                name: "aliases/custom_composite",
                textureType: "color",
                colorSpace: "linear",
                layers: [
                    .{ image: "base.png" },
                    .{ image: "diff.png", offset: (4, 4), blend: "replace" },
                ],
                regions: .{
                    "aliases/crop_a": [0, 0, 16, 16],
                },
            }"#,
        )
        .unwrap();
        std::fs::write(
            root.join("textures/stand/mask_01.texture.hson"),
            r#".{
                name: "masks/alpha",
                textureType: "mask",
                image: "mask.png",
            }"#,
        )
        .unwrap();

        let catalog = AuthoringPreviewCatalog::load(&root).expect("load catalog");
        let comp = catalog
            .resolve_texture("aliases/custom_composite")
            .expect("custom composite alias resolves");
        assert_eq!(comp.virtual_path, "textures/stand/sheet_01.texture.hson");
        assert_eq!(comp.rect, None);
        assert_eq!(comp.texture_type, PreviewTextureType::Color);
        assert_eq!(comp.color_space, PreviewColorSpace::Linear);

        let region = catalog
            .resolve_texture("aliases/crop_a")
            .expect("composite atlas region resolves without first-layer collapse");
        assert_eq!(region.virtual_path, "textures/stand/sheet_01.texture.hson");
        assert_eq!(region.rect, Some([0.0, 0.0, 16.0, 16.0]));
        assert_eq!(region.color_space, PreviewColorSpace::Linear);

        let mask = catalog
            .resolve_texture("masks/alpha")
            .expect("mask metadata preserved");
        assert_eq!(mask.texture_type, PreviewTextureType::Mask);
        assert_eq!(mask.color_space, PreviewColorSpace::Linear);

        // Shared virtual resolver parity check.
        assert_eq!(
            resolve_composite_layer_virtual_path("textures/stand/sheet_01.texture.hson", "base.png")
                .unwrap(),
            "textures/stand/base.png"
        );
        assert!(
            resolve_composite_layer_virtual_path(
                "textures/stand/sheet_01.texture.hson",
                "../../../etc/passwd"
            )
            .is_err()
        );
        assert!(
            resolve_composite_layer_virtual_path(
                "textures/stand/sheet_01.texture.hson",
                "/textures/base.png"
            )
            .is_err()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn inspect_gltf_asset_extracts_animations_morphs_and_mesh_nodes_from_gltf_and_glb() {
        let gltf_json = r#"{
            "asset": { "version": "2.0" },
            "meshes": [
                {
                    "name": "FaceMesh",
                    "extras": { "targetNames": ["Blink", "Smile", "Angry"] },
                    "primitives": [{ "attributes": { "POSITION": 0 } }]
                },
                {
                    "name": "BodyMesh",
                    "primitives": [{
                        "attributes": { "POSITION": 1 },
                        "extras": { "targetNames": ["Smile", "Breathe"] }
                    }]
                }
            ],
            "nodes": [
                { "name": "Armature" },
                { "name": "Head_Face", "mesh": 0 },
                { "name": "Jacket_Outer", "mesh": 1 }
            ],
            "animations": [
                { "name": "Idle_Loop", "channels": [], "samplers": [] },
                { "name": "Wave_Right", "channels": [], "samplers": [] },
                { "channels": [], "samplers": [] }
            ]
        }"#;

        // 1) Plain `.gltf` JSON inspection
        let json_summary = inspect_gltf_asset(gltf_json.as_bytes()).expect("inspect .gltf JSON");
        assert_eq!(
            json_summary.animation_clips,
            vec!["Idle_Loop", "Wave_Right", "Animation2"]
        );
        assert_eq!(
            json_summary.morph_target_names,
            vec!["Blink", "Smile", "Angry", "Breathe"]
        );
        assert_eq!(json_summary.mesh_nodes, vec!["Head_Face", "Jacket_Outer"]);

        // 2) Binary `.glb` container with 4-byte space-padded JSON chunk + synthetic BIN chunk
        let mut json_chunk = gltf_json.as_bytes().to_vec();
        while json_chunk.len() % 4 != 0 {
            json_chunk.push(b' ');
        }
        let bin_chunk: [u8; 8] = [0, 1, 2, 3, 4, 5, 6, 7];
        let total_len = (12 + 8 + json_chunk.len() + 8 + bin_chunk.len()) as u32;
        let mut glb = Vec::with_capacity(total_len as usize);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&total_len.to_le_bytes());
        glb.extend_from_slice(&(json_chunk.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F_534Au32.to_le_bytes()); // "JSON"
        glb.extend_from_slice(&json_chunk);
        glb.extend_from_slice(&(bin_chunk.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E_4942u32.to_le_bytes()); // "BIN\0"
        glb.extend_from_slice(&bin_chunk);

        let glb_summary = inspect_gltf_asset(&glb).expect("inspect .glb binary");
        assert_eq!(glb_summary, json_summary);

        // 3) Reject truncated / malformed inputs gracefully without panicking
        assert!(inspect_gltf_asset(b"glTF\x02\x00").is_err());
        assert!(inspect_gltf_asset(b"not valid json").is_err());
    }

    #[test]
    fn project_asset_catalog_exposes_multi_mode_character_kind_motions_and_model_path() {
        let mut overlay = crate::vfs::VfsOverlay::default();
        overlay.insert_text(
            "settings.hson",
            r#".{ charactersDir: "characters", texturesDir: "textures" }"#,
        );
        overlay.insert_text(
            "characters/ layered.char.hson".replace(' ', ""),
            r#".{
                name: "sprite_actor",
                parts: .{ base: .{ path: "base.png" } },
                expressions: .{ calm: ["base"] },
                motions: .{ breathe: "breathe" },
            }"#,
        );
        overlay.insert_text(
            "characters/video.char.hson",
            r#".{
                name: "video_actor",
                kind: "video",
                motions: .{ idle: "movies/idle.webm", salute: .{ clip: "movies/salute.webm", looped: false } },
                poses: .{ alt: .{ motion: "idle" } },
            }"#,
        );
        overlay.insert_text(
            "characters/avatar.char.hson",
            r#".{
                name: "gltf_actor",
                kind: "gltf",
                model: "models/avatar.glb",
                poses: .{ smile: .{ morphs: .{ "Smile": 1.0 } } },
                motions: .{ idle: .{ clip: "Idle" }, wave: .{ clip: "Wave", looped: false } },
            }"#,
        );

        let missing_root = std::env::temp_dir().join(format!(
            "hiraku-authoring-multimode-{}",
            std::process::id()
        ));
        let catalog = project_asset_catalog_with_overlay(&missing_root, &overlay);
        assert!(catalog.warnings.is_empty(), "warnings: {:?}", catalog.warnings);
        assert_eq!(catalog.characters.len(), 3);

        let gltf_entry = catalog
            .characters
            .iter()
            .find(|c| c.id == "gltf_actor")
            .expect("gltf_actor");
        assert_eq!(gltf_entry.kind, "gltf");
        assert_eq!(gltf_entry.poses, vec!["smile"]);
        assert_eq!(gltf_entry.motions, vec!["idle", "wave"]);
        assert_eq!(gltf_entry.model_path.as_deref(), Some("models/avatar.glb"));

        let video_entry = catalog
            .characters
            .iter()
            .find(|c| c.id == "video_actor")
            .expect("video_actor");
        assert_eq!(video_entry.kind, "video");
        assert_eq!(video_entry.poses, vec!["alt"]);
        assert_eq!(video_entry.motions, vec!["idle", "salute"]);
        assert_eq!(video_entry.model_path, None);

        let sprite_entry = catalog
            .characters
            .iter()
            .find(|c| c.id == "sprite_actor")
            .expect("sprite_actor");
        assert_eq!(sprite_entry.kind, "layered2d");
        assert_eq!(sprite_entry.poses, vec!["calm"]);
        assert_eq!(sprite_entry.motions, vec!["breathe"]);
        assert_eq!(sprite_entry.model_path, None);
    }

    #[test]
    fn universal_schema_bundles_validate_self_contained_complete_coverage_and_wire_roundtrip() {
        for domain in [
            SchemaDomain::Story,
            SchemaDomain::Ui,
            SchemaDomain::Data,
        ] {
            let bundle = universal_schema_bundle(domain);
            bundle
                .validate()
                .unwrap_or_else(|err| panic!("{domain:?} bundle failed validate(): {err}"));
            bundle
                .validate_self_contained()
                .unwrap_or_else(|err| panic!("{domain:?} bundle failed validate_self_contained(): {err}"));

            for inv in &bundle.invocations {
                for ov in &inv.overloads {
                    ov.validate_complete_coverage().unwrap_or_else(|err| {
                        panic!(
                            "{domain:?} invocation `{}` overload `{}` failed complete coverage: {err}",
                            inv.callable, ov.signature
                        )
                    });
                }
                for modifier in &inv.fluent_modifiers {
                    for ov in &modifier.overloads {
                        ov.validate_complete_coverage().unwrap_or_else(|err| {
                            panic!(
                                "{domain:?} modifier `{}::{}` overload `{}` failed complete coverage: {err}",
                                modifier.receiver_type, modifier.method_name, ov.signature
                            )
                        });
                    }
                }
            }

            let hson_str = bundle.to_hson_string().expect("encode bundle to HSON");
            let from_hson =
                PluginSchemaBundle::from_hson_str(&hson_str).expect("decode bundle from HSON");
            assert_eq!(from_hson, bundle);

            let bhson = bundle.to_bhson_vec().expect("encode bundle to BHSON");
            let from_bhson =
                PluginSchemaBundle::from_bhson_slice(&bhson).expect("decode bundle from BHSON");
            assert_eq!(from_bhson, bundle);
        }

        // Legacy `authoring::ScriptDomain` also converts seamlessly into `universal_schema_bundle`.
        assert_eq!(
            universal_schema_bundle(ScriptDomain::Story),
            universal_schema_bundle(SchemaDomain::Story)
        );
        assert_eq!(
            universal_schema_bundle(ScriptDomain::Ui),
            universal_schema_bundle(SchemaDomain::Ui)
        );
    }

    #[test]
    fn universal_story_bundle_enforces_real_runtime_contracts_record_semantics_and_callable_roles() {
        use hiraku_schema::{
            ArgProjection, CallableKey, CallableRole, ColorEncoding, EmptyContainerPolicy,
            NumericContract, ParameterOmission, PropertySubType, RecordSemantics, StructSchemaRef,
            ValueDomain,
        };

        let story = universal_schema_bundle(SchemaDomain::Story);

        // 1) Audio gain runtime contract `0.0..=1.0` (`sound.rs`)
        for rx in ["MusicBuilder", "SfxBuilder", "NamedSfxBuilder", "VoiceBuilder"] {
            let vol = story
                .invocation(&CallableKey::method(SchemaDomain::Story, rx, "volume"))
                .unwrap_or_else(|| panic!("missing {rx}::volume"));
            let policy = vol.overloads[0].projections[0]
                .property
                .numeric
                .expect("volume numeric policy");
            assert_eq!(policy.authoring.hard_min, Some(0.0));
            assert_eq!(policy.authoring.hard_max, Some(1.0));
            assert_eq!(
                policy.runtime_contract,
                Some(NumericContract::bounded(0.0, 1.0))
            );
        }

        // 2) `Actor` / `ActorBuilder` `tint` (RGBA Byte255 `0..=255`) and `colorGrade` (`-1..=1` brightness/contrast)
        for rx in ["Actor", "ActorBuilder"] {
            let tint = story
                .invocation(&CallableKey::method(SchemaDomain::Story, rx, "tint"))
                .unwrap_or_else(|| panic!("missing {rx}::tint"));
            let tint_proj = &tint.overloads[0].projections[0];
            assert_eq!(tint_proj.property.domain, ValueDomain::Color);
            assert_eq!(
                tint_proj.property.subtype,
                PropertySubType::ColorSrgb {
                    alpha: true,
                    encoding: ColorEncoding::Byte255
                }
            );
            assert_eq!(
                tint_proj.property.numeric.unwrap().runtime_contract,
                Some(NumericContract::bounded(0.0, 255.0))
            );

            let cg = story
                .invocation(&CallableKey::method(SchemaDomain::Story, rx, "colorGrade"))
                .unwrap_or_else(|| panic!("missing {rx}::colorGrade"));
            assert_eq!(cg.overloads[0].projections.len(), 3);
            for idx in [1, 2] {
                let policy = cg.overloads[0].projections[idx]
                    .property
                    .numeric
                    .expect("brightness/contrast policy");
                assert_eq!(policy.authoring.hard_min, Some(-1.0));
                assert_eq!(policy.authoring.hard_max, Some(1.0));
                assert_eq!(
                    policy.runtime_contract,
                    Some(NumericContract::bounded(-1.0, 1.0))
                );
            }
        }

        // 3) `Stage::setLightColor` RGB `0.0..=1.0` linear color projection
        let stage_light = story
            .invocation(&CallableKey::method(SchemaDomain::Story, "Stage", "setLightColor"))
            .expect("Stage::setLightColor");
        assert_eq!(stage_light.overloads[0].projections.len(), 2);
        let light_color_prop = &stage_light.overloads[0].projections[1].property;
        assert_eq!(light_color_prop.domain, ValueDomain::Color);
        assert_eq!(
            light_color_prop.subtype,
            PropertySubType::ColorLinear {
                alpha: false,
                hdr: false,
                encoding: ColorEncoding::Float01
            }
        );
        assert_eq!(
            light_color_prop.numeric.unwrap().runtime_contract,
            Some(NumericContract::bounded(0.0, 1.0))
        );

        // 4) Astra §5.5 P0: `InputPatch` (`SparseMerge`) vs `InputPermissions` (`ReplaceWithDefaults` + `Preserve`)
        let perms = story
            .struct_schema(&StructSchemaRef::from("InputPermissions"))
            .expect("InputPermissions struct");
        assert_eq!(perms.semantics, RecordSemantics::ReplaceWithDefaults);
        assert_eq!(perms.empty_container_policy, EmptyContainerPolicy::Preserve);
        assert_eq!(
            perms.field("advance").unwrap().default_const,
            Some(hiraku_schema::PropertyLiteral::bool(true))
        );

        let patch = story
            .struct_schema(&StructSchemaRef::from("InputPatch"))
            .expect("InputPatch struct");
        assert_eq!(patch.semantics, RecordSemantics::SparseMerge);
        assert_eq!(
            patch.field("enabled").unwrap().property.empty_container_policy,
            EmptyContainerPolicy::PruneIfEquivalentToAbsent
        );
        assert_eq!(
            patch.field("permissions").unwrap().property.empty_container_policy,
            EmptyContainerPolicy::Preserve
        );

        let with_input = story
            .invocation(&CallableKey::namespaced(SchemaDomain::Story, "story", "withInput"))
            .expect("story.withInput");
        assert_eq!(with_input.role, CallableRole::TrailingBody);
        assert_eq!(
            with_input.overloads[0].params[0].omission,
            ParameterOmission::Required
        );
        assert!(with_input.overloads[0].params[1].is_trailing_callable);
        assert!(matches!(
            with_input.overloads[0].projections[0].projection,
            ArgProjection::RecordExpand { .. }
        ));

        for (ns, name) in [("story", "withClickSkip"), ("ui", "withRole")] {
            let inv = story
                .invocation(&CallableKey::namespaced(SchemaDomain::Story, ns, name))
                .unwrap_or_else(|| panic!("missing {ns}.{name}"));
            assert_eq!(inv.role, CallableRole::TrailingBody);
            assert!(inv.overloads[0].params.last().unwrap().is_trailing_callable);
        }
    }

    #[test]
    fn universal_ui_and_data_bundles_cover_ui_widgets_modifiers_and_hson_settings_and_characters() {
        use hiraku_schema::{
            AssetKind, CallableKey, CallableRole, ColorEncoding, ConditionExpr, ExpressionMode,
            PropertyLiteral, PropertySubType, StructSchemaRef, ValueDomain,
        };

        let ui = universal_schema_bundle(SchemaDomain::Ui);

        // UI containers (`button`, `box`, `column`, `row`, `grid`, `scroll`) carry `CallableRole::ContentBuilder`
        let button = ui
            .invocation(&CallableKey::global(SchemaDomain::Ui, "button"))
            .expect("UI button");
        assert_eq!(button.role, CallableRole::ContentBuilder);
        assert_eq!(button.overloads.len(), 1, "button exposes a single zero-overload signature");
        assert!(!button.overloads[0].params[0].is_trailing_callable);
        assert!(button.overloads[0].params[0].omission.is_omittable());
        assert!(button.overloads[0].params[1].is_trailing_callable);
        assert!(button.fluent_modifier("surface").is_some());
        assert!(button.fluent_modifier("position").is_some());
        assert!(button.fluent_modifier("size").is_some());

        for container in ["box", "column", "row", "grid", "scroll"] {
            let inv = ui
                .invocation(&CallableKey::global(SchemaDomain::Ui, container))
                .unwrap_or_else(|| panic!("missing UI container `{container}`"));
            assert_eq!(inv.role, CallableRole::ContentBuilder);
            assert!(inv.overloads[0].params.last().unwrap().is_trailing_callable);
            assert!(inv.doc.as_deref().is_some_and(|d| !d.is_empty()));
            if container == "scroll" {
                let drag = inv
                    .fluent_modifier("dragScroll")
                    .expect("scroll must expose dragScroll modifier");
                assert_eq!(drag.group.as_deref(), Some("Scroll"));
                assert!(inv.fluent_modifier("initialScroll").is_some());
                assert!(inv.fluent_modifier("scrollSpeed").is_some());
            } else {
                assert!(
                    inv.fluent_modifier("dragScroll").is_none(),
                    "non-scroll container `{container}` must NOT expose dragScroll"
                );
            }
        }
        let axis_enum = ui
            .enum_schema(&"Axis".into())
            .expect("Axis enum schema");
        let axis_variants: Vec<&str> = axis_enum
            .variants
            .iter()
            .map(|v| v.name.as_str())
            .collect();
        assert!(
            axis_variants.contains(&"vertical")
                && axis_variants.contains(&"horizontal")
                && axis_variants.contains(&"both"),
            "Axis schema must include vertical, horizontal, and both; got {axis_variants:?}"
        );

        let image = ui
            .invocation(&CallableKey::global(SchemaDomain::Ui, "image"))
            .expect("UI image");
        assert_eq!(
            image.overloads[0].projections[0].property.subtype,
            PropertySubType::AssetPath(AssetKind::Texture)
        );

        let ui_surface = ui
            .invocation(&CallableKey::method(SchemaDomain::Ui, "UiNode", "surface"))
            .expect("UiNode::surface");
        let surf_prop = &ui_surface.overloads[0].projections[0].property;
        assert_eq!(surf_prop.domain, ValueDomain::Color);
        assert_eq!(
            surf_prop.subtype,
            PropertySubType::ColorSrgb {
                alpha: true,
                encoding: ColorEncoding::Float01
            }
        );

        // `UiNode::width`, `UiNode::size`, `UiNode::position`, `UiNode::minSize` expose
        // first-class `ValueDomain::Dimension` with role-specific `DimensionConstraints`
        // and reactive expression modes on `LiveDim` parameters!
        {
            use hiraku_schema::DimensionConstraints;
            let width_inv = ui
                .invocation(&CallableKey::method(SchemaDomain::Ui, "UiNode", "width"))
                .expect("UiNode::width");
            let w_param = &width_inv.overloads[0].params[0];
            assert_eq!(w_param.domain, ValueDomain::Dimension);
            assert_eq!(
                width_inv.overloads[0].projections[0].property.subtype,
                PropertySubType::Dimension(DimensionConstraints::size())
            );
            assert!(w_param.expression_modes.contains(&ExpressionMode::ReactiveBinding));

            let size_inv = ui
                .invocation(&CallableKey::method(SchemaDomain::Ui, "UiNode", "size"))
                .expect("UiNode::size");
            for idx in 0..2 {
                let p = &size_inv.overloads[0].params[idx];
                assert!(matches!(&p.domain, ValueDomain::Optional(inner) if inner.domain == ValueDomain::Dimension));
                assert_eq!(
                    size_inv.overloads[0].projections[idx].property.subtype,
                    PropertySubType::Dimension(DimensionConstraints::size())
                );
                assert!(p.expression_modes.contains(&ExpressionMode::ReactiveBinding));
            }

            let pos_inv = ui
                .invocation(&CallableKey::method(SchemaDomain::Ui, "UiNode", "position"))
                .expect("UiNode::position");
            for idx in 0..2 {
                let p = &pos_inv.overloads[0].params[idx];
                assert!(matches!(&p.domain, ValueDomain::Optional(inner) if inner.domain == ValueDomain::Dimension));
                assert_eq!(
                    pos_inv.overloads[0].projections[idx].property.subtype,
                    PropertySubType::Dimension(DimensionConstraints::position())
                );
                assert!(p.expression_modes.contains(&ExpressionMode::ReactiveBinding));
            }
            assert!(matches!(
                &pos_inv.overloads[0].params[2].domain,
                ValueDomain::Optional(inner) if inner.domain == ValueDomain::Enum("Anchor".into())
            ));

            let min_inv = ui
                .invocation(&CallableKey::method(SchemaDomain::Ui, "UiNode", "minSize"))
                .expect("UiNode::minSize");
            assert_eq!(
                min_inv.overloads[0].projections[0].property.subtype,
                PropertySubType::Dimension(DimensionConstraints::bounds())
            );
        }

        // Data domain (`settings.hson` & `*.char.hson`)
        let data = universal_schema_bundle(SchemaDomain::Data);
        assert_eq!(
            hson_document_root_schema("settings.hson"),
            Some(StructSchemaRef::from("ProjectSettings"))
        );
        assert_eq!(
            hson_document_root_schema("characters/akari.char.hson"),
            Some(StructSchemaRef::from("CharacterDefinition"))
        );

        let proj = data
            .struct_schema(&StructSchemaRef::from("ProjectSettings"))
            .expect("ProjectSettings");
        assert_eq!(
            proj.field("blendSpace").unwrap().default_const,
            Some(PropertyLiteral::unit_enum("linear"))
        );
        let rendering = data
            .struct_schema(&StructSchemaRef::from("RenderingSettings"))
            .expect("RenderingSettings");
        assert_eq!(
            rendering.field("hdr").unwrap().default_const,
            Some(PropertyLiteral::bool(false))
        );
        assert_eq!(
            rendering.field("tonemapping").unwrap().property.meta.active_when,
            Some(ConditionExpr::Eq("../hdr".into(), PropertyLiteral::bool(true)))
        );

        let char_def = data
            .struct_schema(&StructSchemaRef::from("CharacterDefinition"))
            .expect("CharacterDefinition");
        assert_eq!(
            char_def.field("kind").unwrap().default_const,
            Some(PropertyLiteral::unit_enum("layered2d"))
        );
        assert!(data.enum_schema(&"BlendSpace".into()).is_some());
        assert!(data.enum_schema(&"CharacterKind".into()).is_some());
    }

    #[test]
    fn harvest_script_module_schemas_extracts_user_attrs_doc_comments_and_const_defaults() {
        use hiraku_schema::{
            AssetKind, CallableKey, ColorEncoding, ParameterOmission, PropertyLiteral,
            PropertySubType, StructSchemaRef, ValueDomain,
        };

        let user_source = r#"
            /// Mood lighting modes for custom stage transitions.
            global enum LightingMood {
                /// Warm sunset glow.
                @:label("Warm Sunset")
                sunset,
                moonlight,
            }

            /// Custom camera flash configuration record.
            global struct FlashConfig {
                /// Texture overlay used during flash.
                @:label("Flash Texture")
                @:asset(.texture)
                texture: String = "fx/white_flash",

                @:range(0.0, 2.0, soft: (0.0, 1.0), step: 0.05, precision: 2)
                intensity: Float = 0.75,

                mood: LightingMood = .sunset,
            }

            /// Triggers a stylized screen flash with sound and RGB color.
            @:label("Trigger Flash")
            @:group("Effects")
            @:colorSlice(id: "flashColor", label: "Flash Color", start: 1, channels: 3, space: .srgb, encoding: .float01, alpha: false)
            global fn triggerFlash(
                @:label("SFX")
                @:asset(.sfx)
                sfxId: String,
                @:range(0.0, 1.0, step: 0.01) r: Float = 1.0,
                @:range(0.0, 1.0, step: 0.01) g: Float = 1.0,
                @:range(0.0, 1.0, step: 0.01) b: Float = 1.0,
                @:range(0ms, 5s, soft: (50ms, 1s), step: 25ms)
                duration: Duration = 250ms
            ) {
                ()
            }
        "#;

        let bundle = harvest_script_module_schemas(SchemaDomain::Story, user_source);
        bundle
            .validate_self_contained()
            .expect("harvested user bundle must validate as self-contained");

        let mood = bundle.enum_schema(&"LightingMood".into()).expect("LightingMood");
        assert_eq!(
            mood.doc.as_deref(),
            Some("Mood lighting modes for custom stage transitions.")
        );
        assert_eq!(mood.variant("sunset").unwrap().label, "Warm Sunset");
        assert_eq!(
            mood.variant("sunset").unwrap().doc.as_deref(),
            Some("Warm sunset glow.")
        );

        let flash_cfg = bundle
            .struct_schema(&StructSchemaRef::from("FlashConfig"))
            .expect("FlashConfig");
        assert_eq!(
            flash_cfg.doc.as_deref(),
            Some("Custom camera flash configuration record.")
        );
        let tex_field = flash_cfg.field("texture").unwrap();
        assert!(!tex_field.required);
        assert_eq!(
            tex_field.default_const,
            Some(PropertyLiteral::string("fx/white_flash"))
        );
        assert_eq!(
            tex_field.property.subtype,
            PropertySubType::AssetPath(AssetKind::Texture)
        );
        assert_eq!(
            flash_cfg.field("intensity").unwrap().default_const,
            Some(PropertyLiteral::float(0.75))
        );
        assert_eq!(
            flash_cfg.field("mood").unwrap().default_const,
            Some(PropertyLiteral::unit_enum("sunset"))
        );

        let inv = bundle
            .invocation(&CallableKey::global(SchemaDomain::Story, "triggerFlash"))
            .expect("triggerFlash");
        inv.overloads[0]
            .validate_complete_coverage()
            .expect("triggerFlash complete coverage");
        assert_eq!(inv.display_name, "Trigger Flash");
        assert_eq!(inv.category.as_deref(), Some("Effects"));
        assert_eq!(
            inv.doc.as_deref(),
            Some("Triggers a stylized screen flash with sound and RGB color.")
        );
        assert_eq!(inv.overloads[0].projections.len(), 3);
        assert_eq!(
            inv.overloads[0].projections[0].property.subtype,
            PropertySubType::AssetPath(AssetKind::Sfx)
        );
        assert_eq!(
            inv.overloads[0].projections[1].property.domain,
            ValueDomain::Color
        );
        assert_eq!(
            inv.overloads[0].projections[1].property.subtype,
            PropertySubType::ColorSrgb {
                alpha: false,
                encoding: ColorEncoding::Float01
            }
        );
        assert_eq!(
            inv.overloads[0].params[4].omission,
            ParameterOmission::DefaultConst(PropertyLiteral::duration_ms(250.0))
        );

        // Also verify `BuiltinManifest::hash()` is strictly invariant to `NativeAuthoringMeta` mutations.
        let mut manifest = script_api(false).manifest;
        let baseline_hash = manifest.hash();
        let bgm_id = manifest.resolve("bgm").expect("bgm builtin");
        manifest.set_authoring_metadata(
            bgm_id,
            hiraku_script::NativeAuthoringMeta::new()
                .with_display_label("Renamed BGM Label")
                .with_doc("Updated inspector tooltip"),
        );
        assert_eq!(
            manifest.hash(),
            baseline_hash,
            "authoring sidecar edits must never mutate runtime BuiltinManifest::hash()"
        );
    }

    #[test]
    fn check_authoring_literals_distinguishes_runtime_errors_hard_warnings_soft_bounds_and_dynamic_exprs() {
        let story_sources = vec![
            ScriptSource {
                path: "fx.hks".into(),
                namespace: None,
                source: r#"
                    global fn customBloom(
                        @:range(0.0, 2.0, soft: (0.0, 1.0), step: 0.05)
                        strength: Float = 0.5
                    ) {
                        ()
                    }
                "#
                .into(),
            },
            ScriptSource {
                path: "scene1.hks".into(),
                namespace: None,
                source: r#"
                    let .{ customBloom } = @fx
                    let dynamicVol = 0.8
                    let fadeAlpha = 200

                    // 1) Valid literals & dynamic expressions & soft-only exceedance -> 0 diagnostics:
                    bgm("theme").volume(0.85)
                    bgm("theme").volume(dynamicVol)
                    char("akari").tint(255, 128, 64, fadeAlpha)
                    customBloom(1.5)

                    // 2) Runtime contract violations -> Severity::Error:
                    bgm("theme").volume(1.25)
                    char("akari").colorGrade(255, 255, 255, 255, 0.0, 1.5)
                    char("akari").blur(-2.0)

                    // 3) Authoring hard-range exceedances (accepted by runtime) -> Severity::Warning:
                    char("akari").blur(200.0)
                    customBloom(3.5)
                "#
                .into(),
            },
        ];

        let diags = check_authoring_literals(SchemaDomain::Story, &story_sources);
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == hiraku_script::Severity::Error)
            .collect();
        let warnings: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == hiraku_script::Severity::Warning)
            .collect();

        assert_eq!(
            errors.len(),
            3,
            "expected 3 runtime_contract Errors, got: {diags:#?}"
        );
        assert!(errors.iter().all(|d| d.code.as_deref() == Some(CODE_RUNTIME_CONTRACT_VIOLATION)));
        assert!(errors.iter().any(|d| d.message.contains("1.25")));
        assert!(errors.iter().any(|d| d.message.contains("1.5")));
        assert!(errors.iter().any(|d| d.message.contains("-2")));

        assert_eq!(
            warnings.len(),
            2,
            "expected 2 authoring hard_range Warnings, got: {diags:#?}"
        );
        assert!(
            warnings
                .iter()
                .all(|d| d.code.as_deref() == Some(CODE_AUTHORING_HARD_RANGE_EXCEEDED))
        );
        assert!(warnings.iter().any(|d| d.message.contains("200")));
        assert!(warnings.iter().any(|d| d.message.contains("3.5")));

        // Also check UI domain trailing-block modifier chains (`button { ... }.surface(...)`)
        let ui_sources = vec![ScriptSource {
            path: "ui/menu.hks".into(),
            namespace: None,
            source: r#"
                global fn view() -> UiNode {
                    let dynAlpha = 0.5
                    column {
                        button { text("Start") }.surface(0.2, 0.3, 0.4, dynAlpha)
                        button(1) { text("Bad") }.surface(0.2, 1.5, 0.4, 1.0)
                    }
                }
            "#
            .into(),
        }];
        let ui_diags = check_authoring_literals(SchemaDomain::Ui, &ui_sources);
        assert_eq!(ui_diags.len(), 1, "UI diagnostics: {ui_diags:#?}");
        assert_eq!(ui_diags[0].severity, hiraku_script::Severity::Error);
        assert!(ui_diags[0].message.contains("1.5"));
    }

    #[test]
    fn receiver_methods_only_mark_explicit_statement_commits_not_builder_returning_modifiers() {
        use hiraku_schema::CallableKey;

        let schema = fluent_api_schema();
        let story_bundle = universal_schema_bundle(SchemaDomain::Story);

        for (builder_name, non_commit_methods) in [
            ("Stage", &["close"][..]),
            ("Countdown", &["reset", "pause", "resume", "dispose", "remaining", "elapsed"][..]),
            ("MountedUi", &["unmount", "exists", "await"][..]),
            ("Actor", &["show", "hide", "stopMotion", "clearMotion"][..]),
            ("ActorBuilder", &["show", "hide", "stopMotion", "clearMotion", "await"][..]),
            ("CountdownBuilder", &["pause", "resume"][..]),
            ("DelayBuilder", &["interruptible", "unscaled", "await"][..]),
            ("PictureShowBuilder", &["screenSpace", "await"][..]),
            ("CameraBuilder", &["reset", "await"][..]),
        ] {
            let builder = schema
                .builder(builder_name)
                .unwrap_or_else(|| panic!("missing builder `{builder_name}`"));
            for method_name in non_commit_methods {
                let method = builder
                    .methods
                    .iter()
                    .find(|m| m.name == *method_name)
                    .unwrap_or_else(|| panic!("missing `{builder_name}.{method_name}`"));
                assert!(
                    !method.is_statement_commit,
                    "`{builder_name}::{method_name}` must not be marked is_statement_commit"
                );
                let inv = story_bundle
                    .invocation(&CallableKey::method(
                        SchemaDomain::Story,
                        builder_name,
                        *method_name,
                    ))
                    .unwrap_or_else(|| panic!("missing invocation `{builder_name}::{method_name}`"));
                assert!(
                    !inv.is_statement_commit,
                    "InvocationSchema `{builder_name}::{method_name}` must not be marked is_statement_commit"
                );
            }
        }

        // Conversely, genuine `.commit` methods ARE marked `is_statement_commit` and no non-`commit`
        // method on any story builder is marked `is_statement_commit`.
        for builder in &schema.builders {
            for method in &builder.methods {
                if method.name == "commit" {
                    assert!(
                        method.is_statement_commit,
                        "`{}::commit` must be marked is_statement_commit",
                        builder.type_name
                    );
                } else {
                    assert!(
                        !method.is_statement_commit,
                        "`{}::{}` must not be marked is_statement_commit",
                        builder.type_name, method.name
                    );
                }
            }
        }
    }
}
