//! Full-window **Characters** workspace tab (standing-art立绘 & pose editor) plus compact
//! **Texture Preview Lightbox** invoked from the docked Asset Browser.
//!
//! Built with Bevy 0.20 `bsn!`, `bevy_feathers`, and `ImageNode`.
//! - Uses `hiraku_engine::authoring::AuthoringPreviewCatalog` so pose composition (`basis`,
//!   recursive `expressions`, slot overrides/clears, `offset`, `layer`, `mask`, `blend`, `color`,
//!   and atlas `rect`) matches runtime rendering 1:1.
//! - Left pane: Character roster (`+ Import`) + structured Expression/Pose Editor (category tabs,
//!   ordered multi-pose stacking, remove/reset).
//! - Center pane: Full-height interactive Standing-Art Preview canvas (Fit / Zoom / Click-Drag Pan,
//!   Checker / Dark / Light backdrop, bounded LRU decoded-atlas cache).
//! - Right pane: Resolved Active Layers inspector (`layer`, `slot`, `offset`, `texture_id`, blend/mask
//!   badges) + live HKS Fluent Chain Builder (cross-module actor variable discovery, optional
//!   `.at(...)` / `.scale(...)` / `.show()` toggles, Copy HKS & Insert into Story Script).
//! - Compact Texture Preview Lightbox: pops open when `PreviewRequest::Texture` is emitted from
//!   the docked Asset Browser without forcing a workspace tab switch.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use bevy::{
    asset::RenderAssetUsages,
    clipboard::Clipboard,
    ecs::system::SystemParam,
    feathers::{
        constants::{fonts, size},
        controls::{
            ButtonVariant, FeathersButton, FeathersTextInput, FeathersTextInputContainer,
            FeathersToolButton,
        },
        display::caption,
        font_styles::InheritableFont,
    },
    image::{CompressedImageFormats, ImageSampler, ImageType},
    input::mouse::{MouseMotion, MouseScrollUnit, MouseWheel},
    input_focus::InputFocus,
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
    text::{EditableText, FontSourceTemplate, TextEditChange},
    ui_widgets::Activate,
    window::{RequestRedraw, SystemCursorIcon},
};
use hiraku_engine::authoring::{
    AuthoringPreviewCatalog, CharacterPoseGroup, CharacterPreviewLayer, CharacterPreviewMask,
    CharacterPreviewSpec, PreviewBlendMode, PreviewMaskCoverage, PreviewMaskKind,
    TexturePreviewSpec,
};

use crate::ui::file_dialog::{
    FileDialogFilter, FileDialogMode, FileDialogPurpose, FileDialogResult, OpenFileDialogRequest,
};
use crate::ui::multi_window::{
    DetachPanelButton, DetachPanelIcon, DetachablePanel, MultiWindowManager, PanelWindowQuery,
    on_toggle_detach_panel_clicked,
};

use crate::icons::{self, Icon};
use crate::layout::{Tooltip, WorkbenchWorkspaceTab};
use crate::model::{
    CommandItem, EditorProject,
    asset_import::{
        import_character_bundle, import_character_video_clip, import_gltf_model,
        refresh_project_after_import,
    },
    character_doc::{ActorKind, CharacterDocument},
};
use crate::theme::colors;
use crate::ui::character_composer::{CharRightMode, CharacterComposerState, ComposerDialogAction};
use crate::ui::character_preview_gltf::GltfCharacterPreviewPlugin;
use crate::ui::character_preview_video::VideoCharacterPreviewPlugin;
use crate::ui::start_screen::AppViewMode;

const MAX_COMPOSITE_DIM: u32 = 1400;
const MAX_TEXTURE_LIGHTBOX_DIM: u32 = 1024;
const MAX_CACHED_SOURCE_IMAGES: usize = 6;
const MAX_VISIBLE_ROSTER_CHIPS: usize = 120;
const MAX_VISIBLE_POSE_CHIPS: usize = 96;
const CHAR_MIN_ZOOM: f32 = 0.25;
const CHAR_MAX_ZOOM: f32 = 6.0;
const ORBIT_SENSITIVITY: f32 = 0.008;
const MAX_ORBIT_PITCH: f32 = 1.2;
const LIGHTBOX_W: f32 = 680.0;
const LIGHTBOX_H: f32 = 520.0;
const LIGHTBOX_STAGE_W: f32 = 640.0;
const LIGHTBOX_STAGE_H: f32 = 370.0;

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
    fn next(self) -> Self {
        match self {
            Self::Checker => Self::Dark,
            Self::Dark => Self::Light,
            Self::Light => Self::Checker,
        }
    }

    fn label(self) -> &'static str {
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
    fn next(self) -> Self {
        match self {
            Self::None => Self::Center,
            Self::Center => Self::Left,
            Self::Left => Self::Right,
            Self::Right => Self::None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::None => "At: Off",
            Self::Left => "At: .left",
            Self::Center => "At: .center",
            Self::Right => "At: .right",
        }
    }

    fn hks_arg(self) -> Option<&'static str> {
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
    fn next(self) -> Self {
        match self {
            Self::None => Self::S045,
            Self::S045 => Self::S060,
            Self::S060 => Self::S075,
            Self::S075 => Self::S100,
            Self::S100 => Self::None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::None => "Scale: Off",
            Self::S045 => "Scale: 0.45",
            Self::S060 => "Scale: 0.6",
            Self::S075 => "Scale: 0.75",
            Self::S100 => "Scale: 1.0",
        }
    }

    fn hks_value(self) -> Option<&'static str> {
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

/// Cached CPU-decoded RGBA8 source image (e.g. character sprite atlas or background PNG).
#[derive(Clone, Debug)]
pub struct DecodedRgbaImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Default)]
struct DecodedImageCache {
    entries: HashMap<PathBuf, DecodedRgbaImage>,
    lru: VecDeque<PathBuf>,
}

impl DecodedImageCache {
    fn get_or_load(&mut self, path: &Path) -> Result<&DecodedRgbaImage, String> {
        self.get_or_load_with_capacity(path, MAX_CACHED_SOURCE_IMAGES)
    }

    fn get_or_load_with_capacity(
        &mut self,
        path: &Path,
        max_entries: usize,
    ) -> Result<&DecodedRgbaImage, String> {
        let key = path.to_path_buf();
        if self.entries.contains_key(&key) {
            if let Some(pos) = self.lru.iter().position(|p| p == &key) {
                self.lru.remove(pos);
            }
            self.lru.push_back(key.clone());
            return Ok(self.entries.get(&key).expect("cached image entry"));
        }

        let bytes = std::fs::read(path)
            .map_err(|err| format!("failed to read `{}`: {err}", path.display()))?;
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("png")
            .to_ascii_lowercase();
        let decoded = Image::from_buffer(
            &bytes,
            ImageType::Extension(&ext),
            CompressedImageFormats::NONE,
            true,
            ImageSampler::linear(),
            RenderAssetUsages::MAIN_WORLD,
        )
        .map_err(|err| format!("failed to decode `{}`: {err}", path.display()))?;

        let rgba_img = if decoded.texture_descriptor.format == TextureFormat::Rgba8UnormSrgb
            || decoded.texture_descriptor.format == TextureFormat::Rgba8Unorm
        {
            decoded
        } else {
            decoded
                .convert(TextureFormat::Rgba8UnormSrgb)
                .ok_or_else(|| format!("unsupported image format in `{}`", path.display()))?
        };
        let width = rgba_img.width();
        let height = rgba_img.height();
        let rgba = rgba_img
            .data
            .ok_or_else(|| format!("decoded image `{}` has no CPU pixel data", path.display()))?;

        let cap = max_entries.max(MAX_CACHED_SOURCE_IMAGES);
        while self.lru.len() >= cap {
            if let Some(evict) = self.lru.pop_front() {
                self.entries.remove(&evict);
            }
        }
        self.lru.push_back(key.clone());
        self.entries.insert(
            key.clone(),
            DecodedRgbaImage {
                width,
                height,
                rgba,
            },
        );
        Ok(self.entries.get(&key).expect("newly inserted image entry"))
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.lru.clear();
    }
}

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

    catalog: Option<AuthoringPreviewCatalog>,
    catalog_root: Option<PathBuf>,
    auto_pose_checked_for: Option<String>,
    active_actor_kind: ActorKind,
    active_actor_doc: Option<CharacterDocument>,
    active_display_name: Option<String>,
    canvas_has_image: bool,
    live_bound_character: Option<String>,
    live_auto_fitted: bool,
    image_cache: DecodedImageCache,
    panning: bool,
    orbiting: bool,
    orbit_button: Option<PointerButton>,
    last_project_revision: u64,
    target_project_revision: u64,
    last_target_root: Option<PathBuf>,
    last_stage_size: Vec2,
    ui_dirty: bool,
    render_dirty: bool,
    lightbox_dirty: bool,
    copied_feedback_frames: u32,
    lightbox_copied_frames: u32,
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
            auto_pose_checked_for: None,
            active_actor_kind: ActorKind::Layered2d,
            active_actor_doc: None,
            active_display_name: None,
            canvas_has_image: false,
            live_bound_character: None,
            live_auto_fitted: false,
            image_cache: DecodedImageCache::default(),
            panning: false,
            orbiting: false,
            orbit_button: None,
            last_project_revision: u64::MAX,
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
        self.image_cache.clear();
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

    fn reset_live_view_state(&mut self) {
        self.paused = false;
        self.orbit_yaw = 0.0;
        self.orbit_pitch = 0.0;
        self.orbiting = false;
        self.orbit_button = None;
        self.live_bound_character = None;
        self.live_auto_fitted = false;
    }

    fn ensure_catalog(
        &mut self,
        asset_root: &Path,
        overlay: &hiraku_engine::VfsOverlay,
    ) -> Result<&AuthoringPreviewCatalog, String> {
        let needs_reload =
            self.catalog.is_none() || self.catalog_root.as_deref() != Some(asset_root);
        if needs_reload {
            let loaded = AuthoringPreviewCatalog::load_with_overlay(asset_root, overlay)?;
            self.catalog = Some(loaded);
            self.catalog_root = Some(asset_root.to_path_buf());
        }
        Ok(self.catalog.as_ref().expect("preview catalog loaded"))
    }
}

// ---------------------------------------------------------------------------
// Marker Components
// ---------------------------------------------------------------------------

#[derive(Component, Default, Clone, Copy)]
pub struct CharactersWorkspaceRoot;

#[derive(Component, Default, Clone, Copy)]
struct CharLeftScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct CharRosterScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct CharRosterBody;

#[derive(Component, Default, Clone, Copy)]
struct CharLeftBody;

#[derive(Component, Default, Clone, Copy)]
struct CharRosterSearchInput;

#[derive(Component, Default, Clone, Copy)]
struct CharPoseSearchInput;

#[derive(Component, Default, Clone, Copy)]
struct CharStageViewport;

#[derive(Component, Default, Clone, Copy)]
struct CharCanvasImage;

#[derive(Component, Default, Clone, Copy)]
struct CharEmptyLabel;

#[derive(Component, Default, Clone, Copy)]
struct CharMetaLabel;

#[derive(Component, Default, Clone, Copy)]
struct CharBackdropLabel;

#[derive(Component, Default, Clone, Copy)]
struct CharZoomLabel;

#[derive(Component, Default, Clone, Copy)]
struct CharAnimControlsRow;

#[derive(Component, Default, Clone, Copy)]
struct CharPlayPauseIcon;

#[derive(Component, Default, Clone, Copy)]
pub(crate) struct CharLayersScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct CharLayersBody;

#[derive(Component, Default, Clone, Copy)]
struct CharLayersHeaderLabel;

#[derive(Component, Default, Clone, Copy)]
struct CharSnippetLabel;

#[derive(Component, Default, Clone, Copy)]
struct CharSnippetDrawerToggle;

#[derive(Component, Default, Clone, Copy)]
struct CharSnippetChevron;

#[derive(Component, Default, Clone, Copy)]
struct CharSnippetCollapsibleBox;

#[derive(Component, Default, Clone, Copy)]
struct CharCopyBtnLabel;

#[derive(Component, Default, Clone, Copy)]
struct CharOptShowLabel;

#[derive(Component, Default, Clone, Copy)]
struct CharOptAtLabel;

#[derive(Component, Default, Clone, Copy)]
struct CharOptScaleLabel;

#[derive(Component, Clone)]
struct SelectCharacterChip(String);

#[derive(Component, Clone)]
struct SelectPoseCategoryChip(String);

#[derive(Component, Clone)]
struct TogglePoseChip(String);

#[derive(Component, Clone)]
struct SelectMotionChip(String);

#[derive(Component, Clone)]
struct RemovePoseAtIndex(usize);

// Compact Texture Lightbox markers
#[derive(Component, Default, Clone, Copy)]
pub struct TexturePreviewLightbox;

#[derive(Component, Default, Clone, Copy)]
struct LightboxTitleLabel;

#[derive(Component, Default, Clone, Copy)]
struct LightboxMetaLabel;

#[derive(Component, Default, Clone, Copy)]
struct LightboxImageNode;

#[derive(Component, Default, Clone, Copy)]
struct LightboxEmptyLabel;

#[derive(Component, Default, Clone, Copy)]
struct LightboxSnippetLabel;

#[derive(Component, Default, Clone, Copy)]
struct LightboxCopyBtnLabel;

pub struct CharacterPreviewPlugin;

impl Plugin for CharacterPreviewPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<PreviewRequest>()
            .init_resource::<CharacterPreviewState>()
            .init_resource::<CharacterPreviewTarget>()
            .init_resource::<VideoCharacterPreviewOutput>()
            .init_resource::<GltfCharacterPreviewOutput>()
            .configure_sets(
                Update,
                (
                    CharacterPreviewSet::SyncTarget,
                    CharacterPreviewSet::BackendRender,
                    CharacterPreviewSet::SyncCanvas,
                )
                    .chain(),
            )
            .add_systems(
                Update,
                (
                    consume_preview_requests,
                    handle_character_preview_file_dialog_results,
                    handle_preview_shortcuts,
                    handle_preview_pan_zoom_and_scroll,
                    sync_characters_workspace_ui,
                    sync_character_preview_target,
                )
                    .chain()
                    .in_set(CharacterPreviewSet::SyncTarget),
            )
            .add_systems(
                Update,
                (
                    sync_live_character_preview_canvas,
                    animate_character_canvas_transform,
                    sync_texture_lightbox_ui,
                )
                    .chain()
                    .in_set(CharacterPreviewSet::SyncCanvas),
            )
            .add_plugins((VideoCharacterPreviewPlugin, GltfCharacterPreviewPlugin));
        crate::ui::character_composer::register_character_composer(app);
    }
}

// ---------------------------------------------------------------------------
// Full-Window Characters Workspace Tab Scene
// ---------------------------------------------------------------------------

pub fn characters_workspace_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            min_height: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Stretch,
            column_gap: px(6),
            overflow: Overflow::clip(),
        }
        CharactersWorkspaceRoot
        BackgroundColor({colors::WORKSPACE_BG})
        Children [
            // =================================================================
            // Left Pane: Character Roster (+ Import) & Expression / Pose Editor
            // =================================================================
            Node {
                width: px(330),
                flex_shrink: 0.0,
                height: percent(100),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::PANEL_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    width: percent(100),
                    height: px(34),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(10)),
                    border: UiRect::bottom(px(1)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                    }
                    Children [
                        @{icons::icon(Icon::User, 13.5, colors::GRAPH_NODE_SELECTED_BORDER)}
                        --
                        Text("Characters & Poses")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                    Children [
                        @crate::ui::character_composer::char_new_button_scene()
                        --
                        @FeathersToolButton {
                            @caption: bsn_list! {
                                @{icons::button_icon(Icon::Plus, 12.5)}
                                --
                                Node { margin: UiRect::left(px(4)) }
                                @caption("Import")
                            },
                            @variant: ButtonVariant::Normal,
                        }
                        Tooltip("Import .char.hson character bundle")
                        on(on_import_character_clicked)
                    ]
                ]
                --
                @crate::ui::character_composer::char_new_bar_scene()
                --
                // Persistent Roster & Pose search filter bar (kept outside rebuilt scroll body
                // so typing never loses focus).
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                    padding: UiRect::axes(px(8), px(6)),
                    border: UiRect::bottom(px(1)),
                }
                BackgroundColor({colors::TOOLBAR_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_width: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                    Children [
                        Text("Char")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        --
                        @FeathersTextInputContainer
                        Node {
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_width: px(0),
                            min_height: px(22),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            @FeathersTextInput
                            CharRosterSearchInput
                            InheritableFont {
                                font: fonts::MONO,
                                font_size: size::COMPACT_FONT,
                            }
                            on(on_roster_search_changed)
                        ]
                    ]
                    --
                    Node {
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_width: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                    Children [
                        Text("Pose")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        --
                        @FeathersTextInputContainer
                        Node {
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_width: px(0),
                            min_height: px(22),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            @FeathersTextInput
                            CharPoseSearchInput
                            InheritableFont {
                                font: fonts::MONO,
                                font_size: size::COMPACT_FONT,
                            }
                            on(on_pose_search_changed)
                        ]
                    ]
                ]
                --
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow {
                        x: OverflowAxis::Clip,
                        y: OverflowAxis::Scroll,
                    },
                    padding: UiRect::all(px(10)),
                }
                CharLeftScrollArea
                ScrollPosition::default()
                Pickable::default()
                Children [
                    Node {
                        width: percent(100),
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(10),
                    }
                    CharLeftBody
                ]
            ]
            --
            // =================================================================
            // Center Pane: Large Interactive Standing-Art Canvas
            // =================================================================
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(300),
                height: percent(100),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::PANEL_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                // Canvas top bar: character metadata + backdrop/zoom/reload controls
                Node {
                    width: percent(100),
                    height: px(34),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(10)),
                    column_gap: px(8),
                    border: UiRect::bottom(px(1)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(7),
                        overflow: Overflow::clip(),
                    }
                    Children [
                        @{icons::icon(Icon::Sparkles, 13.5, colors::GRAPH_NODE_SELECTED_BORDER)}
                        --
                        Text("Standing-Art Canvas")
                        CharMetaLabel
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        flex_shrink: 0.0,
                    }
                    Children [
                        Node {
                            display: Display::None,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(4),
                        }
                        CharAnimControlsRow
                        Children [
                            @FeathersToolButton {
                                @caption: bsn! {
                                    @{icons::button_icon(Icon::Pause, 12.5)}
                                    CharPlayPauseIcon
                                },
                                @variant: ButtonVariant::Plain,
                            }
                            Tooltip("Play / Pause Character Animation")
                            on(on_toggle_preview_paused)
                            --
                            @FeathersToolButton {
                                @caption: bsn! { @{icons::button_icon(Icon::RotateCcw, 12.5)} },
                                @variant: ButtonVariant::Plain,
                            }
                            Tooltip("Replay Active Motion from Start")
                            on(on_replay_preview_motion)
                        ]
                        --
                        @FeathersToolButton {
                            @caption: bsn_list! {
                                @{icons::button_icon(Icon::LayoutGrid, 12.5)}
                                --
                                Node { margin: UiRect::left(px(4)) }
                                @caption("Checker")
                                CharBackdropLabel
                            },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Cycle Backdrop (Checker / Dark / Light)")
                        on(on_cycle_backdrop)
                        --
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ZoomOut, 12.5)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Zoom Out")
                        on(on_zoom_out)
                        --
                        @FeathersToolButton {
                            @caption: bsn! {
                                @caption("Fit")
                                CharZoomLabel
                            },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Reset View (Fit, Pan & 3D Orbit)")
                        on(on_zoom_fit)
                        --
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ZoomIn, 12.5)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Zoom In")
                        on(on_zoom_in)
                        --
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::RefreshCw, 12.5)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Reload Character Assets from Disk")
                        on(on_reload_catalog)
                        --
                        @FeathersToolButton {
                            @caption: bsn! {
                                @{icons::button_icon(Icon::ExternalLink, 12.5)}
                                DetachPanelIcon(DetachablePanel::Characters)
                            },
                            @variant: ButtonVariant::Plain,
                        }
                        DetachPanelButton(DetachablePanel::Characters)
                        Tooltip("Pop Out to Separate OS Window")
                        on(on_toggle_detach_panel_clicked)
                    ]
                ]
                --
                // Interactive pan/zoom canvas stage
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    overflow: Overflow::clip(),
                    padding: UiRect::all(px(14)),
                }
                CharStageViewport
                BackgroundColor({colors::WORKSPACE_BG})
                EntityCursor::System(SystemCursorIcon::Grab)
                Pickable::default()
                on(on_stage_pan_press)
                Children [
                    Node {
                        position_type: PositionType::Relative,
                        left: px(0),
                        top: px(0),
                        width: px(0),
                        height: px(0),
                        flex_shrink: 0.0,
                        display: Display::None,
                    }
                    ImageNode::default()
                    CharCanvasImage
                    Pickable::IGNORE
                    --
                    Text("No characters in project. Click + New to compose one or + Import for a .char.hson bundle.")
                    CharEmptyLabel
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            ]
            --
            // =================================================================
            // Right Pane: Resolved Active Layers Inspector & HKS Chain Builder
            // =================================================================
            Node {
                width: px(340),
                flex_shrink: 0.0,
                height: percent(100),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::PANEL_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                // Right pane header: Layers readout title + Layers | Compose mode switcher
                Node {
                    width: percent(100),
                    height: px(34),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(10)),
                    column_gap: px(6),
                    border: UiRect::bottom(px(1)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                        min_width: px(0),
                        overflow: Overflow::clip(),
                    }
                    Pickable::IGNORE
                    Children [
                        @{icons::icon(Icon::Layers, 13.5, colors::CALL_CYAN)}
                        --
                        Text("Layers (0)")
                        CharLayersHeaderLabel
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        TextLayout { linebreak: LineBreak::NoWrap }
                        Pickable::IGNORE
                    ]
                    --
                    @crate::ui::character_composer::char_right_mode_tabs_scene()
                ]
                --
                @crate::ui::character_composer::char_composer_panel_scene()
                --
                // Scrollable resolved layer stack
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow {
                        x: OverflowAxis::Clip,
                        y: OverflowAxis::Scroll,
                    },
                    padding: UiRect::all(px(8)),
                }
                CharLayersScrollArea
                ScrollPosition::default()
                Pickable::default()
                Children [
                    Node {
                        width: percent(100),
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(5),
                    }
                    CharLayersBody
                ]
                --
                // Collapsible HKS Fluent Chain Builder (collapsed by default so visual pose editing
                // stays clutter-free while keeping one-click Insert always visible).
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(px(10)),
                    row_gap: px(8),
                    border: UiRect::top(px(1)),
                }
                BackgroundColor({colors::TOOLBAR_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    // Always-visible compact header: toggle HKS snippet drawer + one-click Insert
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        column_gap: px(6),
                    }
                    Children [
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(5),
                            padding: UiRect::axes(px(4), px(3)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        CharSnippetDrawerToggle
                        Tooltip("Toggle HKS Snippet")
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_toggle_char_snippet_drawer)
                        Children [
                            Text({String::from(Icon::ChevronRight.unicode())})
                            TextFont {
                                font: FontSourceTemplate::Handle(icons::LUCIDE_FONT),
                                font_size: FontSize::Px(12.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                            icons::LucideIconGlyph
                            CharSnippetChevron
                            Pickable::IGNORE
                            --
                            Text("HKS Snippet")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                            Pickable::IGNORE
                        ]
                        --
                        @FeathersButton {
                            @caption: bsn_list! {
                                @{icons::button_icon(Icon::Plus, 12.5)}
                                --
                                Node { margin: UiRect::left(px(5)) }
                                @caption("Insert to Script")
                            },
                            @variant: ButtonVariant::Primary,
                        }
                        Tooltip("Insert into Script")
                        on(on_insert_char_snippet)
                    ]
                    --
                    // Collapsible body (hidden by default)
                    Node {
                        width: percent(100),
                        display: Display::None,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(7),
                    }
                    CharSnippetCollapsibleBox
                    Children [
                        // Chain modifier toggles (.show, .at, .scale)
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            flex_wrap: FlexWrap::Wrap,
                            column_gap: px(5),
                            row_gap: px(5),
                        }
                        Children [
                            @FeathersToolButton {
                                @caption: bsn! {
                                    @caption(".show(): On")
                                    CharOptShowLabel
                                },
                                @variant: ButtonVariant::Normal,
                            }
                            Tooltip("Toggle appending .show() to the HKS snippet")
                            on(on_toggle_opt_show)
                            --
                            @FeathersToolButton {
                                @caption: bsn! {
                                    @caption("At: Off")
                                    CharOptAtLabel
                                },
                                @variant: ButtonVariant::Normal,
                            }
                            Tooltip("Cycle .at(...) placement preset")
                            on(on_cycle_opt_at)
                            --
                            @FeathersToolButton {
                                @caption: bsn! {
                                    @caption("Scale: Off")
                                    CharOptScaleLabel
                                },
                                @variant: ButtonVariant::Normal,
                            }
                            Tooltip("Cycle .scale(...) preset")
                            on(on_cycle_opt_scale)
                        ]
                        --
                        // Monospace HKS readout
                        Node {
                            width: percent(100),
                            padding: UiRect::axes(px(8), px(7)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                            overflow: Overflow::clip(),
                        }
                        BackgroundColor({colors::WORKSPACE_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            Text("// Select a character to build HKS")
                            CharSnippetLabel
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::CALL_CYAN})
                            TextLayout::new(Justify::Left, LineBreak::AnyCharacter)
                        ]
                        --
                        // Copy action
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::FlexEnd,
                        }
                        Children [
                            @FeathersButton {
                                @caption: bsn_list! {
                                    @{icons::button_icon(Icon::Copy, 12.5)}
                                    --
                                    Node { margin: UiRect::left(px(5)) }
                                    @caption("Copy HKS")
                                    CharCopyBtnLabel
                                },
                                @variant: ButtonVariant::Normal,
                            }
                            Tooltip("Copy HKS snippet to clipboard")
                            on(on_copy_char_snippet)
                        ]
                    ]
                ]
            ]
        ]
    }
}

// ---------------------------------------------------------------------------
// Compact Texture Preview Lightbox Scene (for PreviewRequest::Texture)
// ---------------------------------------------------------------------------

pub fn texture_preview_lightbox_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            width: percent(100),
            height: percent(100),
            display: Display::None,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
        }
        ZIndex(95)
        TexturePreviewLightbox
        BackgroundColor({Color::srgba(0.03, 0.035, 0.045, 0.68)})
        Pickable::default()
        on(on_lightbox_backdrop_press)
        Children [
            Node {
                width: px(LIGHTBOX_W),
                height: px(LIGHTBOX_H),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::PANEL_BG})
            BorderColor::all(colors::ROW_SELECTED_BORDER.with_alpha(0.75))
            Pickable::default()
            on(on_absorb_press)
            Children [
                // Header
                Node {
                    width: percent(100),
                    height: px(34),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(10)),
                    border: UiRect::bottom(px(1)),
                    border_radius: BorderRadius::top(px(7)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(7),
                    }
                    Children [
                        @{icons::icon(Icon::Image, 13.5, colors::PAUSE_AMBER)}
                        --
                        Text("Texture Preview")
                        LightboxTitleLabel
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                    Children [
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::LayoutGrid, 12.5)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Cycle Backdrop (Checker / Dark / Light)")
                        on(on_cycle_backdrop)
                        --
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::X, 13.5)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Close Texture Preview (Esc)")
                        on(on_close_lightbox)
                    ]
                ]
                --
                // Image stage
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    padding: UiRect::all(px(10)),
                    overflow: Overflow::clip(),
                }
                BackgroundColor({colors::WORKSPACE_BG})
                Children [
                    Node {
                        width: px(0),
                        height: px(0),
                        display: Display::None,
                    }
                    ImageNode::default()
                    LightboxImageNode
                    Pickable::IGNORE
                    --
                    Text("Loading texture...")
                    LightboxEmptyLabel
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
                --
                // Footer with path/dimensions + Copy/Insert HKS
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(px(10)),
                    row_gap: px(6),
                    border: UiRect::top(px(1)),
                }
                BackgroundColor({colors::TOOLBAR_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Text("")
                    LightboxMetaLabel
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    --
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        column_gap: px(8),
                    }
                    Children [
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0),
                            padding: UiRect::axes(px(8), px(5)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                            overflow: Overflow::clip(),
                        }
                        BackgroundColor({colors::WORKSPACE_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            Text("")
                            LightboxSnippetLabel
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::CALL_CYAN})
                        ]
                        --
                        @FeathersButton {
                            @caption: bsn_list! {
                                @{icons::button_icon(Icon::Copy, 12.5)}
                                --
                                Node { margin: UiRect::left(px(5)) }
                                @caption("Copy HKS")
                                LightboxCopyBtnLabel
                            },
                            @variant: ButtonVariant::Normal,
                        }
                        on(on_copy_lightbox_snippet)
                        --
                        @FeathersButton {
                            @caption: bsn_list! {
                                @{icons::button_icon(Icon::Plus, 12.5)}
                                --
                                Node { margin: UiRect::left(px(5)) }
                                @caption("Insert")
                            },
                            @variant: ButtonVariant::Primary,
                        }
                        on(on_insert_lightbox_snippet)
                    ]
                ]
            ]
        ]
    }
}

// ---------------------------------------------------------------------------
// Observers
// ---------------------------------------------------------------------------

fn on_absorb_press(mut press: On<PointerPress>) {
    press.propagate(false);
}

fn on_lightbox_backdrop_press(
    mut press: On<PointerPress>,
    mut state: ResMut<CharacterPreviewState>,
) {
    press.propagate(false);
    if press.button == PointerButton::Primary {
        state.texture_lightbox_open = false;
        state.lightbox_dirty = true;
    }
}

fn on_close_lightbox(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.texture_lightbox_open = false;
    state.lightbox_dirty = true;
}

fn on_stage_pan_press(
    mut press: On<PointerPress>,
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<CharacterPreviewState>,
) {
    let shift_held = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
    if state.active_actor_kind == ActorKind::Gltf
        && (press.button == PointerButton::Secondary
            || (press.button == PointerButton::Primary && shift_held))
    {
        state.orbiting = true;
        state.orbit_button = Some(press.button);
        state.panning = false;
        press.propagate(false);
        return;
    }
    if press.button != PointerButton::Primary {
        return;
    }
    state.panning = true;
    state.orbiting = false;
    state.orbit_button = None;
    press.propagate(false);
}

fn on_toggle_preview_paused(
    _: On<Activate>,
    mut state: ResMut<CharacterPreviewState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    state.paused = !state.paused;
    state.ui_dirty = true;
    redraw.write(RequestRedraw);
}

fn on_replay_preview_motion(
    _: On<Activate>,
    mut state: ResMut<CharacterPreviewState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    state.request_replay();
    redraw.write(RequestRedraw);
}

fn on_cycle_backdrop(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.backdrop = state.backdrop.next();
    state.ui_dirty = true;
    state.render_dirty = true;
    if state.texture_lightbox_open {
        state.lightbox_dirty = true;
    }
}

fn on_reload_catalog(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.invalidate_catalog();
}

fn clamp_preview_pan(pan: Vec2, zoom: f32) -> Vec2 {
    let limit = 1200.0 * zoom.max(1.0);
    pan.clamp(Vec2::splat(-limit), Vec2::splat(limit))
}

fn apply_cursor_anchored_zoom(
    target_zoom: f32,
    target_pan: Vec2,
    anchor: Vec2,
    factor: f32,
) -> (f32, Vec2) {
    let old_z = target_zoom.clamp(CHAR_MIN_ZOOM, CHAR_MAX_ZOOM);
    let new_z = (old_z * factor).clamp(CHAR_MIN_ZOOM, CHAR_MAX_ZOOM);
    let ratio = new_z / old_z;
    let new_pan = clamp_preview_pan(anchor - (anchor - target_pan) * ratio, new_z);
    (new_z, new_pan)
}

fn step_coupled_preview_zoom(
    zoom: f32,
    target_zoom: f32,
    pan: Vec2,
    target_pan: Vec2,
    dt: f32,
) -> (f32, Vec2, bool) {
    let t = 1.0 - (-18.0 * dt.clamp(0.0, 0.1)).exp();
    let old_z = zoom.max(CHAR_MIN_ZOOM);
    let dz_rem = target_zoom - old_z;
    let dp_rem = target_pan - pan;
    if dz_rem.abs() < 0.0005 && dp_rem.length() < 0.2 {
        return (target_zoom, target_pan, false);
    }
    let next_z = if dz_rem.abs() < 0.0005 {
        target_zoom
    } else {
        old_z + dz_rem * t
    };
    let next_pan = if dz_rem.abs() > 1e-4 {
        // Couple pan progress strictly to zoom progress so the image point under the
        // cursor stays locked with zero drift across every intermediate frame.
        let alpha = ((next_z - old_z) / dz_rem).clamp(0.0, 1.0);
        pan.lerp(target_pan, alpha)
    } else if dp_rem.length() < 0.2 {
        target_pan
    } else {
        pan + dp_rem * t
    };
    (next_z, next_pan, true)
}

fn on_zoom_out(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.fit_to_stage = false;
    state.pending_fit_on_settle = false;
    let (nz, np) = apply_cursor_anchored_zoom(state.target_zoom, state.target_pan, Vec2::ZERO, 1.0 / 1.25);
    state.target_zoom = nz;
    state.target_pan = np;
    state.canvas_transform_dirty = true;
}

fn on_zoom_in(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.fit_to_stage = false;
    state.pending_fit_on_settle = false;
    let (nz, np) = apply_cursor_anchored_zoom(state.target_zoom, state.target_pan, Vec2::ZERO, 1.25);
    state.target_zoom = nz;
    state.target_pan = np;
    state.canvas_transform_dirty = true;
}

fn on_zoom_fit(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.fit_to_stage = false;
    state.pending_fit_on_settle = true;
    state.target_zoom = 1.0;
    state.target_pan = Vec2::ZERO;
    state.orbit_yaw = 0.0;
    state.orbit_pitch = 0.0;
    state.orbiting = false;
    state.orbit_button = None;
    state.canvas_transform_dirty = true;
}

fn on_reset_poses(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    if !state.selected_poses.is_empty() {
        state.selected_poses.clear();
        state.ui_dirty = true;
        state.render_dirty = true;
    }
}

fn on_save_stack_as_expr_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<CharacterPreviewState>,
    mut composer: ResMut<crate::ui::character_composer::CharacterComposerState>,
) {
    composer.save_pose_stack_as_expression(&mut project, &mut state);
}

fn on_roster_search_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q: Query<&EditableText, With<CharRosterSearchInput>>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if focus.get() != Some(change.event_target()) {
        return;
    }
    if let Ok(ed) = q.get(change.event_target()) {
        let next = ed.value().to_string();
        if state.roster_search != next {
            state.roster_search = next;
            state.roster_scroll_y = 0.0;
            state.ui_dirty = true;
        }
    }
}

fn on_pose_search_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q: Query<&EditableText, With<CharPoseSearchInput>>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if focus.get() != Some(change.event_target()) {
        return;
    }
    if let Ok(ed) = q.get(change.event_target()) {
        let next = ed.value().to_string();
        if state.pose_search != next {
            state.pose_search = next;
            state.ui_dirty = true;
        }
    }
}

fn on_toggle_opt_show(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.chain_options.include_show = !state.chain_options.include_show;
    state.ui_dirty = true;
}

fn on_cycle_opt_at(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.chain_options.placement = state.chain_options.placement.next();
    state.ui_dirty = true;
}

fn on_cycle_opt_scale(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.chain_options.scale = state.chain_options.scale.next();
    state.ui_dirty = true;
}

fn on_import_character_clicked(
    _: On<Activate>,
    mut composer: ResMut<CharacterComposerState>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    composer.pending_dialog = None;
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Character (.char.hson or .psd)".to_string(),
        mode: FileDialogMode::OpenFiles,
        initial_dir: None,
        filters: vec![FileDialogFilter::new(
            "Hiraku Character (.char.hson, .psd)",
            &["char.hson", "psd"],
        )],
        purpose: FileDialogPurpose::CharacterPreviewImport,
    });
}

fn handle_character_preview_file_dialog_results(
    mut results: MessageReader<FileDialogResult>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    for res in results.read() {
        if res.purpose != FileDialogPurpose::CharacterPreviewImport {
            continue;
        }
        let pending = composer.pending_dialog.take();
        if let Some(action) = pending {
            let char_slug = composer
                .doc
                .as_ref()
                .map(|d| d.name.clone())
                .or_else(|| state.selected_character.clone());
            for file in &res.paths {
                match action {
                    ComposerDialogAction::ImportGltfModel => {
                        match import_gltf_model(&project.root, file, None) {
                            Ok(report) => {
                                let rel = report
                                    .asset_ids
                                    .first()
                                    .cloned()
                                    .or_else(|| report.written_files.first().cloned());
                                refresh_project_after_import(&mut project, &report);
                                if let Some(rel_path) = rel {
                                    composer.apply_imported_gltf_model(
                                        &mut project,
                                        &mut state,
                                        rel_path,
                                    );
                                }
                            }
                            Err(err) => {
                                project.log_error(format!("3D glTF model import failed: {err}"));
                            }
                        }
                    }
                    ComposerDialogAction::ImportVideoMotionClip
                    | ComposerDialogAction::ImportTransitionVideoClip => {
                        match import_character_video_clip(
                            &project.root,
                            file,
                            char_slug.as_deref(),
                        ) {
                            Ok(report) => {
                                let rel = report
                                    .asset_ids
                                    .first()
                                    .cloned()
                                    .or_else(|| report.written_files.first().cloned());
                                refresh_project_after_import(&mut project, &report);
                                if let Some(rel_path) = rel {
                                    composer.apply_imported_video_clip(
                                        rel_path,
                                        action == ComposerDialogAction::ImportTransitionVideoClip,
                                    );
                                }
                            }
                            Err(err) => {
                                project.log_error(format!("Video clip import failed: {err}"));
                            }
                        }
                    }
                }
            }
            continue;
        }

        let mut imported_last: Option<String> = None;
        for file in &res.paths {
            let import_res = if file
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("psd"))
            {
                crate::model::import_psd(&project.root, file, true)
            } else {
                import_character_bundle(&project.root, file)
            };
            match import_res {
                Ok(report) => {
                    if let Some(id) = report.asset_ids.first().cloned() {
                        imported_last = Some(id);
                    }
                    refresh_project_after_import(&mut project, &report);
                }
                Err(err) => {
                    project.log_error(format!("Character import failed: {err}"));
                }
            }
        }
        state.invalidate_catalog();
        if let Some(id) = imported_last {
            state.selected_character = Some(id);
            state.selected_poses.clear();
            state.selected_motion = None;
            state.auto_pose_checked_for = None;
            state.selected_pose_category = "All".to_string();
            state.reset_live_view_state();
        }
    }
}

fn on_select_character_press(
    mut press: On<PointerPress>,
    chips: Query<&SelectCharacterChip>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = chips.get(press.event_target()) {
        if state.selected_character.as_deref() != Some(chip.0.as_str()) {
            state.selected_character = Some(chip.0.clone());
            state.selected_poses.clear();
            state.selected_motion = None;
            state.auto_pose_checked_for = None;
            state.selected_pose_category = "All".to_string();
            state.pan = Vec2::ZERO;
            state.target_pan = Vec2::ZERO;
            state.fit_to_stage = true;
            state.pending_fit_on_settle = false;
            state.zoom = 1.0;
            state.target_zoom = 1.0;
            state.reset_live_view_state();
            state.canvas_transform_dirty = true;
            state.ui_dirty = true;
            state.render_dirty = true;
        }
        press.propagate(false);
    }
}

fn on_select_motion_press(
    mut press: On<PointerPress>,
    chips: Query<&SelectMotionChip>,
    composer: Res<CharacterComposerState>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = chips.get(press.event_target()) {
        if state.selected_motion.as_deref() == Some(chip.0.as_str()) {
            let active_doc = if composer.loaded_char_id == state.selected_character {
                composer.doc.as_ref().or(state.active_actor_doc.as_ref())
            } else {
                state.active_actor_doc.as_ref()
            };
            let is_one_shot = active_doc
                .and_then(|d| d.motions.get(&chip.0))
                .is_some_and(|m| !m.looped);
            if is_one_shot {
                state.request_replay();
            } else {
                state.selected_motion = None;
            }
        } else {
            state.selected_motion = Some(chip.0.clone());
            state.paused = false;
        }
        state.ui_dirty = true;
        state.render_dirty = true;
        press.propagate(false);
    }
}

fn on_select_category_press(
    mut press: On<PointerPress>,
    chips: Query<&SelectPoseCategoryChip>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = chips.get(press.event_target()) {
        if state.selected_pose_category != chip.0 {
            state.selected_pose_category = chip.0.clone();
            state.ui_dirty = true;
        }
        press.propagate(false);
    }
}

fn on_toggle_pose_press(
    mut press: On<PointerPress>,
    chips: Query<&TogglePoseChip>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = chips.get(press.event_target()) {
        if let Some(pos) = state.selected_poses.iter().position(|p| p == &chip.0) {
            state.selected_poses.remove(pos);
        } else {
            state.selected_poses.push(chip.0.clone());
        }
        state.ui_dirty = true;
        state.render_dirty = true;
        press.propagate(false);
    }
}

fn on_remove_pose_chip_press(
    mut press: On<PointerPress>,
    chips: Query<&RemovePoseAtIndex>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = chips.get(press.event_target())
        && chip.0 < state.selected_poses.len()
    {
        state.selected_poses.remove(chip.0);
        state.ui_dirty = true;
        state.render_dirty = true;
        press.propagate(false);
    }
}

fn copy_snippet_to_clipboard(
    snippet: &str,
    project: &mut EditorProject,
    clipboard: Option<&mut Clipboard>,
) -> bool {
    let trimmed = snippet.trim();
    if trimmed.is_empty() || trimmed.starts_with("//") {
        project.log_warn("Nothing to copy from preview");
        return false;
    }
    if let Some(cb) = clipboard {
        match cb.set_text(trimmed.to_string()) {
            Ok(()) => {
                project.log_info(format!("Copied HKS snippet: {trimmed}"));
                return true;
            }
            Err(err) => {
                project.log_warn(format!("Failed to copy HKS snippet to clipboard: {err}"));
            }
        }
    } else {
        project.log_warn("Clipboard resource unavailable in this environment");
    }
    false
}

fn insert_snippet_into_active_script(snippet: &str, project: &mut EditorProject) {
    let trimmed = snippet.trim();
    if trimmed.is_empty() || trimmed.starts_with("//") {
        project.log_warn("Select a character or texture before inserting into script");
        return;
    }
    let Some(path) = project.active_tab.clone() else {
        project.log_warn("Open a script tab in the Story workspace before inserting a snippet");
        return;
    };
    let sel = project.selected_command;
    let next_source = {
        let Some(doc) = project.documents.get(&path) else {
            return;
        };
        let after = sel.and_then(|i| doc.commands.get(i));
        insert_raw_snippet_after(&doc.source, after, trimmed)
    };
    project.replace_active_source(next_source);
    let next_sel = project.documents.get(&path).and_then(|doc| {
        let idx = sel
            .map(|i| (i + 1).min(doc.commands.len().saturating_sub(1)))
            .unwrap_or_else(|| doc.commands.len().saturating_sub(1));
        (!doc.commands.is_empty()).then_some(idx)
    });
    if next_sel.is_some() {
        project.select_command(next_sel);
    }
    project.log_info(format!("Inserted `{trimmed}` into {path}"));
}

fn on_toggle_char_snippet_drawer(
    mut press: On<PointerPress>,
    mut state: ResMut<CharacterPreviewState>,
    mut q_box: Query<&mut Node, With<CharSnippetCollapsibleBox>>,
    mut q_chev: Query<&mut Text, With<CharSnippetChevron>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.snippet_expanded = !state.snippet_expanded;
    if let Ok(mut style) = q_box.single_mut() {
        style.display = if state.snippet_expanded {
            Display::Flex
        } else {
            Display::None
        };
    }
    if let Ok(mut chev) = q_chev.single_mut() {
        chev.0 = String::from(if state.snippet_expanded {
            Icon::ChevronDown.unicode()
        } else {
            Icon::ChevronRight.unicode()
        });
    }
    redraw.write(RequestRedraw);
    press.propagate(false);
}

fn on_copy_char_snippet(
    _: On<Activate>,
    mut state: ResMut<CharacterPreviewState>,
    mut project: ResMut<EditorProject>,
    mut clipboard: Option<ResMut<Clipboard>>,
) {
    if copy_snippet_to_clipboard(&state.current_snippet, &mut project, clipboard.as_deref_mut()) {
        state.copied_feedback_frames = 90;
        state.ui_dirty = true;
    }
}

fn on_insert_char_snippet(
    _: On<Activate>,
    state: Res<CharacterPreviewState>,
    mut project: ResMut<EditorProject>,
) {
    insert_snippet_into_active_script(&state.current_snippet, &mut project);
}

fn on_copy_lightbox_snippet(
    _: On<Activate>,
    mut state: ResMut<CharacterPreviewState>,
    mut project: ResMut<EditorProject>,
    mut clipboard: Option<ResMut<Clipboard>>,
) {
    if copy_snippet_to_clipboard(&state.texture_snippet, &mut project, clipboard.as_deref_mut()) {
        state.lightbox_copied_frames = 90;
        state.lightbox_dirty = true;
    }
}

fn on_insert_lightbox_snippet(
    _: On<Activate>,
    state: Res<CharacterPreviewState>,
    mut project: ResMut<EditorProject>,
) {
    insert_snippet_into_active_script(&state.texture_snippet, &mut project);
}

// ---------------------------------------------------------------------------
// Systems
// ---------------------------------------------------------------------------

fn consume_preview_requests(
    mut requests: MessageReader<PreviewRequest>,
    mut workspace_tab: ResMut<WorkbenchWorkspaceTab>,
    multi_window: Res<MultiWindowManager>,
    mut state: ResMut<CharacterPreviewState>,
) {
    for req in requests.read() {
        match req {
            PreviewRequest::Toggle => {
                *workspace_tab = match *workspace_tab {
                    WorkbenchWorkspaceTab::Characters => WorkbenchWorkspaceTab::Story,
                    WorkbenchWorkspaceTab::Story
                    | WorkbenchWorkspaceTab::Ui
                    | WorkbenchWorkspaceTab::Script => WorkbenchWorkspaceTab::Characters,
                };
                if *workspace_tab == WorkbenchWorkspaceTab::Characters {
                    state.ui_dirty = true;
                    state.render_dirty = true;
                }
            }
            PreviewRequest::Character {
                character_id,
                poses,
            } => {
                if !multi_window.is_detached(DetachablePanel::Characters) {
                    *workspace_tab = WorkbenchWorkspaceTab::Characters;
                }
                state.texture_lightbox_open = false;
                state.selected_character = Some(character_id.clone());
                state.selected_poses = poses.clone();
                state.selected_motion = None;
                state.auto_pose_checked_for = Some(character_id.clone());
                state.selected_pose_category = "All".to_string();
                state.pan = Vec2::ZERO;
                state.target_pan = Vec2::ZERO;
                state.fit_to_stage = true;
                state.pending_fit_on_settle = false;
                state.zoom = 1.0;
                state.target_zoom = 1.0;
                state.reset_live_view_state();
                state.canvas_transform_dirty = true;
                state.ui_dirty = true;
                state.render_dirty = true;
            }
            PreviewRequest::Texture { texture_id } => {
                state.selected_texture = Some(texture_id.clone());
                state.texture_lightbox_open = true;
                state.lightbox_dirty = true;
            }
        }
    }
}

fn handle_preview_shortcuts(
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    editable: Query<(), Or<(With<EditableText>, With<crate::ui::script_editor::CodeEditorSurface>)>>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if !state.texture_lightbox_open {
        return;
    }
    if focus.get().is_some_and(|e| editable.contains(e)) {
        return;
    }
    if keys.just_pressed(KeyCode::Escape) {
        state.texture_lightbox_open = false;
        state.lightbox_dirty = true;
    }
}

#[derive(SystemParam)]
#[allow(clippy::type_complexity)]
struct CharPreviewScrollQueries<'w, 's> {
    roster_scroll: Query<
        'w,
        's,
        (Entity, &'static ComputedNode, &'static mut ScrollPosition),
        (
            With<CharRosterScrollArea>,
            Without<CharLeftScrollArea>,
            Without<CharLayersScrollArea>,
        ),
    >,
    roster_body: Query<
        'w,
        's,
        &'static ComputedNode,
        (
            With<CharRosterBody>,
            Without<CharRosterScrollArea>,
            Without<CharLeftScrollArea>,
            Without<CharLayersScrollArea>,
        ),
    >,
    left_scroll: Query<
        'w,
        's,
        (Entity, &'static ComputedNode, &'static mut ScrollPosition),
        (
            With<CharLeftScrollArea>,
            Without<CharRosterScrollArea>,
            Without<CharLayersScrollArea>,
        ),
    >,
    left_body: Query<
        'w,
        's,
        &'static ComputedNode,
        (
            With<CharLeftBody>,
            Without<CharRosterScrollArea>,
            Without<CharLeftScrollArea>,
            Without<CharLayersScrollArea>,
        ),
    >,
    layers_scroll: Query<
        'w,
        's,
        (Entity, &'static ComputedNode, &'static mut ScrollPosition),
        (
            With<CharLayersScrollArea>,
            Without<CharRosterScrollArea>,
            Without<CharLeftScrollArea>,
        ),
    >,
    layers_body: Query<
        'w,
        's,
        &'static ComputedNode,
        (
            With<CharLayersBody>,
            Without<CharRosterScrollArea>,
            Without<CharLayersScrollArea>,
            Without<CharLeftScrollArea>,
        ),
    >,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn handle_preview_pan_zoom_and_scroll(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    multi_window: Res<MultiWindowManager>,
    panel_win: PanelWindowQuery,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    mut motion: MessageReader<MouseMotion>,
    mut wheel: MessageReader<MouseWheel>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    mut state: ResMut<CharacterPreviewState>,
    mut q_stage: Query<(Entity, &ComputedNode, &UiGlobalTransform, &mut EntityCursor), With<CharStageViewport>>,
    mut scrolls: CharPreviewScrollQueries,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let mut mouse_delta = Vec2::ZERO;
    for ev in motion.read() {
        mouse_delta += ev.delta;
    }

    let chars_active = is_characters_preview_active(&view_mode, &workspace_tab, &multi_window);
    let orbit_button_held = match state.orbit_button {
        Some(PointerButton::Secondary) => mouse_buttons.pressed(MouseButton::Right),
        Some(PointerButton::Primary) => mouse_buttons.pressed(MouseButton::Left),
        _ => false,
    };
    if !chars_active || state.active_actor_kind != ActorKind::Gltf || !orbit_button_held {
        if state.orbiting {
            state.orbiting = false;
            state.orbit_button = None;
            if let Ok((_, _, _, mut cursor)) = q_stage.single_mut() {
                *cursor = EntityCursor::System(SystemCursorIcon::Grab);
            }
        }
    } else if state.orbiting {
        if let Ok((_, _, _, mut cursor)) = q_stage.single_mut() {
            *cursor = EntityCursor::System(SystemCursorIcon::Move);
        }
        if mouse_delta != Vec2::ZERO {
            let mut yaw = state.orbit_yaw - mouse_delta.x * ORBIT_SENSITIVITY;
            while yaw > std::f32::consts::PI {
                yaw -= std::f32::consts::TAU;
            }
            while yaw < -std::f32::consts::PI {
                yaw += std::f32::consts::TAU;
            }
            state.orbit_yaw = yaw;
            state.orbit_pitch = (state.orbit_pitch + mouse_delta.y * ORBIT_SENSITIVITY)
                .clamp(-MAX_ORBIT_PITCH, MAX_ORBIT_PITCH);
            state.canvas_transform_dirty = true;
            redraw.write(RequestRedraw);
        }
    }

    if !chars_active || state.orbiting || !mouse_buttons.pressed(MouseButton::Left) {
        if state.panning {
            state.panning = false;
            if !state.orbiting
                && let Ok((_, _, _, mut cursor)) = q_stage.single_mut()
            {
                *cursor = EntityCursor::System(SystemCursorIcon::Grab);
            }
        }
    } else if state.panning {
        if let Ok((_, _, _, mut cursor)) = q_stage.single_mut() {
            *cursor = EntityCursor::System(SystemCursorIcon::Grabbing);
        }
        if mouse_delta != Vec2::ZERO {
            state.fit_to_stage = false;
            state.pending_fit_on_settle = false;
            state.pan = clamp_preview_pan(state.pan + mouse_delta, state.zoom);
            state.target_pan = state.pan;
            state.canvas_transform_dirty = true;
            redraw.write(RequestRedraw);
        }
    }

    if !chars_active {
        wheel.clear();
        return;
    }

    let mut delta_y = 0.0f32;
    let mut zoom_factor = 1.0f32;
    let mut has_wheel = false;
    for ev in wheel.read() {
        has_wheel = true;
        match ev.unit {
            MouseScrollUnit::Line => {
                delta_y += ev.y * 28.0;
                zoom_factor *= 1.14_f32.powf(ev.y);
            }
            MouseScrollUnit::Pixel => {
                delta_y += ev.y;
                zoom_factor *= (ev.y * 0.0055).clamp(-0.6, 0.6).exp();
            }
        }
    }
    if !has_wheel || delta_y.abs() < f32::EPSILON {
        return;
    }

    let is_hovered = |target: Entity| {
        hover_map.values().any(|map| {
            map.keys()
                .any(|&ent| ent == target || parents.iter_ancestors(ent).any(|a| a == target))
        })
    };

    // Smooth cursor-anchored wheel zoom when hovering the center standing-art stage
    if let Ok((stage_entity, stage_computed, stage_tf, _)) = q_stage.single()
        && is_hovered(stage_entity)
    {
        let inv = stage_computed.inverse_scale_factor();
        let stage_center_logical = stage_tf.to_scale_angle_translation().2 * inv;
        let anchor = panel_win
            .cursor(DetachablePanel::Characters)
            .map(|c| c - stage_center_logical)
            .unwrap_or(Vec2::ZERO);
        if state.fit_to_stage {
            state.fit_to_stage = false;
            state.zoom = 1.0;
            state.target_zoom = 1.0;
        }
        state.pending_fit_on_settle = false;
        let (nz, np) =
            apply_cursor_anchored_zoom(state.target_zoom, state.target_pan, anchor, zoom_factor);
        state.target_zoom = nz;
        state.target_pan = np;
        state.canvas_transform_dirty = true;
        redraw.write(RequestRedraw);
        return;
    }

    // Scroll compact character roster box first when hovered
    if let Ok((scroll_entity, scroll_computed, mut scroll_pos)) = scrolls.roster_scroll.single_mut()
        && is_hovered(scroll_entity)
    {
        let viewport_h =
            (scroll_computed.size().y * scroll_computed.inverse_scale_factor() - 8.0).max(1.0);
        let content_h = scrolls
            .roster_body
            .single()
            .ok()
            .map(|b| b.size().y * b.inverse_scale_factor())
            .unwrap_or(0.0);
        let max_scroll = (content_h - viewport_h).max(0.0);
        if max_scroll > 0.5 {
            let next_y = (scroll_pos.y - delta_y).clamp(0.0, max_scroll);
            if (next_y - scroll_pos.y).abs() > 0.01 {
                scroll_pos.y = next_y;
                state.roster_scroll_y = next_y;
                redraw.write(RequestRedraw);
            }
            return;
        }
    }

    // Scroll left roster/pose pane
    if let Ok((scroll_entity, scroll_computed, mut scroll_pos)) = scrolls.left_scroll.single_mut()
        && is_hovered(scroll_entity)
    {
        let viewport_h =
            (scroll_computed.size().y * scroll_computed.inverse_scale_factor() - 20.0).max(1.0);
        let content_h = scrolls
            .left_body
            .single()
            .ok()
            .map(|b| b.size().y * b.inverse_scale_factor())
            .unwrap_or(0.0);
        let max_scroll = (content_h - viewport_h).max(0.0);
        let next_y = (scroll_pos.y - delta_y).clamp(0.0, max_scroll);
        if (next_y - scroll_pos.y).abs() > 0.01 {
            scroll_pos.y = next_y;
            redraw.write(RequestRedraw);
        }
        return;
    }

    // Scroll right resolved layers pane
    if let Ok((scroll_entity, scroll_computed, mut scroll_pos)) = scrolls.layers_scroll.single_mut()
        && is_hovered(scroll_entity)
    {
        let viewport_h =
            (scroll_computed.size().y * scroll_computed.inverse_scale_factor() - 16.0).max(1.0);
        let content_h = scrolls
            .layers_body
            .single()
            .ok()
            .map(|b| b.size().y * b.inverse_scale_factor())
            .unwrap_or(0.0);
        let max_scroll = (content_h - viewport_h).max(0.0);
        let next_y = (scroll_pos.y - delta_y).clamp(0.0, max_scroll);
        if (next_y - scroll_pos.y).abs() > 0.01 {
            scroll_pos.y = next_y;
            redraw.write(RequestRedraw);
        }
    }
}

#[derive(SystemParam)]
struct CharWorkspaceLabels<'w, 's> {
    meta: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharMetaLabel>,
            Without<CharEmptyLabel>,
            Without<CharBackdropLabel>,
            Without<CharZoomLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharSnippetLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptAtLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    backdrop: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharBackdropLabel>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
            Without<CharZoomLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharSnippetLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptAtLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    zoom: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharZoomLabel>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
            Without<CharBackdropLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharSnippetLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptAtLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    layers_hdr: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharLayersHeaderLabel>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
            Without<CharBackdropLabel>,
            Without<CharZoomLabel>,
            Without<CharSnippetLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptAtLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    snippet: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharSnippetLabel>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
            Without<CharBackdropLabel>,
            Without<CharZoomLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptAtLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    copy_lbl: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharCopyBtnLabel>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
            Without<CharBackdropLabel>,
            Without<CharZoomLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharSnippetLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptAtLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    opt_show: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharOptShowLabel>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
            Without<CharBackdropLabel>,
            Without<CharZoomLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharSnippetLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptAtLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    opt_at: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharOptAtLabel>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
            Without<CharBackdropLabel>,
            Without<CharZoomLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharSnippetLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    opt_scale: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharOptScaleLabel>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
            Without<CharBackdropLabel>,
            Without<CharZoomLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharSnippetLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptAtLabel>,
        ),
    >,
}

fn is_characters_preview_active(
    view_mode: &AppViewMode,
    workspace_tab: &WorkbenchWorkspaceTab,
    multi_window: &MultiWindowManager,
) -> bool {
    *view_mode == AppViewMode::Workbench
        && (*workspace_tab == WorkbenchWorkspaceTab::Characters
            || multi_window.is_detached(DetachablePanel::Characters))
}

const CHAR_STAGE_HORIZONTAL_CHROME: f32 = 696.0;
const CHAR_STAGE_MIN_OUTER_W: f32 = 298.0;
const CHAR_STAGE_DOCKED_VERTICAL_CHROME: f32 = 112.0;
const CHAR_STAGE_DETACHED_VERTICAL_CHROME: f32 = 86.0;
const CHAR_STAGE_MIN_OUTER_H: f32 = 188.0;
const CHAR_STAGE_PADDING_BOTH: f32 = 28.0;
const CHAR_STAGE_MIN_INNER: f32 = 160.0;
const CHAR_STAGE_DEFAULT_FALLBACK: Vec2 = Vec2::new(648.0, 648.0);

fn resolve_stage_viewport_dimensions(
    measured_outer: Option<Vec2>,
    fallback_window_size: Option<Vec2>,
    detached: bool,
) -> (Vec2, Vec2) {
    let stage_outer = measured_outer
        .filter(|sz| sz.x.is_finite() && sz.y.is_finite() && sz.x > 32.0 && sz.y > 32.0)
        .or_else(|| {
            let win = fallback_window_size?;
            if !win.x.is_finite() || !win.y.is_finite() || win.x <= 32.0 || win.y <= 32.0 {
                return None;
            }
            let vertical_chrome = if detached {
                CHAR_STAGE_DETACHED_VERTICAL_CHROME
            } else {
                CHAR_STAGE_DOCKED_VERTICAL_CHROME
            };
            Some(Vec2::new(
                (win.x - CHAR_STAGE_HORIZONTAL_CHROME).max(CHAR_STAGE_MIN_OUTER_W),
                (win.y - vertical_chrome).max(CHAR_STAGE_MIN_OUTER_H),
            ))
        })
        .unwrap_or(CHAR_STAGE_DEFAULT_FALLBACK);
    let stage_size = (stage_outer - Vec2::splat(CHAR_STAGE_PADDING_BOTH))
        .max(Vec2::splat(CHAR_STAGE_MIN_INNER));
    (stage_outer, stage_size)
}

fn measure_stage_viewport(
    q_stage_computed: &Query<&ComputedNode, With<CharStageViewport>>,
    panel_win: &PanelWindowQuery,
) -> (Vec2, Vec2) {
    let measured_outer = q_stage_computed.single().ok().map(|c| {
        let inv = c.inverse_scale_factor();
        c.size() * if inv.is_finite() && inv > 0.0 { inv } else { 1.0 }
    });
    let fallback_win = panel_win
        .window(DetachablePanel::Characters)
        .map(|w| Vec2::new(w.width(), w.height()));
    let detached = panel_win.multi.is_detached(DetachablePanel::Characters);
    resolve_stage_viewport_dimensions(measured_outer, fallback_win, detached)
}

fn apply_canvas_image_relative_layout(
    img_style: &mut Node,
    disp_w: f32,
    disp_h: f32,
    pan: Vec2,
) {
    let disp_w = if disp_w.is_finite() { disp_w.max(1.0) } else { 1.0 };
    let disp_h = if disp_h.is_finite() { disp_h.max(1.0) } else { 1.0 };
    let pan_x = if pan.x.is_finite() { pan.x.round() } else { 0.0 };
    let pan_y = if pan.y.is_finite() { pan.y.round() } else { 0.0 };
    img_style.position_type = PositionType::Relative;
    img_style.flex_shrink = 0.0;
    img_style.width = px(disp_w);
    img_style.height = px(disp_h);
    img_style.left = px(pan_x);
    img_style.top = px(pan_y);
}

fn format_zoom_reset_label(state: &CharacterPreviewState) -> String {
    let has_orbit = state.active_actor_kind == ActorKind::Gltf
        && (state.orbit_yaw.abs() > 0.01 || state.orbit_pitch.abs() > 0.01);
    if state.fit_to_stage && state.pan.length() < 0.5 {
        if has_orbit {
            "Reset".to_string()
        } else {
            "Fit".to_string()
        }
    } else {
        format!("{}%", (state.zoom * 100.0).round() as i32)
    }
}

fn resolve_live_preview_doc(
    state: &CharacterPreviewState,
    composer: &CharacterComposerState,
) -> Option<CharacterDocument> {
    let char_id = state.selected_character.as_deref()?;
    let mut doc = if composer.loaded_char_id.as_deref() == Some(char_id) {
        composer
            .doc
            .clone()
            .or_else(|| state.active_actor_doc.clone())
    } else {
        state.active_actor_doc.clone()
    }?;

    // Overlay live unsaved 3D camera edits while typing in the Composer before clicking Apply.
    if doc.kind == ActorKind::Gltf
        && composer.loaded_char_id.as_deref() == Some(char_id)
        && composer.right_mode == CharRightMode::Composer
    {
        if let Ok(v) = composer.gltf_cam_dist.trim().parse::<f32>()
            && v.is_finite()
        {
            doc.gltf.camera.distance = v.clamp(0.1, 100.0);
        }
        if let Ok(v) = composer.gltf_cam_fov.trim().parse::<f32>()
            && v.is_finite()
        {
            doc.gltf.camera.fov_deg = v.clamp(5.0, 120.0);
        }
        if let Ok(v) = composer.gltf_cam_look_x.trim().parse::<f32>()
            && v.is_finite()
        {
            doc.gltf.camera.look_at[0] = v.clamp(-100.0, 100.0);
        }
        if let Ok(v) = composer.gltf_cam_look_y.trim().parse::<f32>()
            && v.is_finite()
        {
            doc.gltf.camera.look_at[1] = v.clamp(-100.0, 100.0);
        }
        if let Ok(v) = composer.gltf_cam_look_z.trim().parse::<f32>()
            && v.is_finite()
        {
            doc.gltf.camera.look_at[2] = v.clamp(-100.0, 100.0);
        }
        if let Ok(v) = composer.gltf_cam_off_x.trim().parse::<f32>()
            && v.is_finite()
        {
            doc.gltf.camera.offset[0] = v.clamp(-2000.0, 2000.0);
        }
        if let Ok(v) = composer.gltf_cam_off_y.trim().parse::<f32>()
            && v.is_finite()
        {
            doc.gltf.camera.offset[1] = v.clamp(-2000.0, 2000.0);
        }
        if let Ok(v) = composer.gltf_cam_light.trim().parse::<f32>()
            && v.is_finite()
        {
            doc.gltf.camera.light_intensity = v.clamp(0.0, 20.0);
        }
    }
    Some(doc)
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn sync_characters_workspace_ui(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    panel_win: PanelWindowQuery,
    project: Res<EditorProject>,
    composer: Res<CharacterComposerState>,
    mut state: ResMut<CharacterPreviewState>,
    mut images: ResMut<Assets<Image>>,
    q_stage_computed: Query<&ComputedNode, With<CharStageViewport>>,
    mut q_img: Query<(&mut ImageNode, &mut Node), With<CharCanvasImage>>,
    mut q_empty: Query<
        (&mut Text, &mut Node),
        (
            With<CharEmptyLabel>,
            Without<CharCanvasImage>,
            Without<CharMetaLabel>,
            Without<CharBackdropLabel>,
            Without<CharZoomLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharSnippetLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptAtLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    mut labels: CharWorkspaceLabels,
    q_left_body: Query<Entity, (With<CharLeftBody>, Without<CharLayersBody>)>,
    q_layers_body: Query<Entity, (With<CharLayersBody>, Without<CharLeftBody>)>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if state.copied_feedback_frames > 0 {
        state.copied_feedback_frames -= 1;
        if state.copied_feedback_frames == 0 {
            state.ui_dirty = true;
        }
    }

    let root_changed = state.last_target_root.as_deref() != Some(project.root.as_path());
    if root_changed {
        state.last_target_root = Some(project.root.clone());
        state.last_project_revision = project.revision;
        state.invalidate_catalog();
        state.selected_character = None;
        state.selected_poses.clear();
        state.selected_motion = None;
        state.selected_texture = None;
        state.texture_lightbox_open = false;
        state.active_actor_doc = None;
        state.active_actor_kind = ActorKind::Layered2d;
        state.active_display_name = None;
        state.reset_live_view_state();
        if let Some(old) = state.composite_handle.take() {
            images.remove(&old);
        }
        state.composite_size = UVec2::ZERO;
        state.composite_source_size = UVec2::ZERO;
        state.composite_layer_count = 0;
        state.canvas_size = UVec2::ZERO;
        state.canvas_has_image = false;
    } else if state.last_project_revision != project.revision {
        state.last_project_revision = project.revision;
        state.catalog = None;
        state.ui_dirty = true;
        state.render_dirty = true;
    }

    let chars_active =
        is_characters_preview_active(&view_mode, &workspace_tab, &panel_win.multi);
    if (view_mode.is_changed() || workspace_tab.is_changed() || panel_win.multi.is_changed())
        && chars_active
    {
        state.ui_dirty = true;
        if state.active_actor_kind == ActorKind::Layered2d && state.composite_handle.is_none() {
            state.render_dirty = true;
        }
    }

    if !chars_active {
        return;
    }

    // Track stage viewport resizes so Fit mode always scales crisply to fill the window.
    let (_, stage_size) = measure_stage_viewport(&q_stage_computed, &panel_win);
    if (stage_size - state.last_stage_size).length_squared() > 4.0 {
        state.last_stage_size = stage_size;
        state.ui_dirty = true;
        state.canvas_transform_dirty = true;
    }

    if !state.ui_dirty && !state.render_dirty {
        return;
    }
    redraw.write(RequestRedraw);

    // Ensure a default character is selected when project has characters.
    if state.selected_character.is_none()
        && let Some(first) = project.assets.engine_catalog.characters.first()
    {
        state.selected_character = Some(first.id.clone());
        state.reset_live_view_state();
        state.render_dirty = true;
    }

    let mut active_pose_groups: Vec<CharacterPoseGroup> = Vec::new();
    let mut active_layers: Vec<CharacterPreviewLayer> = Vec::new();
    let mut active_display_name: Option<String> = None;
    let mut active_actor_kind = ActorKind::Layered2d;
    let mut active_actor_doc: Option<CharacterDocument> = None;
    let mut active_video_info: Option<hiraku_video::VideoStreamInfo> = None;
    let mut active_gltf_summary: Option<hiraku_engine::authoring::GltfAssetSummary> = None;
    let mut active_meta_override: Option<String> = None;

    if let Some(char_id) = state.selected_character.clone() {
        let poses = state.selected_poses.clone();
        let backdrop = state.backdrop;
        let catalog_res = state
            .ensure_catalog(&project.root, &project.psd_overlay)
            .cloned();
        match catalog_res {
            Ok(catalog) => {
                active_actor_kind = catalog
                    .character_kind(&char_id)
                    .map(ActorKind::from_hson_str)
                    .unwrap_or(ActorKind::Layered2d);

                if active_actor_kind != ActorKind::Layered2d {
                    // Release any previous Layered2d CPU composite image; live Video/Gltf render
                    // targets are owned exclusively by their respective preview plugins.
                    if let Some(old) = state.composite_handle.take() {
                        images.remove(&old);
                    }
                    state.composite_size = UVec2::ZERO;
                    state.composite_source_size = UVec2::ZERO;
                    state.composite_layer_count = 0;

                    active_display_name = project
                        .assets
                        .engine_catalog
                        .characters
                        .iter()
                        .find(|c| c.id == char_id)
                        .map(|c| c.display_name.clone())
                        .or_else(|| Some(char_id.clone()));

                    let loaded_doc = if composer.loaded_char_id.as_deref() == Some(char_id.as_str())
                        && composer.doc.is_some()
                    {
                        composer.doc.clone()
                    } else {
                        CharacterDocument::find_character_file(&project.root, &char_id)
                            .and_then(|rel| std::fs::read_to_string(project.root.join(&rel)).ok())
                            .and_then(|text| CharacterDocument::parse(&text).ok())
                    };

                    if let Some(doc) = loaded_doc {
                        active_actor_kind = doc.kind;
                        let pose_names = doc.public_pose_names();
                        if !pose_names.is_empty() {
                            active_pose_groups.push(CharacterPoseGroup {
                                category: match doc.kind {
                                    ActorKind::Video => "Video Poses".to_string(),
                                    ActorKind::Gltf => "3D Poses".to_string(),
                                    ActorKind::Layered2d => "Poses".to_string(),
                                },
                                poses: pose_names,
                            });
                        }
                        if doc.kind == ActorKind::Video {
                            let active_clip = resolve_active_video_clip_for_preview(
                                &doc,
                                state.selected_motion.as_deref(),
                                &poses,
                            );
                            if let Some(ref clip_rel) = active_clip {
                                let clip_path = project.root.join(clip_rel);
                                if let Ok(bytes) = std::fs::read(&clip_path) {
                                    let ext = clip_path
                                        .extension()
                                        .and_then(|e| e.to_str())
                                        .unwrap_or("webm");
                                    active_video_info = hiraku_video::inspect_video_stream(
                                        std::sync::Arc::new(bytes),
                                        ext,
                                    )
                                    .ok();
                                }
                            }
                            let name = active_display_name.as_deref().unwrap_or(&char_id);
                            active_meta_override = Some(if let Some(ref info) = active_video_info {
                                format!(
                                    "{name} · Video · {}×{} {} · {} motions",
                                    info.width,
                                    info.height,
                                    info.video_codec,
                                    doc.motions.len()
                                )
                            } else {
                                format!(
                                    "{name} · Video · {} motions · {} transitions",
                                    doc.motions.len(),
                                    doc.transitions.len()
                                )
                            });
                            state.status_message = None;
                        } else if doc.kind == ActorKind::Gltf {
                            if !doc.gltf.model.trim().is_empty() {
                                let model_path = project.root.join(doc.gltf.model.trim());
                                if let Ok(bytes) = std::fs::read(&model_path) {
                                    active_gltf_summary =
                                        hiraku_engine::authoring::inspect_gltf_asset(&bytes).ok();
                                }
                            }
                            let name = active_display_name.as_deref().unwrap_or(&char_id);
                            active_meta_override = Some(format!(
                                "{name} · 3D glTF · dist={:.2} fov={:.0}° · {}×{}",
                                doc.gltf.camera.distance,
                                doc.gltf.camera.fov_deg,
                                doc.gltf.camera.resolution[0],
                                doc.gltf.camera.resolution[1]
                            ));
                            state.status_message = None;
                        }
                        active_actor_doc = Some(doc);
                    } else {
                        state.status_message = Some(format!(
                            "Could not read `.char.hson` descriptor for `{char_id}`."
                        ));
                    }
                } else {
                    match catalog.compose_character(&char_id, &poses) {
                        Ok(mut spec) => {
                            // When opening a character with empty `basis` (causing all parts across
                            // shared slots to stack simultaneously), automatically select its first
                            // real preset pose once so multi-layer characters render cleanly on click.
                            if state.selected_poses.is_empty()
                                && state.auto_pose_checked_for.as_deref() != Some(char_id.as_str())
                            {
                                state.auto_pose_checked_for = Some(char_id.clone());
                                let unique_slots: std::collections::HashSet<&str> = spec
                                    .layers
                                    .iter()
                                    .filter_map(|l| l.slot_name.as_deref())
                                    .collect();
                                let has_slot_collision =
                                    !unique_slots.is_empty() && spec.layers.len() > unique_slots.len();
                                if has_slot_collision || spec.layers.len() > 24 {
                                    let default_pose = spec
                                        .pose_groups
                                        .iter()
                                        .flat_map(|g| g.poses.iter())
                                        .find(|p| p.eq_ignore_ascii_case("default"))
                                        .or_else(|| {
                                            spec.pose_groups
                                                .iter()
                                                .filter(|g| !g.category.eq_ignore_ascii_case("clear"))
                                                .flat_map(|g| g.poses.iter())
                                                .find(|p| !p.starts_with("clear/"))
                                        })
                                        .cloned();
                                    if let Some(pose_name) = default_pose
                                        && let Ok(composed) =
                                            catalog.compose_character(&char_id, std::slice::from_ref(&pose_name))
                                    {
                                        state.selected_poses = vec![pose_name];
                                        spec = composed;
                                    }
                                }
                            }
                            active_pose_groups = spec.pose_groups.clone();
                            active_layers = spec.layers.clone();
                            active_display_name = Some(spec.display_name.clone());
                            if state.render_dirty {
                                match render_character_preview_image(
                                    &spec,
                                    backdrop,
                                    &mut state.image_cache,
                                ) {
                                    Ok((img, src_size)) => {
                                        let out_size = img.size();
                                        let handle = images.add(img);
                                        if let Some(old) = state.composite_handle.replace(handle) {
                                            images.remove(&old);
                                        }
                                        state.composite_size = out_size;
                                        state.composite_source_size = src_size;
                                        state.composite_layer_count = spec.layers.len();
                                        state.status_message = None;
                                    }
                                    Err(err) => {
                                        state.status_message = Some(err);
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            state.status_message = Some(err);
                        }
                    }
                }
            }
            Err(err) => {
                state.status_message = Some(err);
            }
        }
    } else {
        state.status_message =
            Some("No characters found in project. Click + New to compose a character or + Import to add a .char.hson bundle.".into());
        if let Some(old) = state.composite_handle.take() {
            images.remove(&old);
        }
        state.composite_size = UVec2::ZERO;
        state.composite_source_size = UVec2::ZERO;
        state.composite_layer_count = 0;
        state.canvas_size = UVec2::ZERO;
        state.canvas_has_image = false;
    }
    state.active_actor_kind = active_actor_kind;
    state.active_actor_doc = active_actor_doc.clone();
    state.active_display_name = active_display_name.clone();
    state.render_dirty = false;

    // Generate live HKS fluent chain
    state.current_snippet = match state.selected_character.as_deref() {
        Some(char_id) => {
            let bound_var = find_bound_actor_var_in_project(&project, char_id);
            format_character_hks_chain_with_motion(
                char_id,
                bound_var.as_deref(),
                &state.selected_poses,
                state.selected_motion.as_deref(),
                state.chain_options,
            )
        }
        None => "// No character selected".to_string(),
    };

    // Update Canvas ImageNode (Layered2d CPU composite path; live Video/Gltf binding happens in
    // `sync_live_character_preview_canvas` after `CharacterPreviewSet::BackendRender`).
    if active_actor_kind == ActorKind::Layered2d || state.selected_character.is_none() {
        state.live_bound_character = None;
        state.live_auto_fitted = false;
        let show_canvas_image = if let Some(handle) = state.composite_handle.clone()
            && state.composite_size.x > 0
            && state.composite_size.y > 0
            && state.status_message.is_none()
        {
            if let Ok((mut img_node, mut img_style)) = q_img.single_mut() {
                let (disp_w, disp_h) = compute_display_dimensions(
                    state.composite_size,
                    stage_size,
                    state.fit_to_stage,
                    state.zoom,
                );
                apply_canvas_image_relative_layout(&mut img_style, disp_w, disp_h, state.pan);
                img_node.image = handle;
                img_style.display = Display::Flex;
            }
            state.canvas_size = state.composite_size;
            state.canvas_has_image = true;
            true
        } else {
            if let Ok((_, mut img_style)) = q_img.single_mut() {
                img_style.display = Display::None;
            }
            state.canvas_size = UVec2::ZERO;
            state.canvas_has_image = false;
            false
        };

        if let Ok((mut empty_txt, mut empty_style)) = q_empty.single_mut() {
            if show_canvas_image {
                empty_style.display = Display::None;
            } else {
                empty_txt.0 = state
                    .status_message
                    .clone()
                    .unwrap_or_else(|| "Select a character from the roster to preview.".to_string());
                empty_style.display = Display::Flex;
            }
        }
    } else if state.live_bound_character != state.selected_character {
        // Switching to a different Video/Gltf character: immediately hide any previous texture
        // so we never flash a stale frame before the backend publishes the new character's target.
        if let Ok((_, mut img_style)) = q_img.single_mut() {
            img_style.display = Display::None;
        }
        state.canvas_has_image = false;
        state.canvas_size = UVec2::ZERO;
        state.live_auto_fitted = false;
    }

    if let Ok(mut meta_txt) = labels.meta.single_mut() {
        meta_txt.0 = if let Some(msg) = state.status_message.as_ref() {
            format!("Error: {}", truncate_chars(msg, 48))
        } else if let Some(override_meta) = active_meta_override {
            override_meta
        } else if state.composite_source_size.x > 0 {
            let name = active_display_name
                .as_deref()
                .or(state.selected_character.as_deref())
                .unwrap_or("character");
            format!(
                "{name} · {}×{} · {} layers",
                state.composite_source_size.x,
                state.composite_source_size.y,
                state.composite_layer_count
            )
        } else {
            "Standing-Art Canvas".to_string()
        };
    }

    if let Ok(mut backdrop_txt) = labels.backdrop.single_mut() {
        backdrop_txt.0 = state.backdrop.label().to_string();
    }

    if let Ok(mut zoom_txt) = labels.zoom.single_mut() {
        zoom_txt.0 = format_zoom_reset_label(&state);
    }

    if let Ok(mut hdr) = labels.layers_hdr.single_mut() {
        hdr.0 = match active_actor_kind {
            ActorKind::Layered2d => format!("Resolved Active Layers ({})", active_layers.len()),
            ActorKind::Video => "Video Actor Summary".to_string(),
            ActorKind::Gltf => "3D glTF Actor Summary".to_string(),
        };
    }

    if let Ok(mut snippet_txt) = labels.snippet.single_mut() {
        snippet_txt.0 = state.current_snippet.clone();
    }

    if let Ok(mut copy_txt) = labels.copy_lbl.single_mut() {
        copy_txt.0 = if state.copied_feedback_frames > 0 {
            "Copied!".to_string()
        } else {
            "Copy HKS".to_string()
        };
    }

    if let Ok(mut txt) = labels.opt_show.single_mut() {
        txt.0 = if state.chain_options.include_show {
            ".show(): On".to_string()
        } else {
            ".show(): Off".to_string()
        };
    }
    if let Ok(mut txt) = labels.opt_at.single_mut() {
        txt.0 = state.chain_options.placement.label().to_string();
    }
    if let Ok(mut txt) = labels.opt_scale.single_mut() {
        txt.0 = state.chain_options.scale.label().to_string();
    }

    // Rebuild left pane (Character Roster + Pose Stack + Categories + Grid)
    if let Ok(left_entity) = q_left_body.single() {
        commands.entity(left_entity).despawn_children();
        rebuild_character_selector_ui(
            &mut commands,
            left_entity,
            &project,
            &state,
            &active_pose_groups,
        );
    }

    // Rebuild right pane (Resolved Active Layers / Video / 3D glTF Summary Inspector)
    if let Ok(layers_entity) = q_layers_body.single() {
        commands.entity(layers_entity).despawn_children();
        match active_actor_kind {
            ActorKind::Layered2d => {
                rebuild_resolved_layers_ui(&mut commands, layers_entity, &active_layers);
            }
            ActorKind::Video => {
                if let Some(ref doc) = active_actor_doc {
                    rebuild_video_actor_summary_ui(
                        &mut commands,
                        layers_entity,
                        doc,
                        state.selected_motion.as_deref(),
                        &state.selected_poses,
                        active_video_info.as_ref(),
                    );
                }
            }
            ActorKind::Gltf => {
                if let Some(ref doc) = active_actor_doc {
                    rebuild_gltf_actor_summary_ui(
                        &mut commands,
                        layers_entity,
                        doc,
                        &state.selected_poses,
                        state.selected_motion.as_deref(),
                        active_gltf_summary.as_ref(),
                    );
                }
            }
        }
    }

    state.ui_dirty = false;
    if active_actor_kind == ActorKind::Layered2d {
        state.canvas_transform_dirty = false;
    }
}

/// Publishes the live [`CharacterPreviewTarget`] snapshot every frame so Video and 3D glTF
/// preview backends react immediately to tab visibility, project switches, selection, playback
/// controls, 3D orbit drags, and live Composer edits.
#[allow(clippy::too_many_arguments)]
fn sync_character_preview_target(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    multi_window: Res<MultiWindowManager>,
    project: Res<EditorProject>,
    composer: Res<CharacterComposerState>,
    state: Res<CharacterPreviewState>,
    mut target: ResMut<CharacterPreviewTarget>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let active = is_characters_preview_active(&view_mode, &workspace_tab, &multi_window);
    let doc = if active {
        resolve_live_preview_doc(&state, &composer)
    } else {
        None
    };
    let kind = doc
        .as_ref()
        .map(|d| d.kind)
        .unwrap_or(state.active_actor_kind);

    let next = CharacterPreviewTarget {
        active,
        project_root: project.root.clone(),
        project_revision: state.target_project_revision,
        character_id: if active {
            state.selected_character.clone()
        } else {
            None
        },
        kind: if active { kind } else { ActorKind::Layered2d },
        doc,
        selected_poses: if active {
            state.selected_poses.clone()
        } else {
            Vec::new()
        },
        selected_motion: if active {
            state.selected_motion.clone()
        } else {
            None
        },
        backdrop: state.backdrop,
        paused: state.paused,
        replay_nonce: state.replay_nonce,
        orbit_yaw: state.orbit_yaw,
        orbit_pitch: state.orbit_pitch,
    };

    if *target != next {
        *target = next;
        if active {
            redraw.write(RequestRedraw);
        }
    }
}

/// Binds live [`VideoCharacterPreviewOutput`] / [`GltfCharacterPreviewOutput`] GPU render-target
/// handles onto `CharCanvasImage` and updates toolbar playback controls without ever removing
/// backend-owned textures from `Assets<Image>`.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn sync_live_character_preview_canvas(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    panel_win: PanelWindowQuery,
    target: Res<CharacterPreviewTarget>,
    video_output: Res<VideoCharacterPreviewOutput>,
    gltf_output: Res<GltfCharacterPreviewOutput>,
    mut state: ResMut<CharacterPreviewState>,
    q_stage_computed: Query<&ComputedNode, With<CharStageViewport>>,
    mut q_img: Query<
        (&mut ImageNode, &mut Node),
        (
            With<CharCanvasImage>,
            Without<CharEmptyLabel>,
            Without<CharAnimControlsRow>,
        ),
    >,
    mut q_empty: Query<
        (&mut Text, &mut Node),
        (
            With<CharEmptyLabel>,
            Without<CharCanvasImage>,
            Without<CharAnimControlsRow>,
            Without<CharMetaLabel>,
            Without<CharPlayPauseIcon>,
        ),
    >,
    mut q_meta: Query<
        &mut Text,
        (
            With<CharMetaLabel>,
            Without<CharEmptyLabel>,
            Without<CharPlayPauseIcon>,
        ),
    >,
    mut q_anim_row: Query<
        &mut Node,
        (
            With<CharAnimControlsRow>,
            Without<CharCanvasImage>,
            Without<CharEmptyLabel>,
        ),
    >,
    mut q_play_icon: Query<
        &mut Text,
        (
            With<CharPlayPauseIcon>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
        ),
    >,
) {
    let chars_active =
        is_characters_preview_active(&view_mode, &workspace_tab, &panel_win.multi);
    if !chars_active {
        return;
    }

    let is_animated = target.character_id.is_some()
        && matches!(target.kind, ActorKind::Video | ActorKind::Gltf);
    if let Ok(mut row_style) = q_anim_row.single_mut() {
        let desired = if is_animated {
            Display::Flex
        } else {
            Display::None
        };
        if row_style.display != desired {
            row_style.display = desired;
        }
    }
    if is_animated && let Ok(mut icon_txt) = q_play_icon.single_mut() {
        let desired = String::from(if state.paused {
            Icon::Play.unicode()
        } else {
            Icon::Pause.unicode()
        });
        if icon_txt.0 != desired {
            icon_txt.0 = desired;
        }
    }

    if !is_animated {
        return;
    }

    let name = state
        .active_display_name
        .as_deref()
        .or(target.character_id.as_deref())
        .unwrap_or("character");

    let (live_handle, live_size, meta_label, fallback_text) = match target.kind {
        ActorKind::Video => {
            let ready_handle = if video_output.size.x > 0 && video_output.size.y > 0 {
                video_output.handle.clone()
            } else {
                None
            };
            let disp = if video_output.source_size.x > 0 && video_output.source_size.y > 0 {
                video_output.source_size
            } else {
                video_output.size
            };
            let meta = if let Some(ref st) = video_output.status {
                format!("{name} · Video · {}", truncate_chars(st, 42))
            } else if disp.x > 0 && disp.y > 0 {
                let play_state = if target.paused {
                    "Paused"
                } else if video_output.playing {
                    "Playing"
                } else {
                    "Stopped"
                };
                if let Some(ref motion) = target.selected_motion {
                    format!(
                        "{name} · Video · {}×{} · {motion} · {play_state}",
                        disp.x, disp.y
                    )
                } else {
                    format!("{name} · Video · {}×{} · {play_state}", disp.x, disp.y)
                }
            } else {
                format!("{name} · Video")
            };
            let fallback = video_output
                .status
                .clone()
                .or_else(|| state.status_message.clone())
                .unwrap_or_else(|| "Loading video preview...".to_string());
            (ready_handle, video_output.size, meta, fallback)
        }
        ActorKind::Gltf => {
            let ready_handle =
                if !gltf_output.loading && gltf_output.size.x > 0 && gltf_output.size.y > 0 {
                    gltf_output.handle.clone()
                } else {
                    None
                };
            let disp = if gltf_output.source_size.x > 0 && gltf_output.source_size.y > 0 {
                gltf_output.source_size
            } else {
                gltf_output.size
            };
            let meta = if let Some(ref st) = gltf_output.status {
                format!("{name} · 3D glTF · {}", truncate_chars(st, 42))
            } else if let Some(ref doc) = target.doc {
                let cam = &doc.gltf.camera;
                let pause_suffix = if target.paused { " · Paused" } else { "" };
                if disp.x > 0 && disp.y > 0 {
                    format!(
                        "{name} · 3D glTF · {}×{} · dist={:.2} fov={:.0}°{pause_suffix}",
                        disp.x, disp.y, cam.distance, cam.fov_deg
                    )
                } else {
                    format!(
                        "{name} · 3D glTF · dist={:.2} fov={:.0}°{pause_suffix}",
                        cam.distance, cam.fov_deg
                    )
                }
            } else {
                format!("{name} · 3D glTF")
            };
            let fallback = gltf_output
                .status
                .clone()
                .or_else(|| {
                    gltf_output
                        .loading
                        .then(|| "Loading 3D glTF model...".to_string())
                })
                .or_else(|| state.status_message.clone())
                .unwrap_or_else(|| "Loading 3D glTF preview...".to_string());
            (ready_handle, gltf_output.size, meta, fallback)
        }
        ActorKind::Layered2d => return,
    };

    if let Some(handle) = live_handle {
        let char_changed = state.live_bound_character != target.character_id;
        let size_changed = state.canvas_size != live_size;
        let needs_layout = !state.live_auto_fitted
            || char_changed
            || (size_changed && state.fit_to_stage)
            || state.canvas_transform_dirty;

        state.canvas_size = live_size;
        state.canvas_has_image = true;
        state.live_bound_character = target.character_id.clone();

        if let Ok((mut img_node, mut img_style)) = q_img.single_mut() {
            if img_node.image != handle {
                img_node.image = handle;
            }
            if img_style.display != Display::Flex {
                img_style.display = Display::Flex;
            }
            if needs_layout {
                let (_, stage_size) = measure_stage_viewport(&q_stage_computed, &panel_win);
                let (disp_w, disp_h) = compute_display_dimensions(
                    live_size,
                    stage_size,
                    state.fit_to_stage,
                    state.zoom,
                );
                apply_canvas_image_relative_layout(&mut img_style, disp_w, disp_h, state.pan);
                state.live_auto_fitted = true;
            }
        }
        if let Ok((_, mut empty_style)) = q_empty.single_mut()
            && empty_style.display != Display::None
        {
            empty_style.display = Display::None;
        }
    } else {
        state.canvas_has_image = false;
        state.canvas_size = UVec2::ZERO;
        state.live_auto_fitted = false;
        if let Ok((_, mut img_style)) = q_img.single_mut()
            && img_style.display != Display::None
        {
            img_style.display = Display::None;
        }
        if let Ok((mut empty_txt, mut empty_style)) = q_empty.single_mut() {
            if empty_txt.0 != fallback_text {
                empty_txt.0 = fallback_text;
            }
            if empty_style.display != Display::Flex {
                empty_style.display = Display::Flex;
            }
        }
    }

    if let Ok(mut meta_txt) = q_meta.single_mut()
        && meta_txt.0 != meta_label
    {
        meta_txt.0 = meta_label;
    }
}

/// Smoothly animates Character Preview `zoom` and `pan` toward their targets at 60/120fps
/// without rebuilding the roster/pose/layers DOM trees, keeping the point under the cursor locked.
#[allow(clippy::too_many_arguments)]
fn animate_character_canvas_transform(
    time: Res<Time>,
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    panel_win: PanelWindowQuery,
    mut state: ResMut<CharacterPreviewState>,
    q_stage_computed: Query<&ComputedNode, With<CharStageViewport>>,
    mut q_img: Query<&mut Node, With<CharCanvasImage>>,
    mut q_zoom_lbl: Query<&mut Text, With<CharZoomLabel>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let chars_active =
        is_characters_preview_active(&view_mode, &workspace_tab, &panel_win.multi);
    if !chars_active {
        return;
    }

    let (next_z, next_pan, animating) = step_coupled_preview_zoom(
        state.zoom,
        state.target_zoom,
        state.pan,
        state.target_pan,
        time.delta_secs(),
    );
    let moved = animating
        || (next_z - state.zoom).abs() > f32::EPSILON
        || (next_pan - state.pan).length_squared() > f32::EPSILON;

    if !moved && !state.canvas_transform_dirty {
        return;
    }

    state.zoom = next_z;
    state.pan = next_pan;
    if !animating && state.pending_fit_on_settle {
        state.fit_to_stage = true;
        state.pending_fit_on_settle = false;
    }
    state.canvas_transform_dirty = false;

    let (_, stage_size) = measure_stage_viewport(&q_stage_computed, &panel_win);

    if let Ok(mut img_style) = q_img.single_mut()
        && state.canvas_has_image
        && state.canvas_size.x > 0
        && state.canvas_size.y > 0
    {
        let (disp_w, disp_h) = compute_display_dimensions(
            state.canvas_size,
            stage_size,
            state.fit_to_stage,
            state.zoom,
        );
        apply_canvas_image_relative_layout(&mut img_style, disp_w, disp_h, state.pan);
    }

    if let Ok(mut zoom_txt) = q_zoom_lbl.single_mut() {
        let next_label = format_zoom_reset_label(&state);
        if zoom_txt.0 != next_label {
            zoom_txt.0 = next_label;
        }
    }

    if animating || moved {
        redraw.write(RequestRedraw);
    }
}

fn sync_texture_lightbox_ui(
    project: Res<EditorProject>,
    mut state: ResMut<CharacterPreviewState>,
    mut images: ResMut<Assets<Image>>,
    mut q_modal: Query<&mut Node, With<TexturePreviewLightbox>>,
    mut q_img: Query<
        (&mut ImageNode, &mut Node),
        (With<LightboxImageNode>, Without<TexturePreviewLightbox>),
    >,
    mut q_empty: Query<
        (&mut Text, &mut Node),
        (
            With<LightboxEmptyLabel>,
            Without<TexturePreviewLightbox>,
            Without<LightboxImageNode>,
            Without<LightboxTitleLabel>,
            Without<LightboxMetaLabel>,
            Without<LightboxSnippetLabel>,
            Without<LightboxCopyBtnLabel>,
        ),
    >,
    mut q_title: Query<
        &mut Text,
        (
            With<LightboxTitleLabel>,
            Without<LightboxEmptyLabel>,
            Without<LightboxMetaLabel>,
            Without<LightboxSnippetLabel>,
            Without<LightboxCopyBtnLabel>,
        ),
    >,
    mut q_meta: Query<
        &mut Text,
        (
            With<LightboxMetaLabel>,
            Without<LightboxEmptyLabel>,
            Without<LightboxTitleLabel>,
            Without<LightboxSnippetLabel>,
            Without<LightboxCopyBtnLabel>,
        ),
    >,
    mut q_snippet: Query<
        &mut Text,
        (
            With<LightboxSnippetLabel>,
            Without<LightboxEmptyLabel>,
            Without<LightboxTitleLabel>,
            Without<LightboxMetaLabel>,
            Without<LightboxCopyBtnLabel>,
        ),
    >,
    mut q_copy: Query<
        &mut Text,
        (
            With<LightboxCopyBtnLabel>,
            Without<LightboxEmptyLabel>,
            Without<LightboxTitleLabel>,
            Without<LightboxMetaLabel>,
            Without<LightboxSnippetLabel>,
        ),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if state.lightbox_copied_frames > 0 {
        state.lightbox_copied_frames -= 1;
        if state.lightbox_copied_frames == 0 {
            state.lightbox_dirty = true;
        }
    }

    if !state.lightbox_dirty {
        return;
    }
    state.lightbox_dirty = false;
    redraw.write(RequestRedraw);

    if let Ok(mut modal_node) = q_modal.single_mut() {
        modal_node.display = if state.texture_lightbox_open {
            Display::Flex
        } else {
            Display::None
        };
    }
    if !state.texture_lightbox_open {
        return;
    }

    if let Some(tex_id) = state.selected_texture.clone() {
        let backdrop = state.backdrop;
        state.texture_snippet = format_texture_hks_snippet(&tex_id);
        let catalog_res = state
            .ensure_catalog(&project.root, &project.psd_overlay)
            .cloned();
        match catalog_res {
            Ok(catalog) => match catalog.resolve_texture(&tex_id) {
                Ok(spec) => {
                    state.texture_meta_path = spec.virtual_path.clone();
                    match render_texture_preview_image(&spec, backdrop, &mut state.image_cache) {
                        Ok((img, src_size)) => {
                            let out_size = img.size();
                            let handle = images.add(img);
                            if let Some(old) = state.texture_handle.replace(handle) {
                                images.remove(&old);
                            }
                            state.texture_size = out_size;
                            state.texture_source_size = src_size;
                            state.texture_error = None;
                        }
                        Err(err) => {
                            state.texture_error = Some(err);
                        }
                    }
                }
                Err(err) => {
                    state.texture_error = Some(err);
                }
            },
            Err(err) => {
                state.texture_error = Some(err);
            }
        }
    }

    if let Ok(mut title) = q_title.single_mut() {
        title.0 = format!(
            "Texture Preview — {}",
            state.selected_texture.as_deref().unwrap_or("")
        );
    }
    if let Ok(mut meta) = q_meta.single_mut() {
        meta.0 = if let Some(err) = state.texture_error.as_ref() {
            format!("Error: {err}")
        } else {
            format!(
                "{}×{} · {}",
                state.texture_source_size.x, state.texture_source_size.y, state.texture_meta_path
            )
        };
    }
    if let Ok(mut snippet) = q_snippet.single_mut() {
        snippet.0 = state.texture_snippet.clone();
    }
    if let Ok(mut copy_lbl) = q_copy.single_mut() {
        copy_lbl.0 = if state.lightbox_copied_frames > 0 {
            "Copied!".to_string()
        } else {
            "Copy HKS".to_string()
        };
    }
    if let Ok((mut img_node, mut img_style)) = q_img.single_mut() {
        if let Some(handle) = state.texture_handle.clone()
            && state.texture_size.x > 0
            && state.texture_size.y > 0
            && state.texture_error.is_none()
        {
            let (dw, dh) = compute_display_dimensions(
                state.texture_size,
                Vec2::new(LIGHTBOX_STAGE_W, LIGHTBOX_STAGE_H),
                true,
                1.0,
            );
            img_node.image = handle;
            img_style.display = Display::Flex;
            img_style.width = px(dw);
            img_style.height = px(dh);
        } else {
            img_style.display = Display::None;
        }
    }
    if let Ok((mut empty_txt, mut empty_style)) = q_empty.single_mut() {
        if let Some(err) = state.texture_error.as_ref() {
            empty_txt.0 = err.clone();
            empty_style.display = Display::Flex;
        } else if state.texture_handle.is_none() {
            empty_txt.0 = "No texture loaded.".to_string();
            empty_style.display = Display::Flex;
        } else {
            empty_style.display = Display::None;
        }
    }
}

// ---------------------------------------------------------------------------
// Dynamic UI Builders (Left Roster/Poses & Right Resolved Layers)
// ---------------------------------------------------------------------------

fn rebuild_character_selector_ui(
    commands: &mut Commands,
    body_entity: Entity,
    project: &EditorProject,
    state: &CharacterPreviewState,
    pose_groups: &[CharacterPoseGroup],
) {
    // 1. Character Roster (filtered + bounded to keep 70+ character projects responsive)
    let roster_needle = state.roster_search.trim().to_ascii_lowercase();
    let total_chars = project.assets.engine_catalog.characters.len();
    let matching_chars: Vec<&hiraku_engine::authoring::ProjectCharacterEntry> = project
        .assets
        .engine_catalog
        .characters
        .iter()
        .filter(|entry| {
            roster_needle.is_empty()
                || entry.id.to_ascii_lowercase().contains(&roster_needle)
                || entry
                    .display_name
                    .to_ascii_lowercase()
                    .contains(&roster_needle)
        })
        .collect();
    let roster_header = if matching_chars.len() == total_chars {
        format!("CHARACTER ROSTER ({total_chars})")
    } else {
        format!("CHARACTER ROSTER ({}/{total_chars})", matching_chars.len())
    };
    spawn_section_header(commands, body_entity, &roster_header);
    let saved_roster_scroll = ScrollPosition(Vec2::new(0.0, state.roster_scroll_y));
    let roster_scroll = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                max_height: px(168),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                overflow: Overflow {
                    x: OverflowAxis::Clip,
                    y: OverflowAxis::Scroll,
                },
                padding: UiRect::all(px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BackgroundColor({colors::WORKSPACE_BG})
            BorderColor::all(colors::PANEL_BORDER)
            saved_roster_scroll
        })
        .id();
    commands.entity(roster_scroll).insert(CharRosterScrollArea);
    commands.entity(body_entity).add_child(roster_scroll);

    let char_wrap = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                row_gap: px(2),
            }
        })
        .id();
    commands.entity(char_wrap).insert(CharRosterBody);
    commands.entity(roster_scroll).add_child(char_wrap);

    if total_chars == 0 {
        let empty = commands
            .spawn_scene(bsn! {
                Text("No .char.hson characters in project yet.")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: size::COMPACT_FONT,
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(char_wrap).add_child(empty);
    } else if matching_chars.is_empty() {
        let empty = commands
            .spawn_scene(bsn! {
                Text("No characters match filter.")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: size::COMPACT_FONT,
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(char_wrap).add_child(empty);
    } else {
        let matching_len = matching_chars.len();
        for entry in matching_chars.into_iter().take(MAX_VISIBLE_ROSTER_CHIPS) {
            let selected = state.selected_character.as_deref() == Some(entry.id.as_str());
            let label = if entry.display_name.is_empty() || entry.display_name == entry.id {
                entry.id.clone()
            } else {
                format!("{} · {}", entry.display_name, entry.id)
            };
            let actor_kind = ActorKind::from_hson_str(&entry.kind);
            let pose_count = if actor_kind == ActorKind::Layered2d {
                format!("{}", entry.poses.len())
            } else {
                format!("{} · {}", actor_kind.short_badge(), entry.poses.len())
            };
            let bg = if selected {
                colors::ROW_SELECTED_BG
            } else {
                Color::NONE
            };
            let border = if selected {
                colors::ROW_SELECTED_BORDER
            } else {
                Color::NONE
            };
            let txt_col = if selected {
                colors::TEXT_PRIMARY
            } else {
                colors::TEXT_MUTED
            };
            let mut chip = commands.spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    height: px(25),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(6),
                    padding: UiRect::horizontal(px(8)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({bg})
                BorderColor::all(border)
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Node {
                        flex_grow: 1.0,
                        min_width: px(0),
                        overflow: Overflow::clip(),
                    }
                    Pickable::IGNORE
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({txt_col})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        flex_shrink: 0.0,
                        padding: UiRect::axes(px(5), px(1)),
                        border_radius: BorderRadius::all(px(8)),
                    }
                    BackgroundColor({if selected { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.65) }})
                    Pickable::IGNORE
                    Children [
                        Text({pose_count})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({if selected { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                ]
            });
            chip.insert(SelectCharacterChip(entry.id.clone()));
            chip.observe(on_select_character_press);
            let chip_id = chip.id();
            commands.entity(char_wrap).add_child(chip_id);
        }
        if matching_len > MAX_VISIBLE_ROSTER_CHIPS {
            let extra = matching_len - MAX_VISIBLE_ROSTER_CHIPS;
            let hint = commands
                .spawn_scene(bsn! {
                    Node { width: percent(100), padding: UiRect::top(px(2)) }
                    Children [
                        Text({format!("+{extra} more — filter Char above to narrow")})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                    ]
                })
                .id();
            commands.entity(char_wrap).add_child(hint);
        }
    }

    // 2. Active Pose Stack
    let stack_header = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                margin: UiRect::top(px(4)),
            }
            Children [
                Text({format!("ACTIVE POSE STACK ({})", state.selected_poses.len())})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_MUTED})
                --
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @FeathersToolButton {
                        @caption: bsn_list! {
                            @{icons::button_icon(Icon::Save, 11.0)}
                            --
                            Node { margin: UiRect::left(px(3)) }
                            @caption("Save Stack as Expr")
                        },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Save active pose stack as a reusable expression in Composer")
                    on(on_save_stack_as_expr_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn_list! {
                            @{icons::button_icon(Icon::RotateCcw, 11.5)}
                            --
                            Node { margin: UiRect::left(px(4)) }
                            @caption("Reset")
                        },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Clear pose stack and reset to character basis")
                    on(on_reset_poses)
                ]
            ]
        })
        .id();
    commands.entity(body_entity).add_child(stack_header);

    let stack_wrap = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                min_height: px(28),
                padding: UiRect::all(px(6)),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                column_gap: px(5),
                row_gap: px(5),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BackgroundColor({colors::WORKSPACE_BG})
            BorderColor::all(colors::PANEL_BORDER)
        })
        .id();
    commands.entity(body_entity).add_child(stack_wrap);

    if state.selected_poses.is_empty() {
        let basis_note = commands
            .spawn_scene(bsn! {
                Text("Default basis — click poses below to stack .pose(...) layers")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(stack_wrap).add_child(basis_note);
    } else {
        for (idx, pose) in state.selected_poses.iter().enumerate() {
            let label = format!("{}. {} ×", idx + 1, pose);
            let mut chip = commands.spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(10)),
                }
                BackgroundColor({colors::ROW_SELECTED_BG})
                BorderColor::all(colors::ROW_SELECTED_BORDER)
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            });
            chip.insert(RemovePoseAtIndex(idx));
            chip.observe(on_remove_pose_chip_press);
            let chip_id = chip.id();
            commands.entity(stack_wrap).add_child(chip_id);
        }
    }

    // 2b. Motions selector strip (when selected character declares motions)
    let active_motions: Vec<String> = state
        .selected_character
        .as_deref()
        .and_then(|cid| {
            project
                .assets
                .engine_catalog
                .characters
                .iter()
                .find(|c| c.id == cid)
        })
        .map(|entry| entry.motions.clone())
        .unwrap_or_default();
    if !active_motions.is_empty() {
        spawn_section_header(
            commands,
            body_entity,
            &format!("MOTIONS ({})", active_motions.len()),
        );
        let motion_wrap = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(4),
                    row_gap: px(4),
                }
            })
            .id();
        commands.entity(body_entity).add_child(motion_wrap);

        for motion_id in active_motions.into_iter().take(32) {
            let active = state.selected_motion.as_deref() == Some(motion_id.as_str());
            let mut chip = commands.spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({motion_id.clone()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            });
            chip.insert(SelectMotionChip(motion_id));
            chip.observe(on_select_motion_press);
            let chip_id = chip.id();
            commands.entity(motion_wrap).add_child(chip_id);
        }
    }

    // 3. Pose Categories & Pose Toggle Grid
    if !pose_groups.is_empty() {
        spawn_section_header(commands, body_entity, "POSE CATEGORIES");
        let cat_wrap = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(4),
                    row_gap: px(4),
                }
            })
            .id();
        commands.entity(body_entity).add_child(cat_wrap);

        let total_poses: usize = pose_groups.iter().map(|g| g.poses.len()).sum();
        let mut categories: Vec<(String, String)> =
            vec![("All".to_string(), format!("All ({total_poses})"))];
        for g in pose_groups {
            categories.push((
                g.category.clone(),
                format!("{} ({})", g.category, g.poses.len()),
            ));
        }

        for (cat_key, cat_label) in categories {
            let active = state.selected_pose_category == cat_key;
            let bg = if active {
                colors::TAB_ACTIVE_BG
            } else {
                colors::GRAPH_PORT_BG
            };
            let border = if active {
                colors::TAB_ACTIVE_BORDER
            } else {
                colors::PANEL_BORDER
            };
            let mut chip = commands.spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({bg})
                BorderColor::all(border)
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({cat_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            });
            chip.insert(SelectPoseCategoryChip(cat_key));
            chip.observe(on_select_category_press);
            let chip_id = chip.id();
            commands.entity(cat_wrap).add_child(chip_id);
        }

        let pose_needle = state.pose_search.trim().to_ascii_lowercase();
        let mut shown_pose_chips = 0usize;
        let mut hidden_pose_chips = 0usize;
        let mut total_matching_poses = 0usize;

        for group in pose_groups {
            if state.selected_pose_category != "All"
                && state.selected_pose_category != group.category
            {
                continue;
            }
            let matching_poses: Vec<&String> = group
                .poses
                .iter()
                .filter(|pose_name| {
                    pose_needle.is_empty()
                        || pose_name.to_ascii_lowercase().contains(&pose_needle)
                })
                .collect();
            if matching_poses.is_empty() {
                continue;
            }
            // Keep pose buttons in strictly stable order — never re-sort on click so the
            // button grid stays rock-steady under the cursor (active stack is shown above).
            total_matching_poses += matching_poses.len();

            if shown_pose_chips >= MAX_VISIBLE_POSE_CHIPS {
                hidden_pose_chips += matching_poses.len();
                continue;
            }
            let budget = MAX_VISIBLE_POSE_CHIPS - shown_pose_chips;
            let to_show = matching_poses.len().min(budget);
            hidden_pose_chips += matching_poses.len() - to_show;

            spawn_section_header(
                commands,
                body_entity,
                &format!(
                    "{} ({})",
                    group.category.to_uppercase(),
                    matching_poses.len()
                ),
            );
            let grid = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        justify_content: JustifyContent::SpaceBetween,
                        row_gap: px(4),
                    }
                })
                .id();
            commands.entity(body_entity).add_child(grid);

            for pose_name in matching_poses.into_iter().take(to_show) {
                shown_pose_chips += 1;
                let stack_pos = state.selected_poses.iter().position(|p| p == pose_name);
                let active = stack_pos.is_some();
                let badge_text = stack_pos.map(|idx| format!("{}", idx + 1)).unwrap_or_default();
                let bg = if active {
                    colors::ROW_SELECTED_BG
                } else {
                    colors::PANEL_HEADER_BG
                };
                let border = if active {
                    colors::ROW_SELECTED_BORDER
                } else {
                    colors::PANEL_BORDER.with_alpha(0.75)
                };
                let mut chip = commands.spawn_scene(bsn! {
                    Node {
                        width: percent(48.8),
                        height: px(25),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        column_gap: px(4),
                        padding: UiRect::horizontal(px(7)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                        overflow: Overflow::clip(),
                    }
                    BackgroundColor({bg})
                    BorderColor::all(border)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Children [
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0),
                            overflow: Overflow::clip(),
                        }
                        Pickable::IGNORE
                        Children [
                            Text({pose_name.clone()})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(10.5),
                            }
                            TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                            Pickable::IGNORE
                        ]
                        --
                        Node {
                            min_width: px(16),
                            height: px(15),
                            flex_shrink: 0.0,
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border_radius: BorderRadius::all(px(7)),
                            display: {if active { Display::Flex } else { Display::None }},
                        }
                        BackgroundColor({colors::TAB_ACTIVE_BG})
                        Pickable::IGNORE
                        Children [
                            Text({badge_text})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(9.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                        ]
                    ]
                });
                chip.insert(TogglePoseChip(pose_name.clone()));
                chip.observe(on_toggle_pose_press);
                let chip_id = chip.id();
                commands.entity(grid).add_child(chip_id);
            }
        }

        if total_matching_poses == 0 && !pose_needle.is_empty() {
            let empty = commands
                .spawn_scene(bsn! {
                    Text("No poses match filter.")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .id();
            commands.entity(body_entity).add_child(empty);
        } else if hidden_pose_chips > 0 {
            let hint = commands
                .spawn_scene(bsn! {
                    Text({format!("+{hidden_pose_chips} more poses — filter Pose above or pick a category")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .id();
            commands.entity(body_entity).add_child(hint);
        }
    }
}

fn rebuild_resolved_layers_ui(
    commands: &mut Commands,
    layers_entity: Entity,
    layers: &[CharacterPreviewLayer],
) {
    if layers.is_empty() {
        let empty = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(12)),
                }
                Children [
                    Text("No active layers resolved.")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(layers_entity).add_child(empty);
        return;
    }

    // Show top-most drawn layers first (front-to-back) just like Photoshop/Blender layer stacks,
    // displaying exact runtime `layer` number, `slot`, `offset`, `texture_id`, and blend/mask info.
    for layer in layers.iter().rev() {
        let slot_str = layer.slot_name.as_deref().unwrap_or("unslotted");
        let mut flags = Vec::new();
        if layer.blend == PreviewBlendMode::Multiply {
            flags.push("MUL".to_string());
        }
        if let Some(m) = layer.mask {
            let k = match m.kind {
                PreviewMaskKind::Write => "MASK:W",
                PreviewMaskKind::Read => "MASK:R",
            };
            flags.push(format!("{k}#{}", m.reference));
        }
        if layer.color[3] < 255 {
            flags.push(format!("a={}", layer.color[3]));
        }
        let header_right = if flags.is_empty() {
            format!("z={:.0}", layer.layer)
        } else {
            format!("{} · z={:.0}", flags.join(" "), layer.layer)
        };
        let detail = format!(
            "slot: {} · offset: ({:.1}, {:.1})",
            slot_str, layer.offset[0], layer.offset[1]
        );
        let tex_line = format!("tex: {}", layer.texture_id);

        let card = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::axes(px(8), px(5)),
                    row_gap: px(2),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.65)})
                BorderColor::all(colors::PANEL_BORDER.with_alpha(0.75))
                Children [
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        column_gap: px(6),
                    }
                    Children [
                        Text({layer.part_id.clone()})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        --
                        Text({header_right})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({colors::CALL_CYAN})
                    ]
                    --
                    Text({detail})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                    --
                    Text({tex_line})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({colors::TEXT_COMMENT})
                ]
            })
            .id();
        commands.entity(layers_entity).add_child(card);
    }
}

fn spawn_section_header(commands: &mut Commands, parent: Entity, title: &str) {
    let hdr = commands
        .spawn_scene(bsn! {
            Text({title.to_string()})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(10.5),
            }
            TextColor({colors::TEXT_MUTED})
        })
        .id();
    commands.entity(parent).add_child(hdr);
}

fn spawn_actor_summary_card(
    commands: &mut Commands,
    parent: Entity,
    title: impl Into<String>,
    badge: impl Into<String>,
    lines: &[String],
) {
    let title = title.into();
    let badge = badge.into();
    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::axes(px(8), px(6)),
                row_gap: px(3),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.65)})
            BorderColor::all(colors::PANEL_BORDER.with_alpha(0.75))
            Children [
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(6),
                }
                Children [
                    Text({title})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    --
                    Text({badge})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({colors::CALL_CYAN})
                ]
            ]
        })
        .id();
    for line in lines {
        let row = commands
            .spawn_scene(bsn! {
                Text({line.clone()})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(9.5),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(card).add_child(row);
    }
    commands.entity(parent).add_child(card);
}

fn resolve_active_video_clip_for_preview(
    doc: &CharacterDocument,
    selected_motion: Option<&str>,
    selected_poses: &[String],
) -> Option<String> {
    if let Some(m_id) = selected_motion
        && let Some(m) = doc.motions.get(m_id)
        && !m.clip.trim().is_empty()
    {
        return Some(m.clip.clone());
    }
    for pose in selected_poses.iter().rev() {
        if let Some(vp) = doc.video.poses.get(pose) {
            if let Some(ref clip) = vp.clip
                && !clip.trim().is_empty()
            {
                return Some(clip.clone());
            }
            if let Some(ref m_id) = vp.motion
                && let Some(m) = doc.motions.get(m_id)
                && !m.clip.trim().is_empty()
            {
                return Some(m.clip.clone());
            }
        }
    }
    if let Some(ref def_m) = doc.default_motion
        && let Some(m) = doc.motions.get(def_m)
        && !m.clip.trim().is_empty()
    {
        return Some(m.clip.clone());
    }
    doc.motions
        .values()
        .find(|m| !m.clip.trim().is_empty())
        .map(|m| m.clip.clone())
}

fn rebuild_video_actor_summary_ui(
    commands: &mut Commands,
    parent: Entity,
    doc: &CharacterDocument,
    selected_motion: Option<&str>,
    selected_poses: &[String],
    video_info: Option<&hiraku_video::VideoStreamInfo>,
) {
    let active_clip = resolve_active_video_clip_for_preview(doc, selected_motion, selected_poses);
    let mut stream_lines = vec![format!(
        "clip: {}",
        active_clip.as_deref().unwrap_or("(none)")
    )];
    if let Some(info) = video_info {
        stream_lines.push(format!(
            "stream: {}×{} · {} ({})",
            info.width, info.height, info.video_codec, info.container
        ));
        if let Some(ref audio) = info.audio_codec {
            stream_lines.push(format!("audio: {audio} ({}Hz)", info.sample_rate));
        }
    } else if active_clip.is_some() {
        stream_lines.push("stream: clip file not found on disk yet".to_string());
    }
    if let Some(ms) = doc.default_fade_ms {
        stream_lines.push(format!("default_fade_ms: {ms}ms"));
    }
    spawn_actor_summary_card(commands, parent, "Video Actor", "VID", &stream_lines);

    if !doc.motions.is_empty() {
        let lines: Vec<String> = doc
            .motions
            .iter()
            .map(|(id, m)| {
                let star = if doc.default_motion.as_deref() == Some(id.as_str()) {
                    "★ "
                } else {
                    ""
                };
                format!("{star}{id}: {} ({:.2}x)", m.clip, m.speed)
            })
            .collect();
        spawn_actor_summary_card(
            commands,
            parent,
            "Motions",
            format!("{}", doc.motions.len()),
            &lines,
        );
    }

    if !doc.transitions.is_empty() {
        let lines: Vec<String> = doc
            .transitions
            .iter()
            .map(|t| format!("{} -> {} : {}", t.from, t.to, t.clip))
            .collect();
        spawn_actor_summary_card(
            commands,
            parent,
            "Transitions",
            format!("{}", doc.transitions.len()),
            &lines,
        );
    }
}

fn rebuild_gltf_actor_summary_ui(
    commands: &mut Commands,
    parent: Entity,
    doc: &CharacterDocument,
    selected_poses: &[String],
    selected_motion: Option<&str>,
    summary: Option<&hiraku_engine::authoring::GltfAssetSummary>,
) {
    let cam = &doc.gltf.camera;
    let mut model_lines = vec![
        format!(
            "model: {}",
            if doc.gltf.model.is_empty() {
                "(none)"
            } else {
                &doc.gltf.model
            }
        ),
        format!(
            "camera: dist={:.2} fov={:.0}° res={}×{}",
            cam.distance, cam.fov_deg, cam.resolution[0], cam.resolution[1]
        ),
        format!(
            "look_at: [{:.2}, {:.2}, {:.2}] · light={:.2}",
            cam.look_at[0], cam.look_at[1], cam.look_at[2], cam.light_intensity
        ),
    ];
    if let Some(sum) = summary {
        model_lines.push(format!(
            "asset: {} clips · {} morphs · {} nodes",
            sum.animation_clips.len(),
            sum.morph_target_names.len(),
            sum.mesh_nodes.len()
        ));
    }
    spawn_actor_summary_card(commands, parent, "3D glTF Actor", "3D", &model_lines);

    // Active pose morphs & node visibility overrides
    let mut active_morphs: Vec<String> = Vec::new();
    let mut active_nodes: Vec<String> = Vec::new();
    for pose_name in doc.basis.iter().chain(selected_poses.iter()) {
        if let Some(pose) = doc.gltf.poses.get(pose_name) {
            for (k, v) in &pose.morphs {
                active_morphs.push(format!("{k} = {v:.2} ({pose_name})"));
            }
            for n in &pose.hide_nodes {
                active_nodes.push(format!("hide: {n} ({pose_name})"));
            }
            for n in &pose.show_nodes {
                active_nodes.push(format!("show: {n} ({pose_name})"));
            }
        }
    }
    if !active_morphs.is_empty() || !active_nodes.is_empty() {
        let mut lines = active_morphs;
        lines.extend(active_nodes);
        lines.truncate(24);
        spawn_actor_summary_card(
            commands,
            parent,
            "Active Pose Overrides",
            format!("{}", lines.len()),
            &lines,
        );
    }

    if !doc.motions.is_empty() {
        let lines: Vec<String> = doc
            .motions
            .iter()
            .map(|(id, m)| {
                let mark = if selected_motion == Some(id.as_str()) {
                    "▶ "
                } else if doc.default_motion.as_deref() == Some(id.as_str()) {
                    "★ "
                } else {
                    ""
                };
                format!("{mark}{id} -> clip `{}` ({:.2}x)", m.clip, m.speed)
            })
            .collect();
        spawn_actor_summary_card(
            commands,
            parent,
            "Animation Motions",
            format!("{}", doc.motions.len()),
            &lines,
        );
    }
}

// ---------------------------------------------------------------------------
// CPU Compositing Engine (matches hiraku_sprite3d & character_composite.rs 1:1)
// ---------------------------------------------------------------------------

/// Axis-aligned composite bounding box in Hiraku Y-up world pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompositeBounds {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

impl CompositeBounds {
    pub fn width(self) -> f32 {
        (self.max_x - self.min_x).max(0.0)
    }

    pub fn height(self) -> f32 {
        (self.max_y - self.min_y).max(0.0)
    }

    /// Maps a layer positioned at Hiraku Y-up center `offset` with size `(w, h)` into
    /// top-left canvas pixel coordinates `[left, top, width, height]`.
    pub fn layer_canvas_rect(self, offset: [f32; 2], size: [f32; 2]) -> [f32; 4] {
        let half_w = size[0] * 0.5;
        let half_h = size[1] * 0.5;
        let layer_min_x = offset[0] - half_w;
        let layer_max_y = offset[1] + half_h;
        [
            layer_min_x - self.min_x,
            self.max_y - layer_max_y,
            size[0],
            size[1],
        ]
    }
}

/// Computes the exact Y-up bounding box union across all layers `(offset, [width, height])`.
pub fn compute_composite_bounds(layers: &[([f32; 2], [f32; 2])]) -> Option<CompositeBounds> {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;

    for &(offset, size) in layers {
        if size[0] <= 0.0 || size[1] <= 0.0 {
            continue;
        }
        let half_w = size[0] * 0.5;
        let half_h = size[1] * 0.5;
        min_x = min_x.min(offset[0] - half_w);
        max_x = max_x.max(offset[0] + half_w);
        min_y = min_y.min(offset[1] - half_h);
        max_y = max_y.max(offset[1] + half_h);
    }

    if !min_x.is_finite() || max_x <= min_x || max_y <= min_y {
        return None;
    }
    Some(CompositeBounds {
        min_x,
        min_y,
        max_x,
        max_y,
    })
}

/// Computes scaled display dimensions inside `stage_size` preserving aspect ratio.
pub fn compute_display_dimensions(
    image_size: UVec2,
    stage_size: Vec2,
    fit_to_stage: bool,
    zoom: f32,
) -> (f32, f32) {
    if image_size.x == 0 || image_size.y == 0 {
        return (0.0, 0.0);
    }
    let iw = image_size.x as f32;
    let ih = image_size.y as f32;
    let fit_scale = (stage_size.x / iw).min(stage_size.y / ih);
    let scale = if fit_to_stage {
        fit_scale
    } else {
        fit_scale * zoom.clamp(CHAR_MIN_ZOOM, CHAR_MAX_ZOOM)
    };
    ((iw * scale).max(1.0), (ih * scale).max(1.0))
}

struct PreparedLayer<'a> {
    source: &'a DecodedRgbaImage,
    src_rect: [f32; 4],
    dst_rect: [f32; 4],
    blend: PreviewBlendMode,
    mask: Option<CharacterPreviewMask>,
    color: [u8; 4],
}

fn srgb_to_linear_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0.0f32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let c = i as f32 / 255.0;
            *slot = if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            };
        }
        table
    })
}

fn linear_to_srgb_u8(linear: f32) -> u8 {
    let x = linear.clamp(0.0, 1.0);
    let s = if x <= 0.0031308 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (s.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Bilinearly samples a premultiplied linear RGBA texel from `src` within `src_rect = [x, y, w, h]`.
fn sample_premul_linear(
    src: &DecodedRgbaImage,
    src_rect: [f32; 4],
    u: f32,
    v: f32,
    lut: &[f32; 256],
) -> [f32; 4] {
    let [rx, ry, rw, rh] = src_rect;
    let fx = rx + (u * rw).clamp(0.5, (rw - 0.5).max(0.5)) - 0.5;
    let fy = ry + (v * rh).clamp(0.5, (rh - 0.5).max(0.5)) - 0.5;

    let x0 = (fx.floor() as i32).clamp(0, src.width.saturating_sub(1) as i32) as u32;
    let y0 = (fy.floor() as i32).clamp(0, src.height.saturating_sub(1) as i32) as u32;
    let max_x = ((rx + rw - 1.0).floor() as i32).clamp(0, src.width.saturating_sub(1) as i32) as u32;
    let max_y =
        ((ry + rh - 1.0).floor() as i32).clamp(0, src.height.saturating_sub(1) as i32) as u32;
    let x1 = (x0 + 1).min(max_x);
    let y1 = (y0 + 1).min(max_y);

    let tx = (fx - fx.floor()).clamp(0.0, 1.0);
    let ty = (fy - fy.floor()).clamp(0.0, 1.0);

    let fetch = |px: u32, py: u32| -> [f32; 4] {
        let idx = ((py * src.width + px) * 4) as usize;
        let a = src.rgba[idx + 3] as f32 / 255.0;
        if a <= 0.0 {
            return [0.0; 4];
        }
        [
            lut[src.rgba[idx] as usize] * a,
            lut[src.rgba[idx + 1] as usize] * a,
            lut[src.rgba[idx + 2] as usize] * a,
            a,
        ]
    };

    let c00 = fetch(x0, y0);
    let c10 = fetch(x1, y0);
    let c01 = fetch(x0, y1);
    let c11 = fetch(x1, y1);

    let mut out = [0.0f32; 4];
    for c in 0..4 {
        let top = c00[c] + (c10[c] - c00[c]) * tx;
        let bot = c01[c] + (c11[c] - c01[c]) * tx;
        out[c] = top + (bot - top) * ty;
    }
    out
}

/// Premultiplied linear compose matching `hiraku_sprite3d/src/sprite3d.wesl`.
fn compose_premul_pixel(dst: [f32; 4], src: [f32; 4], multiply: bool) -> [f32; 4] {
    let alpha = src[3] + dst[3] * (1.0 - src[3]);
    if multiply {
        [
            src[0] * (1.0 - dst[3]) + dst[0] * (1.0 - src[3]) + src[0] * dst[0],
            src[1] * (1.0 - dst[3]) + dst[1] * (1.0 - src[3]) + src[1] * dst[1],
            src[2] * (1.0 - dst[3]) + dst[2] * (1.0 - src[3]) + src[2] * dst[2],
            alpha,
        ]
    } else {
        [
            src[0] + dst[0] * (1.0 - src[3]),
            src[1] + dst[1] * (1.0 - src[3]),
            src[2] + dst[2] * (1.0 - src[3]),
            alpha,
        ]
    }
}

/// Pure CPU multi-layer compositor (returns straight-alpha sRGB RGBA8 buffer of size `out_w × out_h`).
pub fn composite_layers_rgba(
    layers: &[(&CharacterPreviewLayer, &DecodedRgbaImage)],
    max_dim: u32,
    backdrop: PreviewBackdrop,
) -> Result<(Vec<u8>, UVec2, UVec2), String> {
    if layers.is_empty() {
        return Err("character pose has no visible layers".to_string());
    }

    let mut layer_extents = Vec::with_capacity(layers.len());
    let mut resolved_rects = Vec::with_capacity(layers.len());
    for (layer, src) in layers {
        let rect = layer
            .rect
            .unwrap_or([0.0, 0.0, src.width as f32, src.height as f32]);
        resolved_rects.push(rect);
        layer_extents.push((layer.offset, [rect[2], rect[3]]));
    }

    let bounds = compute_composite_bounds(&layer_extents)
        .ok_or_else(|| "character layers have empty bounds".to_string())?;
    let src_w = bounds.width().ceil().max(1.0) as u32;
    let src_h = bounds.height().ceil().max(1.0) as u32;
    let scale = (max_dim as f32 / src_w.max(src_h) as f32).min(1.0);
    let out_w = ((bounds.width() * scale).round() as u32).max(1);
    let out_h = ((bounds.height() * scale).round() as u32).max(1);

    let prepared: Vec<PreparedLayer<'_>> = layers
        .iter()
        .zip(resolved_rects)
        .map(|((layer, src), src_rect)| {
            let canvas_rect = bounds.layer_canvas_rect(layer.offset, [src_rect[2], src_rect[3]]);
            PreparedLayer {
                source: src,
                src_rect,
                dst_rect: [
                    canvas_rect[0] * scale,
                    canvas_rect[1] * scale,
                    canvas_rect[2] * scale,
                    canvas_rect[3] * scale,
                ],
                blend: layer.blend,
                mask: layer.mask,
                color: layer.color,
            }
        })
        .collect();

    let lut = srgb_to_linear_lut();
    let pixel_count = (out_w as usize) * (out_h as usize);
    let mut accum = vec![[0.0f32; 4]; pixel_count];

    let has_masks = prepared.iter().any(|l| l.mask.is_some());
    let mut masks = if has_masks {
        vec![[0.0f32; 8]; pixel_count]
    } else {
        Vec::new()
    };

    for layer in &prepared {
        let [dx, dy, dw, dh] = layer.dst_rect;
        if dw <= 0.0 || dh <= 0.0 {
            continue;
        }
        let x_start = (dx.floor() as i32).clamp(0, out_w as i32) as u32;
        let x_end = ((dx + dw).ceil() as i32).clamp(0, out_w as i32) as u32;
        let y_start = (dy.floor() as i32).clamp(0, out_h as i32) as u32;
        let y_end = ((dy + dh).ceil() as i32).clamp(0, out_h as i32) as u32;

        let tint_a = layer.color[3] as f32 / 255.0;
        let tint_r = lut[layer.color[0] as usize] * tint_a;
        let tint_g = lut[layer.color[1] as usize] * tint_a;
        let tint_b = lut[layer.color[2] as usize] * tint_a;
        let multiply = layer.blend == PreviewBlendMode::Multiply;

        for py in y_start..y_end {
            let v = (py as f32 + 0.5 - dy) / dh;
            if !(0.0..=1.0).contains(&v) {
                continue;
            }
            let row_offset = (py * out_w) as usize;
            for px in x_start..x_end {
                let u = (px as f32 + 0.5 - dx) / dw;
                if !(0.0..=1.0).contains(&u) {
                    continue;
                }
                let texel = sample_premul_linear(layer.source, layer.src_rect, u, v, lut);
                if texel[3] <= 0.0 {
                    continue;
                }
                let mut sample = [
                    texel[0] * tint_r,
                    texel[1] * tint_g,
                    texel[2] * tint_b,
                    texel[3] * tint_a,
                ];
                let idx = row_offset + px as usize;
                let mut visible = true;

                if let Some(mask) = layer.mask
                    && (1..=8).contains(&mask.reference)
                {
                    let slot = (mask.reference - 1) as usize;
                    match mask.kind {
                        PreviewMaskKind::Read => {
                            let cov = masks[idx][slot];
                            sample[0] *= cov;
                            sample[1] *= cov;
                            sample[2] *= cov;
                            sample[3] *= cov;
                        }
                        PreviewMaskKind::Write => {
                            let cov = match mask.coverage {
                                PreviewMaskCoverage::Stencil => {
                                    if texel[3] > (1.0 / 255.0) {
                                        1.0
                                    } else {
                                        0.0
                                    }
                                }
                                PreviewMaskCoverage::Alpha => sample[3],
                            };
                            masks[idx][slot] = masks[idx][slot].max(cov);
                            visible = mask.visible;
                        }
                    }
                }

                if visible && sample[3] > 0.0 {
                    accum[idx] = compose_premul_pixel(accum[idx], sample, multiply);
                }
            }
        }
    }

    let out = finalize_with_backdrop(&accum, out_w, out_h, backdrop, lut);
    Ok((out, UVec2::new(out_w, out_h), UVec2::new(src_w, src_h)))
}

fn finalize_with_backdrop(
    accum: &[[f32; 4]],
    width: u32,
    height: u32,
    backdrop: PreviewBackdrop,
    lut: &[f32; 256],
) -> Vec<u8> {
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    let tile = 14u32;
    let checker_a = lut[42];
    let checker_b = lut[58];
    let dark = lut[22];
    let light = lut[224];

    for y in 0..height {
        for x in 0..width {
            let idx = (y * width + x) as usize;
            let fg = accum[idx];
            let bg_v = match backdrop {
                PreviewBackdrop::Checker => {
                    if ((x / tile) + (y / tile)) % 2 == 0 {
                        checker_a
                    } else {
                        checker_b
                    }
                }
                PreviewBackdrop::Dark => dark,
                PreviewBackdrop::Light => light,
            };
            let inv_a = 1.0 - fg[3].clamp(0.0, 1.0);
            let r = fg[0] + bg_v * inv_a;
            let g = fg[1] + bg_v * inv_a;
            let b = fg[2] + bg_v * inv_a;

            let o = idx * 4;
            out[o] = linear_to_srgb_u8(r);
            out[o + 1] = linear_to_srgb_u8(g);
            out[o + 2] = linear_to_srgb_u8(b);
            out[o + 3] = 255;
        }
    }
    out
}

fn render_character_preview_image(
    spec: &CharacterPreviewSpec,
    backdrop: PreviewBackdrop,
    cache: &mut DecodedImageCache,
) -> Result<(Image, UVec2), String> {
    let needed = spec.layers.len().max(MAX_CACHED_SOURCE_IMAGES);
    for layer in &spec.layers {
        let _ = cache.get_or_load_with_capacity(&layer.image_path, needed)?;
    }
    let mut borrowed: Vec<(&CharacterPreviewLayer, &DecodedRgbaImage)> =
        Vec::with_capacity(spec.layers.len());
    for layer in &spec.layers {
        let img = cache.entries.get(&layer.image_path).ok_or_else(|| {
            format!(
                "layer image `{}` was evicted before composition",
                layer.image_path.display()
            )
        })?;
        borrowed.push((layer, img));
    }
    let (rgba, out_size, src_size) =
        composite_layers_rgba(&borrowed, MAX_COMPOSITE_DIM, backdrop)?;
    Ok((make_bevy_ui_image(rgba, out_size), src_size))
}

fn render_texture_preview_image(
    spec: &TexturePreviewSpec,
    backdrop: PreviewBackdrop,
    cache: &mut DecodedImageCache,
) -> Result<(Image, UVec2), String> {
    let _ = cache.get_or_load(&spec.image_path)?;
    let src = cache
        .entries
        .get(&spec.image_path)
        .expect("preloaded texture source image");
    let single_layer = CharacterPreviewLayer {
        part_id: spec.texture_id.clone(),
        slot_name: None,
        texture_id: spec.texture_id.clone(),
        image_path: spec.image_path.clone(),
        rect: spec.rect,
        offset: [0.0, 0.0],
        layer: 0.0,
        blend: PreviewBlendMode::Normal,
        mask: None,
        color: [255, 255, 255, 255],
    };
    let (rgba, out_size, src_size) =
        composite_layers_rgba(&[(&single_layer, src)], MAX_TEXTURE_LIGHTBOX_DIM, backdrop)?;
    Ok((make_bevy_ui_image(rgba, out_size), src_size))
}

fn make_bevy_ui_image(rgba: Vec<u8>, size: UVec2) -> Image {
    let mut image = Image::new(
        Extent3d {
            width: size.x,
            height: size.y,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        rgba,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::linear();
    image
}

// ---------------------------------------------------------------------------
// HKS Snippet Generation & Cross-Module Actor Discovery
// ---------------------------------------------------------------------------

fn escape_hks_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn find_bound_actor_var_in_project(project: &EditorProject, character_id: &str) -> Option<String> {
    let active_source = project.active_doc().map(|doc| doc.source.as_str());
    let mut docs: Vec<(&str, &str)> = project
        .documents
        .iter()
        .map(|(path, doc)| (path.as_str(), doc.source.as_str()))
        .collect();
    docs.sort_by_key(|(path, _)| *path);
    find_bound_actor_var_in_sources(active_source, docs, character_id)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ParsedModuleBinding {
    Alias {
        alias: String,
        target_suffix: String,
    },
    Destructure {
        names: Vec<String>,
        target_suffix: String,
    },
}

fn normalize_at_binding_suffix(rhs: &str) -> Option<String> {
    let at_rest = rhs.trim().strip_prefix('@')?;
    let cleaned = at_rest
        .split("//")
        .next()
        .unwrap_or(at_rest)
        .trim()
        .trim_end_matches(';');
    let stripped = cleaned
        .strip_prefix("root.")
        .or_else(|| cleaned.strip_prefix("super."))
        .unwrap_or(cleaned);
    (!stripped.is_empty()).then(|| stripped.to_owned())
}

fn parse_module_bindings(source: &str) -> Vec<ParsedModuleBinding> {
    let mut out = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("let ") else {
            continue;
        };
        let Some((lhs, rhs)) = rest.split_once('=') else {
            continue;
        };
        let Some(target_suffix) = normalize_at_binding_suffix(rhs) else {
            continue;
        };
        let lhs = lhs.trim();
        if let Some(inner) = lhs.strip_prefix(".{").and_then(|s| s.strip_suffix('}')) {
            let names: Vec<String> = inner
                .split(',')
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            if !names.is_empty() {
                out.push(ParsedModuleBinding::Destructure {
                    names,
                    target_suffix,
                });
            }
        } else if !lhs.is_empty()
            && lhs.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            out.push(ParsedModuleBinding::Alias {
                alias: lhs.to_owned(),
                target_suffix,
            });
        }
    }
    out
}

fn module_matches_suffix(path: &str, suffix: &str) -> bool {
    let Ok(canonical) = hiraku_script::project::canonical_module_name(path) else {
        return false;
    };
    canonical == suffix || canonical.ends_with(&format!(".{suffix}"))
}

fn match_char_binding_line(line: &str, character_id: &str, exported_only: bool) -> Option<String> {
    let trimmed = line.trim();
    let rest = trimmed
        .strip_prefix("global let ")
        .or_else(|| trimmed.strip_prefix("global var "))
        .or_else(|| (!exported_only).then(|| trimmed.strip_prefix("let ")).flatten())
        .or_else(|| (!exported_only).then(|| trimmed.strip_prefix("var ")).flatten())?;
    let (lhs, rhs) = rest.split_once('=')?;
    let var_name = lhs.split(':').next().unwrap_or(lhs).trim();
    if var_name.is_empty()
        || !var_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    let rhs_trimmed = rhs.trim();
    let call_rest = rhs_trimmed.strip_prefix("char")?.trim_start();
    let args = call_rest.strip_prefix('(')?;
    let expected_lit = format!("\"{}\"", escape_hks_string(character_id));
    if args.trim_start().starts_with(&expected_lit) {
        return Some(var_name.to_string());
    }
    None
}

/// Resolves an actor variable name bound to `char("<character_id>")` across the active script
/// and all loaded project modules.
pub fn find_bound_actor_var_in_sources<'a>(
    active_source: Option<&str>,
    project_sources: impl IntoIterator<Item = (&'a str, &'a str)>,
    character_id: &str,
) -> Option<String> {
    if let Some(src) = active_source
        && let Some(var) = find_bound_actor_var(src, character_id)
    {
        return Some(var);
    }

    let docs: Vec<(&str, &str)> = project_sources.into_iter().collect();

    if let Some(src) = active_source {
        let bindings = parse_module_bindings(src);
        if !bindings.is_empty() {
            for &(path, doc_src) in &docs {
                for binding in &bindings {
                    match binding {
                        ParsedModuleBinding::Destructure {
                            names,
                            target_suffix,
                        } if module_matches_suffix(path, target_suffix) => {
                            for line in doc_src.lines() {
                                if let Some(var) = match_char_binding_line(line, character_id, true)
                                    && names.iter().any(|n| n == &var)
                                {
                                    return Some(var);
                                }
                            }
                        }
                        ParsedModuleBinding::Alias {
                            alias,
                            target_suffix,
                        } if module_matches_suffix(path, target_suffix) => {
                            for line in doc_src.lines() {
                                if let Some(var) = match_char_binding_line(line, character_id, true)
                                {
                                    return Some(format!("{alias}.{var}"));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    for &(_path, doc_src) in &docs {
        for line in doc_src.lines() {
            if let Some(var) = match_char_binding_line(line, character_id, true) {
                return Some(var);
            }
        }
    }

    None
}

/// Scans `script_source` for a binding like `let hero = char("hero_id")` or
/// `global let hero = char("hero_id")` and returns the bound identifier (`"hero"`).
pub fn find_bound_actor_var(script_source: &str, character_id: &str) -> Option<String> {
    for line in script_source.lines() {
        if let Some(var) = match_char_binding_line(line, character_id, false) {
            return Some(var);
        }
    }
    None
}

/// Generates a full fluent HKS chain with optional `.at(...)`, `.scale(...)`, and `.show()`.
pub fn format_character_hks_chain(
    character_id: &str,
    bound_var: Option<&str>,
    poses: &[String],
    opts: HksChainOptions,
) -> String {
    format_character_hks_chain_with_motion(character_id, bound_var, poses, None, opts)
}

/// Generates a full fluent HKS chain with optional `.motion(...)`, `.at(...)`, `.scale(...)`, and `.show()`.
pub fn format_character_hks_chain_with_motion(
    character_id: &str,
    bound_var: Option<&str>,
    poses: &[String],
    motion: Option<&str>,
    opts: HksChainOptions,
) -> String {
    let mut out = match bound_var {
        Some(var) if !var.is_empty() => var.to_string(),
        _ => format!("char(\"{}\")", escape_hks_string(character_id)),
    };
    for pose in poses {
        out.push_str(&format!(".pose(\"{}\")", escape_hks_string(pose)));
    }
    if let Some(m) = motion.filter(|m| !m.trim().is_empty()) {
        out.push_str(&format!(".motion(\"{}\")", escape_hks_string(m)));
    }
    if let Some(slot) = opts.placement.hks_arg() {
        out.push_str(&format!(".at({slot})"));
    }
    if let Some(scale) = opts.scale.hks_value() {
        out.push_str(&format!(".scale({scale})"));
    }
    if opts.include_show
        || (poses.is_empty()
            && motion.is_none()
            && opts.placement == HksPlacementPreset::None
            && opts.scale == HksScalePreset::None)
    {
        out.push_str(".show()");
    }
    out
}

/// Generates a clean HKS statement for showing a texture/background/CG asset.
pub fn format_texture_hks_snippet(texture_id: &str) -> String {
    let escaped = escape_hks_string(texture_id);
    if texture_id.starts_with("cg/") {
        format!("cg(\"{escaped}\").show()")
    } else {
        format!("bg(\"{escaped}\").show()")
    }
}

/// Inserts a raw HKS statement line immediately after `after_item` (preserving indentation),
/// or appends cleanly to the end of `source`.
pub fn insert_raw_snippet_after(
    source: &str,
    after_item: Option<&CommandItem>,
    snippet: &str,
) -> String {
    let Some(item) = after_item else {
        let mut out = source.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(snippet);
        out.push('\n');
        return out;
    };

    let line_end = source[item.span.end..]
        .find('\n')
        .map(|i| item.span.end + i + 1)
        .unwrap_or(source.len());
    let indent_str = "    ".repeat(item.indent);
    let indented = snippet
        .lines()
        .map(|l| format!("{indent_str}{l}"))
        .collect::<Vec<_>>()
        .join("\n");

    let mut out = String::with_capacity(source.len() + indented.len() + 2);
    out.push_str(&source[..line_end]);
    if line_end == source.len() && !source.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&indented);
    out.push('\n');
    out.push_str(&source[line_end..]);
    out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::parse_command_list;

    fn solid_rgba(w: u32, h: u32, rgba: [u8; 4]) -> DecodedRgbaImage {
        let mut buf = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            buf.extend_from_slice(&rgba);
        }
        DecodedRgbaImage {
            width: w,
            height: h,
            rgba: buf,
        }
    }

    fn make_layer(
        id: &str,
        offset: [f32; 2],
        rect: Option<[f32; 4]>,
        layer: f32,
        blend: PreviewBlendMode,
        mask: Option<CharacterPreviewMask>,
        color: [u8; 4],
    ) -> CharacterPreviewLayer {
        CharacterPreviewLayer {
            part_id: id.into(),
            slot_name: None,
            texture_id: id.into(),
            image_path: PathBuf::from(format!("{id}.png")),
            rect,
            offset,
            layer,
            blend,
            mask,
            color,
        }
    }

    #[test]
    fn compute_composite_bounds_maps_y_up_offsets_to_top_left_canvas() {
        let bounds = compute_composite_bounds(&[
            ([0.0, 0.0], [100.0, 200.0]),
            ([10.0, 100.0], [40.0, 40.0]),
        ])
        .expect("valid bounds");
        assert_eq!(bounds.min_x, -50.0);
        assert_eq!(bounds.max_x, 50.0);
        assert_eq!(bounds.min_y, -100.0);
        assert_eq!(bounds.max_y, 120.0);
        assert_eq!(bounds.width(), 100.0);
        assert_eq!(bounds.height(), 220.0);

        let head_rect = bounds.layer_canvas_rect([10.0, 100.0], [40.0, 40.0]);
        assert_eq!(head_rect, [40.0, 0.0, 40.0, 40.0]);

        let body_rect = bounds.layer_canvas_rect([0.0, 0.0], [100.0, 200.0]);
        assert_eq!(body_rect, [0.0, 20.0, 100.0, 200.0]);
    }

    #[test]
    fn composite_layers_applies_atlas_rect_stencil_mask_and_multiply_blend() {
        let base_img = solid_rgba(8, 8, [255, 255, 255, 255]);
        let base_layer = make_layer(
            "base",
            [0.0, 0.0],
            None,
            1.0,
            PreviewBlendMode::Normal,
            None,
            [255, 255, 255, 255],
        );

        let mut mask_writer_img = solid_rgba(8, 8, [0, 0, 0, 0]);
        for y in 0..8 {
            for x in 0..4 {
                let i = ((y * 8 + x) * 4) as usize;
                mask_writer_img.rgba[i..i + 4].copy_from_slice(&[200, 0, 0, 255]);
            }
        }
        let writer_layer = make_layer(
            "eyes",
            [0.0, 0.0],
            None,
            2.0,
            PreviewBlendMode::Normal,
            Some(CharacterPreviewMask {
                kind: PreviewMaskKind::Write,
                reference: 1,
                visible: true,
                coverage: PreviewMaskCoverage::Stencil,
            }),
            [255, 255, 255, 255],
        );

        let reader_img = solid_rgba(8, 8, [0, 0, 255, 255]);
        let reader_layer = make_layer(
            "hair_clip",
            [0.0, 0.0],
            None,
            3.0,
            PreviewBlendMode::Normal,
            Some(CharacterPreviewMask {
                kind: PreviewMaskKind::Read,
                reference: 1,
                visible: true,
                coverage: PreviewMaskCoverage::Stencil,
            }),
            [255, 255, 255, 255],
        );

        let (rgba, out_size, src_size) = composite_layers_rgba(
            &[
                (&base_layer, &base_img),
                (&writer_layer, &mask_writer_img),
                (&reader_layer, &reader_img),
            ],
            64,
            PreviewBackdrop::Dark,
        )
        .expect("composite succeeds");
        assert_eq!(out_size, UVec2::new(8, 8));
        assert_eq!(src_size, UVec2::new(8, 8));

        let left_px = ((4 * 8 + 1) * 4) as usize;
        assert_eq!(&rgba[left_px..left_px + 4], &[0, 0, 255, 255]);

        let right_px = ((4 * 8 + 6) * 4) as usize;
        assert_eq!(&rgba[right_px..right_px + 4], &[255, 255, 255, 255]);
    }

    #[test]
    fn hks_snippet_generation_and_actor_var_detection() {
        let script = r#"
let speaker = char("actor_a")
bg("bg/room").show()
"#;
        assert_eq!(
            find_bound_actor_var(script, "actor_a").as_deref(),
            Some("speaker")
        );
        assert_eq!(find_bound_actor_var(script, "actor_b"), None);

        assert_eq!(
            format_character_hks_chain("actor_a", Some("speaker"), &[], HksChainOptions::default()),
            "speaker.show()"
        );
        assert_eq!(
            format_character_hks_chain(
                "actor_a",
                Some("speaker"),
                &["Smile".into(), "ArmR2".into()],
                HksChainOptions::default(),
            ),
            r#"speaker.pose("Smile").pose("ArmR2").show()"#
        );
        assert_eq!(
            format_character_hks_chain(
                "actor_a",
                Some("speaker"),
                &["Smile".into()],
                HksChainOptions {
                    include_show: false,
                    placement: HksPlacementPreset::Left,
                    scale: HksScalePreset::S075,
                }
            ),
            r#"speaker.pose("Smile").at(.left).scale(0.75)"#
        );
        assert_eq!(
            format_character_hks_chain(
                "actor_b",
                None,
                &["Default".into()],
                HksChainOptions::default(),
            ),
            r#"char("actor_b").pose("Default").show()"#
        );
        assert_eq!(
            format_texture_hks_snippet("bg/courtyard"),
            r#"bg("bg/courtyard").show()"#
        );
        assert_eq!(
            format_texture_hks_snippet("cg/ending_01"),
            r#"cg("cg/ending_01").show()"#
        );
    }

    #[test]
    fn cross_module_actor_var_discovery_supports_first_class_modules_and_globals() {
        let cast_module = r#"
global let protagonist = char("actor_a")
global let sidekick = char("actor_b")
let private_helper = char("actor_d")
"#;
        let unrelated_script = r#"
let private_npc = char("actor_c")
"#;
        let active_destructure = r#"
let .{ protagonist, sidekick } = @cast

bg("bg/room").show()
"#;
        let active_alias = r#"
let cast = @scripts.cast
"#;
        let active_local_override = r#"
let .{ protagonist } = @cast
let custom_ref = char("actor_a")
"#;
        let active_no_binding = r#"
bg("bg/room").show()
"#;

        let project_docs = [
            ("scripts/cast.hks", cast_module),
            ("scripts/other.hks", unrelated_script),
        ];

        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_destructure), project_docs, "actor_a")
                .as_deref(),
            Some("protagonist")
        );
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_destructure), project_docs, "actor_b")
                .as_deref(),
            Some("sidekick")
        );
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_alias), project_docs, "actor_b")
                .as_deref(),
            Some("cast.sidekick")
        );
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_local_override), project_docs, "actor_a")
                .as_deref(),
            Some("custom_ref")
        );
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_no_binding), project_docs, "actor_a")
                .as_deref(),
            Some("protagonist")
        );
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_no_binding), project_docs, "actor_c"),
            None
        );
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_destructure), project_docs, "actor_d"),
            None
        );
    }

    #[test]
    fn insert_raw_snippet_preserves_indentation_after_selected_command() {
        let src = "choice {\n    option(\"Go\") {\n        \"Narrator\": \"Line 1\"\n    }\n}\n";
        let (items, _) = parse_command_list(src);
        let dialogue = items
            .iter()
            .find(|c| {
                c.kind == crate::model::CommandKind::Dialogue && c.raw_source.contains("Line 1")
            })
            .expect("dialogue command");
        let next = insert_raw_snippet_after(
            src,
            Some(dialogue),
            r#"char("actor_a").pose("Smile").show()"#,
        );
        assert!(
            next.contains(
                "        \"Narrator\": \"Line 1\"\n        char(\"actor_a\").pose(\"Smile\").show()\n"
            ),
            "unexpected inserted source:\n{next}"
        );
    }

    #[test]
    fn cursor_anchored_zoom_has_zero_drift_during_coupled_animation() {
        let mut zoom = 1.0_f32;
        let mut pan = Vec2::new(20.0, -15.0);
        let anchor = Vec2::new(140.0, -95.0);
        let image_pt_before = (anchor - pan) / zoom;

        let (target_zoom, target_pan) = apply_cursor_anchored_zoom(zoom, pan, anchor, 2.4);
        let image_pt_target = (anchor - target_pan) / target_zoom;
        assert!((image_pt_before - image_pt_target).length() < 1e-4);

        for _ in 0..40 {
            let (nz, np, anim) = step_coupled_preview_zoom(zoom, target_zoom, pan, target_pan, 1.0 / 60.0);
            zoom = nz;
            pan = np;
            let image_pt_now = (anchor - pan) / zoom;
            assert!(
                (image_pt_before - image_pt_now).length() < 1e-3,
                "anchor drifted during frame: before={image_pt_before:?} now={image_pt_now:?}"
            );
            if !anim {
                break;
            }
        }
        assert!((zoom - target_zoom).abs() < 1e-3);
        assert!((pan - target_pan).length() < 0.25);
    }

    #[test]
    fn frame_zero_relative_layout_and_window_fallback_when_stage_is_unmeasured() {
        use bevy::{
            app::{HierarchyPropagatePlugin, PropagateSet},
            camera::{ComputedCameraValues, RenderTargetInfo},
            text::{FontCx, RemSize},
            ui::{
                ComputedUiRenderTargetInfo, ComputedUiTargetCamera, UiScale, ui_layout_system,
                ui_surface::UiSurface, update::propagate_ui_target_cameras,
            },
            window::PrimaryWindow,
        };

        // 1. Verify window-derived fallback stage geometry when `CharStageViewport`
        // `ComputedNode` is `(0, 0)` on Frame 0 of switching into the Characters workspace tab.
        let (docked_outer, docked_inner) = resolve_stage_viewport_dimensions(
            Some(Vec2::ZERO),
            Some(Vec2::new(1760.0, 980.0)),
            false,
        );
        assert_eq!(docked_outer, Vec2::new(1064.0, 868.0));
        assert_eq!(docked_inner, Vec2::new(1036.0, 840.0));

        let (detached_outer, detached_inner) = resolve_stage_viewport_dimensions(
            None,
            Some(Vec2::new(1360.0, 840.0)),
            true,
        );
        assert_eq!(detached_outer, Vec2::new(664.0, 754.0));
        assert_eq!(detached_inner, Vec2::new(636.0, 726.0));

        let (clamped_outer, clamped_inner) = resolve_stage_viewport_dimensions(
            Some(Vec2::ZERO),
            Some(Vec2::new(800.0, 240.0)),
            false,
        );
        assert_eq!(clamped_outer, Vec2::new(298.0, 188.0));
        assert_eq!(clamped_inner, Vec2::new(270.0, 160.0));

        let (measured_outer, measured_inner) = resolve_stage_viewport_dimensions(
            Some(Vec2::new(920.0, 700.0)),
            Some(Vec2::new(1760.0, 980.0)),
            false,
        );
        assert_eq!(measured_outer, Vec2::new(920.0, 700.0));
        assert_eq!(measured_inner, Vec2::new(892.0, 672.0));

        // 2. Build a real Bevy UI + Taffy layout app starting on `WorkbenchWorkspaceTab::Story`
        // (where `WorkbenchCharactersBody` is `Display::None` so `CharStageViewport`
        // `ComputedNode::size()` is `(0, 0)`), then switch to `Characters` and verify Frame 0
        // `PositionType::Relative` offsets (`left == pan.x`, `top == pan.y`), window-derived
        // `disp_w × disp_h`, mutual exclusion of `CharCanvasImage` and `CharEmptyLabel`, and
        // zoomed-in `disp_w > stage_outer.x` never expanding `CharStageViewport`.
        let mut demo_project = EditorProject::load_embedded_demo();
        let live_doc = CharacterDocument::new_with_kind("hero_live", ActorKind::Video);
        demo_project
            .psd_overlay
            .insert_text("characters/hero_live.char.hson", &live_doc.to_hson());
        let mut composer_state = CharacterComposerState::default();
        composer_state.loaded_char_id = Some("hero_live".to_string());
        composer_state.doc = Some(live_doc);

        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
            HierarchyPropagatePlugin::<ComputedUiTargetCamera>::new(PostUpdate),
            HierarchyPropagatePlugin::<ComputedUiRenderTargetInfo>::new(PostUpdate),
        ))
        .init_asset::<Image>()
        .init_resource::<Time>()
        .init_resource::<UiSurface>()
        .init_resource::<UiScale>()
        .init_resource::<FontCx>()
        .init_resource::<RemSize>()
        .insert_resource(AppViewMode::Workbench)
        .insert_resource(WorkbenchWorkspaceTab::Story)
        .init_resource::<MultiWindowManager>()
        .insert_resource(demo_project)
        .insert_resource(composer_state)
        .init_resource::<CharacterPreviewState>()
        .init_resource::<CharacterPreviewTarget>()
        .init_resource::<VideoCharacterPreviewOutput>()
        .init_resource::<GltfCharacterPreviewOutput>()
        .add_message::<RequestRedraw>()
        .add_systems(
            Update,
            (
                sync_characters_workspace_ui,
                sync_character_preview_target,
                sync_live_character_preview_canvas,
                animate_character_canvas_transform,
            )
                .chain(),
        )
        .add_systems(
            PostUpdate,
            (
                propagate_ui_target_cameras
                    .before(PropagateSet::<ComputedUiTargetCamera>::default())
                    .before(PropagateSet::<ComputedUiRenderTargetInfo>::default()),
                ui_layout_system
                    .after(PropagateSet::<ComputedUiTargetCamera>::default())
                    .after(PropagateSet::<ComputedUiRenderTargetInfo>::default()),
            ),
        );

        let mut primary_win = Window::default();
        primary_win.resolution.set_physical_resolution(1760, 980);
        primary_win.resolution.set_scale_factor(1.0);
        app.world_mut().spawn((primary_win, PrimaryWindow));

        let cam_ent = app
            .world_mut()
            .spawn((
                Camera2d,
                Camera {
                    computed: ComputedCameraValues {
                        target_info: Some(RenderTargetInfo {
                            physical_size: UVec2::new(1760, 980),
                            scale_factor: 1.0,
                        }),
                        ..default()
                    },
                    ..default()
                },
            ))
            .id();

        let dummy_img = make_bevy_ui_image(vec![255; 16], UVec2::new(2, 2));
        let dummy_handle = app.world_mut().resource_mut::<Assets<Image>>().add(dummy_img);

        // Mirror the exact Workbench -> Characters tab chrome hierarchy:
        // top toolbar (40px) + Characters body (padding 6px -> 330px left, center w/ 1px border
        // & 34px header + CharStageViewport w/ 14px padding, 340px right) + status bar (24px).
        let workbench_root = app
            .world_mut()
            .spawn((
                Node {
                    width: px(1760),
                    height: px(980),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    align_items: AlignItems::Stretch,
                    ..default()
                },
                UiTargetCamera(cam_ent),
            ))
            .id();
        let top_bar = app
            .world_mut()
            .spawn(Node {
                width: percent(100),
                height: px(40),
                flex_shrink: 0.0,
                ..default()
            })
            .id();
        let chars_body = app
            .world_mut()
            .spawn(Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(0),
                display: Display::None,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Stretch,
                padding: UiRect::all(px(6)),
                overflow: Overflow::clip(),
                ..default()
            })
            .id();
        let status_bar = app
            .world_mut()
            .spawn(Node {
                width: percent(100),
                height: px(24),
                flex_shrink: 0.0,
                ..default()
            })
            .id();
        app.world_mut()
            .entity_mut(workbench_root)
            .add_children(&[top_bar, chars_body, status_bar]);

        let ws_root = app
            .world_mut()
            .spawn((
                Node {
                    width: percent(100),
                    height: percent(100),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Stretch,
                    column_gap: px(6),
                    overflow: Overflow::clip(),
                    ..default()
                },
                CharactersWorkspaceRoot,
            ))
            .id();
        app.world_mut().entity_mut(chars_body).add_child(ws_root);

        let left_pane = app
            .world_mut()
            .spawn(Node {
                width: px(330),
                flex_shrink: 0.0,
                height: percent(100),
                ..default()
            })
            .id();
        let center_pane = app
            .world_mut()
            .spawn(Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(300),
                height: percent(100),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                border: UiRect::all(px(1)),
                overflow: Overflow::clip(),
                ..default()
            })
            .id();
        let right_pane = app
            .world_mut()
            .spawn(Node {
                width: px(340),
                flex_shrink: 0.0,
                height: percent(100),
                ..default()
            })
            .id();
        app.world_mut()
            .entity_mut(ws_root)
            .add_children(&[left_pane, center_pane, right_pane]);

        let canvas_hdr = app
            .world_mut()
            .spawn(Node {
                width: percent(100),
                height: px(34),
                flex_shrink: 0.0,
                ..default()
            })
            .id();
        let stage_ent = app
            .world_mut()
            .spawn((
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    overflow: Overflow::clip(),
                    padding: UiRect::all(px(14)),
                    ..default()
                },
                CharStageViewport,
            ))
            .id();
        app.world_mut()
            .entity_mut(center_pane)
            .add_children(&[canvas_hdr, stage_ent]);

        let img_ent = app
            .world_mut()
            .spawn((
                Node {
                    position_type: PositionType::Relative,
                    left: px(0),
                    top: px(0),
                    width: px(0),
                    height: px(0),
                    flex_shrink: 0.0,
                    display: Display::None,
                    ..default()
                },
                ImageNode::default(),
                CharCanvasImage,
            ))
            .id();
        let empty_ent = app
            .world_mut()
            .spawn((Node::default(), Text::new("Empty"), CharEmptyLabel))
            .id();
        app.world_mut()
            .entity_mut(stage_ent)
            .add_children(&[img_ent, empty_ent]);

        // Run one frame on the Story tab: `chars_body` is `Display::None`, so `CharStageViewport`
        // `ComputedNode::size()` is `(0, 0)`.
        app.update();
        assert_eq!(
            app.world().get::<ComputedNode>(stage_ent).unwrap().size(),
            Vec2::ZERO
        );

        // Configure a live 700×1400 character preview with pan = (24, -16) and switch to the
        // Characters tab on Frame 0 (while `CharStageViewport` `ComputedNode` is still `(0, 0)`
        // during `Update`, before `PostUpdate` runs Taffy layout).
        let pan = Vec2::new(24.0, -16.0);
        {
            let proj_root = app.world().resource::<EditorProject>().root.clone();
            let proj_rev = app.world().resource::<EditorProject>().revision;
            let mut st = app.world_mut().resource_mut::<CharacterPreviewState>();
            st.last_target_root = Some(proj_root.clone());
            st.last_project_revision = proj_rev;
            st.selected_character = Some("hero_live".into());
            st.active_actor_kind = ActorKind::Video;
            st.fit_to_stage = true;
            st.zoom = 1.0;
            st.target_zoom = 1.0;
            st.pan = pan;
            st.target_pan = pan;
            st.ui_dirty = false;
            st.render_dirty = false;

            *app.world_mut().resource_mut::<CharacterPreviewTarget>() = CharacterPreviewTarget {
                active: true,
                project_root: proj_root,
                character_id: Some("hero_live".into()),
                kind: ActorKind::Video,
                ..default()
            };
            *app.world_mut().resource_mut::<VideoCharacterPreviewOutput>() =
                VideoCharacterPreviewOutput {
                    handle: Some(dummy_handle.clone()),
                    size: UVec2::new(700, 1400),
                    source_size: UVec2::new(700, 1400),
                    status: None,
                    active_clip: None,
                    playing: true,
                };
            app.world_mut()
                .entity_mut(chars_body)
                .get_mut::<Node>()
                .unwrap()
                .display = Display::Flex;
            *app.world_mut().resource_mut::<WorkbenchWorkspaceTab>() =
                WorkbenchWorkspaceTab::Characters;
        }

        // Frame 0: `Update` runs BEFORE Taffy measures `CharStageViewport`, then `PostUpdate`
        // runs Taffy on the newly visible Characters tab.
        app.update();

        let img_node = app.world().get::<Node>(img_ent).unwrap();
        let empty_node = app.world().get::<Node>(empty_ent).unwrap();
        assert_eq!(img_node.display, Display::Flex);
        assert_eq!(empty_node.display, Display::None);
        assert_eq!(img_node.position_type, PositionType::Relative);
        assert_eq!(img_node.flex_shrink, 0.0);
        assert_eq!(img_node.left, px(pan.x));
        assert_eq!(img_node.top, px(pan.y));
        // Window-derived fallback stage inner size is 1036×840, fitting 700×1400 at 0.6x -> 420×840
        // on Frame 0 (zero 1-frame scale pop vs Frame 1!).
        match img_node.width {
            Val::Px(w) => assert!((w - 420.0).abs() < 1e-3, "expected ~420px width, got {w}"),
            other => panic!("expected Val::Px width, got {other:?}"),
        }
        match img_node.height {
            Val::Px(h) => assert!((h - 840.0).abs() < 1e-3, "expected ~840px height, got {h}"),
            other => panic!("expected Val::Px height, got {other:?}"),
        }

        let stage_computed = app.world().get::<ComputedNode>(stage_ent).unwrap();
        assert_eq!(stage_computed.size(), Vec2::new(1064.0, 868.0));

        let stage_center = app
            .world()
            .get::<UiGlobalTransform>(stage_ent)
            .unwrap()
            .to_scale_angle_translation()
            .2;
        let img_center_frame0 = app
            .world()
            .get::<UiGlobalTransform>(img_ent)
            .unwrap()
            .to_scale_angle_translation()
            .2;
        assert!(
            (img_center_frame0 - (stage_center + pan)).length() < 0.5,
            "Frame 0 image center {img_center_frame0:?} must equal stage center + pan {:?}",
            stage_center + pan
        );

        // Frame 1: verify zero position jump and zero scale change from Frame 0 -> Frame 1.
        app.update();
        let img_center_frame1 = app
            .world()
            .get::<UiGlobalTransform>(img_ent)
            .unwrap()
            .to_scale_angle_translation()
            .2;
        assert!(
            (img_center_frame1 - img_center_frame0).length() < 1e-3,
            "image jumped between Frame 0 ({img_center_frame0:?}) and Frame 1 ({img_center_frame1:?})"
        );

        // 3. Zoom way in (`disp_w = 2520 > stage_outer.x = 1064`) and verify `CharStageViewport`
        // NEVER expands beyond `1064 × 868` while `CharCanvasImage` keeps its full zoomed size.
        {
            let mut st = app.world_mut().resource_mut::<CharacterPreviewState>();
            st.fit_to_stage = false;
            st.zoom = 6.0;
            st.target_zoom = 6.0;
            st.canvas_transform_dirty = true;
        }
        app.update();

        let stage_zoomed = app.world().get::<ComputedNode>(stage_ent).unwrap().size();
        let img_zoomed = app.world().get::<ComputedNode>(img_ent).unwrap().size();
        assert_eq!(
            stage_zoomed,
            Vec2::new(1064.0, 868.0),
            "zoomed-in Relative CharCanvasImage must never expand CharStageViewport"
        );
        assert!(
            (img_zoomed - Vec2::new(2520.0, 5040.0)).length() < 0.5,
            "expected zoomed image size ~2520×5040, got {img_zoomed:?}"
        );
    }
}
