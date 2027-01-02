use super::*;

pub(super) const MAX_COMPOSITE_DIM: u32 = 1400;
pub(super) const MAX_TEXTURE_LIGHTBOX_DIM: u32 = 1024;
pub(super) const MAX_VISIBLE_ROSTER_CHIPS: usize = 120;
pub(super) const MAX_VISIBLE_POSE_CHIPS: usize = 96;
pub(super) const CHAR_MIN_ZOOM: f32 = 0.25;
pub(super) const CHAR_MAX_ZOOM: f32 = 6.0;
pub(super) const ORBIT_SENSITIVITY: f32 = 0.008;
pub(super) const MAX_ORBIT_PITCH: f32 = 1.2;
pub(super) const LIGHTBOX_W: f32 = 680.0;
pub(super) const LIGHTBOX_H: f32 = 520.0;
pub(super) const LIGHTBOX_STAGE_W: f32 = 640.0;
pub(super) const LIGHTBOX_STAGE_H: f32 = 370.0;

/// Cross-panel message allowing the docked Asset Browser or other views to request a preview.
#[derive(Message, Clone, Debug)]
pub enum PreviewRequest {
    /// Switch to the `Characters` workspace tab and focus a character with an optional pose stack.
    Character {
        character_id: String,
        poses: Vec<String>,
    },
    /// Open the compact Texture Preview Lightbox for a background / CG / still texture ID.
    Texture { texture_id: String },
    /// Toggle between the `Story` and `Characters` workspace tabs.
    Toggle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreviewBackdrop {
    #[default]
    Checker,
    Dark,
    Light,
}

impl PreviewBackdrop {
    pub(super) fn next(self) -> Self {
        match self {
            Self::Checker => Self::Dark,
            Self::Dark => Self::Light,
            Self::Light => Self::Checker,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Checker => "Checker",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }
}

/// System ordering sets for the Characters preview pipeline in [`Update`].
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CharacterPreviewSet {
    /// Processes preview requests, pointer/toolbar inputs, workspace UI, and publishes
    /// [`CharacterPreviewTarget`].
    SyncTarget,
    /// Video (`character_preview_video`) and 3D glTF (`character_preview_gltf`) backends read
    /// [`CharacterPreviewTarget`] and publish their live preview outputs.
    BackendRender,
    /// Binds live backend render-target handles to `CharCanvasImage` and animates canvas pan/zoom.
    SyncCanvas,
}

/// Snapshot of the active Characters preview target shared with the Video and 3D glTF preview
/// backend plugins.
#[derive(Resource, Default, Clone, Debug, PartialEq)]
pub struct CharacterPreviewTarget {
    /// True iff the Characters workspace tab is active (or detached into its own window)
    /// and a project is open (`AppViewMode::Workbench`).
    pub active: bool,
    pub project_root: PathBuf,
    /// Bumps whenever the project root changes or an explicit reload occurs.
    pub project_revision: u64,
    pub character_id: Option<String>,
    pub kind: ActorKind,
    /// Latest edited character document (includes live unsaved and saved Composer edits).
    pub doc: Option<CharacterDocument>,
    pub selected_poses: Vec<String>,
    pub selected_motion: Option<String>,
    pub backdrop: PreviewBackdrop,
    pub paused: bool,
    /// Incremented when the user clicks Replay or re-clicks an active one-shot motion.
    pub replay_nonce: u64,
    /// Interactive 3D preview orbit yaw in radians (default `0.0`, reset on character change or Reset View).
    pub orbit_yaw: f32,
    /// Interactive 3D preview orbit pitch in radians (default `0.0`, reset on character change or Reset View).
    pub orbit_pitch: f32,
}

/// Live offscreen preview output published by [`VideoCharacterPreviewPlugin`].
///
/// The GPU render-target `Handle<Image>` is owned by the video preview plugin;
/// `character_preview.rs` never removes it from `Assets<Image>`.
#[derive(Resource, Default, Clone, Debug)]
pub struct VideoCharacterPreviewOutput {
    pub handle: Option<Handle<Image>>,
    /// Render target pixel dimensions.
    pub size: UVec2,
    /// Logical/display pixel size (e.g. post-alpha-matte layout).
    pub source_size: UVec2,
    /// Optional status message (e.g. loading / missing clip / decode error).
    pub status: Option<String>,
    /// Currently active video clip path or catalog ID, if any.
    pub active_clip: Option<String>,
    /// Whether the video decoder is actively playing.
    pub playing: bool,
}

/// Live offscreen preview output published by [`GltfCharacterPreviewPlugin`].
///
/// The GPU render-target `Handle<Image>` is owned by the glTF preview plugin;
/// `character_preview.rs` never removes it from `Assets<Image>`.
#[derive(Resource, Default, Clone, Debug)]
pub struct GltfCharacterPreviewOutput {
    pub handle: Option<Handle<Image>>,
    /// Render target pixel dimensions.
    pub size: UVec2,
    /// Logical/display pixel size.
    pub source_size: UVec2,
    /// Optional status message (e.g. loading / missing model / error).
    pub status: Option<String>,
    /// True while the glTF asset is still loading.
    pub loading: bool,
}

/// Optional `.at(...)` placement preset for the live HKS fluent chain builder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HksPlacementPreset {
    #[default]
    None,
    Left,
    Center,
    Right,
}

impl HksPlacementPreset {
    pub(super) fn next(self) -> Self {
        match self {
            Self::None => Self::Center,
            Self::Center => Self::Left,
            Self::Left => Self::Right,
            Self::Right => Self::None,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::None => "At: Off",
            Self::Left => "At: .left",
            Self::Center => "At: .center",
            Self::Right => "At: .right",
        }
    }

    pub(super) fn hks_arg(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Left => Some(".left"),
            Self::Center => Some(".center"),
            Self::Right => Some(".right"),
        }
    }
}

/// Optional `.scale(...)` preset for the live HKS fluent chain builder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HksScalePreset {
    #[default]
    None,
    S045,
    S060,
    S075,
    S100,
}

impl HksScalePreset {
    pub(super) fn next(self) -> Self {
        match self {
            Self::None => Self::S045,
            Self::S045 => Self::S060,
            Self::S060 => Self::S075,
            Self::S075 => Self::S100,
            Self::S100 => Self::None,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::None => "Scale: Off",
            Self::S045 => "Scale: 0.45",
            Self::S060 => "Scale: 0.6",
            Self::S075 => "Scale: 0.75",
            Self::S100 => "Scale: 1.0",
        }
    }

    pub(super) fn hks_value(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::S045 => Some("0.45"),
            Self::S060 => Some("0.6"),
            Self::S075 => Some("0.75"),
            Self::S100 => Some("1.0"),
        }
    }
}

/// Configuration options for the live HKS fluent chain builder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HksChainOptions {
    pub include_show: bool,
    pub placement: HksPlacementPreset,
    pub scale: HksScalePreset,
}

impl Default for HksChainOptions {
    fn default() -> Self {
        Self {
            include_show: true,
            placement: HksPlacementPreset::None,
            scale: HksScalePreset::None,
        }
    }
}

pub use crate::model::texture_decode::DecodedRgbaImage;
pub(super) use crate::model::texture_decode::{
    DecodedImageCache, FileStamp, TextureCatalogStampMemo,
    collect_texture_preview_dependency_stamps, collect_virtual_texture_dependency_stamps,
    dependency_stamps_changed, overlay_fingerprint, probe_virtual_file_stamp,
};

/// Persistent editor state for the `Characters` workspace tab and the Texture Preview Lightbox.
#[derive(Resource)]
pub struct CharacterPreviewState {
    pub selected_character: Option<String>,
    pub selected_poses: Vec<String>,
    pub selected_motion: Option<String>,
    pub selected_pose_category: String,
    pub roster_search: String,
    pub pose_search: String,
    pub roster_scroll_y: f32,
    pub backdrop: PreviewBackdrop,
    pub fit_to_stage: bool,
    pub zoom: f32,
    pub target_zoom: f32,
    pub pan: Vec2,
    pub target_pan: Vec2,
    pub pending_fit_on_settle: bool,
    pub canvas_transform_dirty: bool,
    pub chain_options: HksChainOptions,
    /// CPU-composited `Layered2d` preview image handle (never stores GPU backend render targets).
    pub composite_handle: Option<Handle<Image>>,
    pub composite_size: UVec2,
    pub composite_source_size: UVec2,
    pub composite_layer_count: usize,
    /// Active canvas image size across all actor kinds (`Layered2d`, `Video`, `Gltf`).
    pub canvas_size: UVec2,
    pub paused: bool,
    pub replay_nonce: u64,
    pub orbit_yaw: f32,
    pub orbit_pitch: f32,
    pub status_message: Option<String>,
    pub current_snippet: String,
    pub snippet_expanded: bool,

    // Compact Texture Lightbox state (invoked by `PreviewRequest::Texture`)
    pub texture_lightbox_open: bool,
    pub selected_texture: Option<String>,
    pub texture_handle: Option<Handle<Image>>,
    pub texture_size: UVec2,
    pub texture_source_size: UVec2,
    pub texture_meta_path: String,
    pub texture_snippet: String,
    pub texture_error: Option<String>,

    pub(super) catalog: Option<AuthoringPreviewCatalog>,
    catalog_root: Option<PathBuf>,
    catalog_overlay_sig: u64,
    pub(super) auto_pose_checked_for: Option<String>,
    pub(super) active_actor_kind: ActorKind,
    pub(super) active_actor_doc: Option<CharacterDocument>,
    pub(super) active_display_name: Option<String>,
    pub(super) canvas_has_image: bool,
    pub(super) live_bound_character: Option<String>,
    pub(super) live_auto_fitted: bool,
    pub(super) image_cache: DecodedImageCache,
    pub(super) active_dependency_stamps: Vec<(String, FileStamp)>,
    pub(super) active_catalog_stamp: Option<u64>,
    pub(super) lightbox_dependency_stamps: Vec<(String, FileStamp)>,
    pub(super) lightbox_catalog_stamp: Option<u64>,
    pub(super) panning: bool,
    pub(super) orbiting: bool,
    pub(super) orbit_button: Option<PointerButton>,
    pub(super) last_project_revision: u64,
    pub(super) last_assets_revision: u64,
    pub(super) last_overlay_sig: u64,
    pub(super) last_blend_space: BlendSpace,
    pub(super) target_project_revision: u64,
    pub(super) last_target_root: Option<PathBuf>,
    pub(super) last_stage_size: Vec2,
    pub(super) ui_dirty: bool,
    pub(super) render_dirty: bool,
    pub(super) lightbox_dirty: bool,
    pub(super) copied_feedback_frames: u32,
    pub(super) lightbox_copied_frames: u32,
}

impl Default for CharacterPreviewState {
    fn default() -> Self {
        Self {
            selected_character: None,
            selected_poses: Vec::new(),
            selected_motion: None,
            selected_pose_category: "All".to_string(),
            roster_search: String::new(),
            pose_search: String::new(),
            roster_scroll_y: 0.0,
            backdrop: PreviewBackdrop::Checker,
            fit_to_stage: true,
            zoom: 1.0,
            target_zoom: 1.0,
            pan: Vec2::ZERO,
            target_pan: Vec2::ZERO,
            pending_fit_on_settle: false,
            canvas_transform_dirty: true,
            chain_options: HksChainOptions::default(),
            composite_handle: None,
            composite_size: UVec2::ZERO,
            composite_source_size: UVec2::ZERO,
            composite_layer_count: 0,
            canvas_size: UVec2::ZERO,
            paused: false,
            replay_nonce: 0,
            orbit_yaw: 0.0,
            orbit_pitch: 0.0,
            status_message: None,
            current_snippet: String::new(),
            snippet_expanded: false,

            texture_lightbox_open: false,
            selected_texture: None,
            texture_handle: None,
            texture_size: UVec2::ZERO,
            texture_source_size: UVec2::ZERO,
            texture_meta_path: String::new(),
            texture_snippet: String::new(),
            texture_error: None,

            catalog: None,
            catalog_root: None,
            catalog_overlay_sig: 0,
            auto_pose_checked_for: None,
            active_actor_kind: ActorKind::Layered2d,
            active_actor_doc: None,
            active_display_name: None,
            canvas_has_image: false,
            live_bound_character: None,
            live_auto_fitted: false,
            image_cache: DecodedImageCache::default(),
            active_dependency_stamps: Vec::new(),
            active_catalog_stamp: None,
            lightbox_dependency_stamps: Vec::new(),
            lightbox_catalog_stamp: None,
            panning: false,
            orbiting: false,
            orbit_button: None,
            last_project_revision: u64::MAX,
            last_assets_revision: u64::MAX,
            last_overlay_sig: 0,
            last_blend_space: BlendSpace::Linear,
            target_project_revision: 0,
            last_target_root: None,
            last_stage_size: Vec2::ZERO,
            ui_dirty: true,
            render_dirty: true,
            lightbox_dirty: false,
            copied_feedback_frames: 0,
            lightbox_copied_frames: 0,
        }
    }
}

impl CharacterPreviewState {
    pub(crate) fn invalidate_catalog(&mut self) {
        self.catalog = None;
        self.catalog_root = None;
        self.catalog_overlay_sig = 0;
        self.image_cache.clear();
        self.active_dependency_stamps.clear();
        self.active_catalog_stamp = None;
        self.lightbox_dependency_stamps.clear();
        self.lightbox_catalog_stamp = None;
        self.target_project_revision = self.target_project_revision.wrapping_add(1);
        self.live_auto_fitted = false;
        self.ui_dirty = true;
        self.render_dirty = true;
        if self.texture_lightbox_open {
            self.lightbox_dirty = true;
        }
    }

    /// Lightweight catalog reload that preserves decoded source images in `image_cache`
    /// so composer part/expression edits re-composite instantaneously.
    pub(crate) fn reload_catalog_keep_images(&mut self) {
        self.catalog = None;
        self.ui_dirty = true;
        self.render_dirty = true;
    }

    pub(crate) fn mark_render_dirty(&mut self) {
        self.ui_dirty = true;
        self.render_dirty = true;
    }

    pub(crate) fn request_replay(&mut self) {
        self.paused = false;
        self.replay_nonce = self.replay_nonce.wrapping_add(1);
        self.ui_dirty = true;
    }

    pub(super) fn reset_live_view_state(&mut self) {
        self.paused = false;
        self.orbit_yaw = 0.0;
        self.orbit_pitch = 0.0;
        self.orbiting = false;
        self.orbit_button = None;
        self.live_bound_character = None;
        self.live_auto_fitted = false;
    }

    pub(super) fn ensure_catalog(
        &mut self,
        asset_root: &Path,
        overlay: &hiraku_engine::VfsOverlay,
    ) -> Result<&AuthoringPreviewCatalog, String> {
        let ov_sig = overlay_fingerprint(Some(overlay));
        let needs_reload = self.catalog.is_none()
            || self.catalog_root.as_deref() != Some(asset_root)
            || self.catalog_overlay_sig != ov_sig;
        if needs_reload {
            let loaded = AuthoringPreviewCatalog::load_with_overlay(asset_root, overlay)?;
            self.catalog = Some(loaded);
            self.catalog_root = Some(asset_root.to_path_buf());
            self.catalog_overlay_sig = ov_sig;
        }
        Ok(self.catalog.as_ref().expect("preview catalog loaded"))
    }

    /// Detects overlay mutations (including redirect-target file edits) or same-path disk edits
    /// on any active character layer dependency, invalidating stale state without requiring an
    /// explicit `assets_revision` bump (T6) while avoiding redraw loops after failures (Reg1).
    #[cfg(test)]
    pub(super) fn check_character_freshness(&mut self, project: &EditorProject) -> bool {
        let mut catalog_memo = TextureCatalogStampMemo::new();
        self.check_character_freshness_with_memo(project, &mut catalog_memo)
    }

    pub(super) fn check_character_freshness_with_memo(
        &mut self,
        project: &EditorProject,
        catalog_memo: &mut TextureCatalogStampMemo,
    ) -> bool {
        let ov_sig = overlay_fingerprint(Some(&project.psd_overlay));
        let overlay_changed = self.last_overlay_sig != ov_sig;
        let deps_changed = !self.active_dependency_stamps.is_empty()
            && dependency_stamps_changed(
                &self.active_dependency_stamps,
                &project.root,
                Some(&project.psd_overlay),
            );
        let current_catalog_stamp = self
            .active_catalog_stamp
            .map(|_| catalog_memo.get(&project.root, Some(&project.psd_overlay)));
        let catalog_changed = self
            .active_catalog_stamp
            .zip(current_catalog_stamp)
            .is_some_and(|(prev, cur)| prev != cur);
        if overlay_changed || deps_changed || catalog_changed {
            self.last_overlay_sig = ov_sig;
            self.catalog = None;
            if overlay_changed {
                self.image_cache.clear();
            }
            // Refresh recorded stamps immediately so a subsequent catalog/compose error cannot
            // leave old stamps behind and re-trigger reload every frame (Reg1).
            for (k, st) in &mut self.active_dependency_stamps {
                *st = probe_virtual_file_stamp(k, &project.root, Some(&project.psd_overlay));
            }
            if let Some(cur) = current_catalog_stamp {
                self.active_catalog_stamp = Some(cur);
            }
            self.ui_dirty = true;
            self.render_dirty = true;
            if self.texture_lightbox_open {
                self.lightbox_dirty = true;
            }
            return true;
        }
        false
    }

    /// Records the current dependency and catalog state after a catalog load or character
    /// composition failure so retries happen ONLY when files or overlays subsequently change (Reg1).
    #[cfg(test)]
    pub(super) fn record_character_failure_stamps(
        &mut self,
        asset_root: &Path,
        overlay: Option<&hiraku_engine::VfsOverlay>,
    ) {
        let mut catalog_memo = TextureCatalogStampMemo::new();
        self.record_character_failure_stamps_with_memo(asset_root, overlay, &mut catalog_memo);
    }

    pub(super) fn record_character_failure_stamps_with_memo(
        &mut self,
        asset_root: &Path,
        overlay: Option<&hiraku_engine::VfsOverlay>,
        catalog_memo: &mut TextureCatalogStampMemo,
    ) {
        for (k, st) in &mut self.active_dependency_stamps {
            *st = probe_virtual_file_stamp(k, asset_root, overlay);
        }
        self.active_catalog_stamp = Some(catalog_memo.get(asset_root, overlay));
    }

    /// Records transitive file freshness stamps for all layers in `spec` (including `settings.hson`,
    /// originating alias `.texture.hson` descriptors, and missing files: T6).
    pub(super) fn record_character_dependency_stamps(
        &mut self,
        spec: &CharacterPreviewSpec,
        asset_root: &Path,
        overlay: Option<&hiraku_engine::VfsOverlay>,
    ) {
        let mut seen = std::collections::HashSet::new();
        let mut stamps = Vec::new();
        seen.insert("settings.hson".to_string());
        stamps.push((
            "settings.hson".to_string(),
            probe_virtual_file_stamp("settings.hson", asset_root, overlay),
        ));
        for layer in &spec.layers {
            if !layer.virtual_path.trim().is_empty() {
                for (k, st) in collect_virtual_texture_dependency_stamps(
                    &layer.virtual_path,
                    asset_root,
                    overlay,
                ) {
                    if seen.insert(k.clone()) {
                        stamps.push((k, st));
                    }
                }
            }
            if let Some(desc) = layer.descriptor_path.as_deref()
                && !desc.trim().is_empty()
                && let Ok(norm_desc) =
                    hiraku_engine::authoring::normalize_virtual_asset_path(desc)
                && seen.insert(norm_desc.clone())
            {
                let st = probe_virtual_file_stamp(&norm_desc, asset_root, overlay);
                stamps.push((norm_desc, st));
            }
        }
        self.active_dependency_stamps = stamps;
    }

    #[cfg(test)]
    pub(super) fn check_lightbox_freshness(&mut self, project: &EditorProject) -> bool {
        let mut catalog_memo = TextureCatalogStampMemo::new();
        self.check_lightbox_freshness_with_memo(project, &mut catalog_memo)
    }

    /// Detects overlay/redirect-target edits or disk/catalog changes for the Texture Lightbox (T6).
    pub(super) fn check_lightbox_freshness_with_memo(
        &mut self,
        project: &EditorProject,
        catalog_memo: &mut TextureCatalogStampMemo,
    ) -> bool {
        let ov_sig = overlay_fingerprint(Some(&project.psd_overlay));
        let overlay_changed = self.last_overlay_sig != ov_sig;
        let deps_changed = !self.lightbox_dependency_stamps.is_empty()
            && dependency_stamps_changed(
                &self.lightbox_dependency_stamps,
                &project.root,
                Some(&project.psd_overlay),
            );
        let current_catalog_stamp = self
            .lightbox_catalog_stamp
            .map(|_| catalog_memo.get(&project.root, Some(&project.psd_overlay)));
        let catalog_changed = self
            .lightbox_catalog_stamp
            .zip(current_catalog_stamp)
            .is_some_and(|(prev, cur)| prev != cur);
        if overlay_changed || deps_changed || catalog_changed {
            self.last_overlay_sig = ov_sig;
            self.catalog = None;
            if overlay_changed {
                self.image_cache.clear();
            }
            for (k, st) in &mut self.lightbox_dependency_stamps {
                *st = probe_virtual_file_stamp(k, &project.root, Some(&project.psd_overlay));
            }
            if let Some(cur) = current_catalog_stamp {
                self.lightbox_catalog_stamp = Some(cur);
            }
            self.lightbox_dirty = true;
            return true;
        }
        false
    }
}
