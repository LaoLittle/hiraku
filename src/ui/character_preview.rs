//! Floating, draggable **Character & Asset Preview** panel (standing-art立绘 & texture previewer).
//!
//! Built with Bevy 0.20 `bsn!`, `bevy_feathers`, and `ImageNode`.
//! - Uses `hiraku_engine::authoring::AuthoringPreviewCatalog` so pose composition (`basis`,
//!   recursive `expressions`, slot overrides/clears, `offset`, `layer`, `mask`, `blend`, `color`,
//!   and atlas `rect`) matches runtime rendering 1:1.
//! - Supports stacking multiple `.pose(...)` layers in order, live CPU alpha/multiply/mask
//!   compositing with bounded decoded-atlas caching, zoom/fit & backdrop controls,
//!   live HKS snippet generation with Copy + Insert into Script, and standalone Texture/Background
//!   previewing (invokable from the Asset Browser via `PreviewRequest`).

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use bevy::{
    asset::RenderAssetUsages,
    clipboard::Clipboard,
    feathers::{
        constants::{fonts, size},
        controls::{ButtonVariant, FeathersButton, FeathersToolButton},
        display::caption,
    },
    image::{CompressedImageFormats, ImageSampler, ImageType},
    input::mouse::{MouseMotion, MouseScrollUnit, MouseWheel},
    input_focus::InputFocus,
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
    text::{EditableText, FontSourceTemplate},
    ui_widgets::Activate,
    window::{PrimaryWindow, RequestRedraw, SystemCursorIcon},
};
use hiraku_engine::authoring::{
    AuthoringPreviewCatalog, CharacterPoseGroup, CharacterPreviewLayer, CharacterPreviewMask,
    CharacterPreviewSpec, PreviewBlendMode, PreviewMaskCoverage, PreviewMaskKind,
    TexturePreviewSpec,
};

use crate::icons::{self, Icon};
use crate::layout::Tooltip;
use crate::model::{CommandItem, EditorProject};
use crate::theme::colors;

const PREVIEW_WIN_W: f32 = 860.0;
const PREVIEW_WIN_H: f32 = 620.0;
const PREVIEW_STAGE_W: f32 = 430.0;
const PREVIEW_STAGE_H: f32 = 470.0;
const MAX_COMPOSITE_DIM: u32 = 1024;
const MAX_CACHED_SOURCE_IMAGES: usize = 6;

/// Cross-panel message allowing the toolbar or Asset Browser to open the Character & Asset Previewer.
#[derive(Message, Clone, Debug)]
pub enum PreviewRequest {
    /// Open the previewer focused on a character ID with an optional initial pose stack.
    Character {
        character_id: String,
        poses: Vec<String>,
    },
    /// Open the previewer focused on a texture/background/CG catalog ID.
    Texture { texture_id: String },
    /// Toggle preview window visibility.
    Toggle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreviewMode {
    #[default]
    Character,
    Texture,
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

        while self.lru.len() >= MAX_CACHED_SOURCE_IMAGES {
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

/// Persistent editor state for the floating Character & Asset Preview window.
#[derive(Resource)]
pub struct CharacterPreviewState {
    pub open: bool,
    pub mode: PreviewMode,
    pub selected_character: Option<String>,
    pub selected_poses: Vec<String>,
    pub selected_pose_category: String,
    pub selected_texture: Option<String>,
    pub backdrop: PreviewBackdrop,
    pub fit_to_stage: bool,
    pub zoom: f32,
    pub composite_handle: Option<Handle<Image>>,
    pub composite_size: UVec2,
    pub composite_source_size: UVec2,
    pub composite_layer_count: usize,
    pub status_message: Option<String>,
    pub current_snippet: String,
    catalog: Option<AuthoringPreviewCatalog>,
    catalog_root: Option<PathBuf>,
    image_cache: DecodedImageCache,
    dragging: bool,
    position: Option<Vec2>,
    last_project_revision: u64,
    ui_dirty: bool,
    render_dirty: bool,
    copied_feedback_frames: u32,
}

impl Default for CharacterPreviewState {
    fn default() -> Self {
        Self {
            open: false,
            mode: PreviewMode::Character,
            selected_character: None,
            selected_poses: Vec::new(),
            selected_pose_category: "All".to_string(),
            selected_texture: None,
            backdrop: PreviewBackdrop::Checker,
            fit_to_stage: true,
            zoom: 1.0,
            composite_handle: None,
            composite_size: UVec2::ZERO,
            composite_source_size: UVec2::ZERO,
            composite_layer_count: 0,
            status_message: None,
            current_snippet: String::new(),
            catalog: None,
            catalog_root: None,
            image_cache: DecodedImageCache::default(),
            dragging: false,
            position: None,
            last_project_revision: u64::MAX,
            ui_dirty: true,
            render_dirty: true,
            copied_feedback_frames: 0,
        }
    }
}

impl CharacterPreviewState {
    fn invalidate_catalog(&mut self) {
        self.catalog = None;
        self.catalog_root = None;
        self.image_cache.clear();
        self.ui_dirty = true;
        self.render_dirty = true;
    }

    fn ensure_catalog(&mut self, asset_root: &Path) -> Result<&AuthoringPreviewCatalog, String> {
        let needs_reload = self.catalog.is_none()
            || self.catalog_root.as_deref() != Some(asset_root);
        if needs_reload {
            let loaded = AuthoringPreviewCatalog::load(asset_root)?;
            self.catalog = Some(loaded);
            self.catalog_root = Some(asset_root.to_path_buf());
        }
        Ok(self.catalog.as_ref().expect("preview catalog loaded"))
    }
}

#[derive(Component, Default, Clone, Copy)]
pub struct FloatingCharacterPreviewWindow;

#[derive(Component, Default, Clone, Copy)]
struct PreviewWindowHeader;

#[derive(Component, Default, Clone, Copy)]
struct PreviewModeCharBtn;

#[derive(Component, Default, Clone, Copy)]
struct PreviewModeTexBtn;

#[derive(Component, Default, Clone, Copy)]
struct PreviewBackdropLabel;

#[derive(Component, Default, Clone, Copy)]
struct PreviewStageViewport;

#[derive(Component, Default, Clone, Copy)]
struct PreviewCanvasImage;

#[derive(Component, Default, Clone, Copy)]
struct PreviewEmptyLabel;

#[derive(Component, Default, Clone, Copy)]
struct PreviewMetaLabel;

#[derive(Component, Default, Clone, Copy)]
struct PreviewZoomLabel;

#[derive(Component, Default, Clone, Copy)]
struct PreviewSnippetLabel;

#[derive(Component, Default, Clone, Copy)]
struct PreviewCopyBtnLabel;

#[derive(Component, Default, Clone, Copy)]
struct PreviewRightScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct PreviewRightBody;

#[derive(Component, Clone)]
struct SelectCharacterChip(String);

#[derive(Component, Clone)]
struct SelectPoseCategoryChip(String);

#[derive(Component, Clone)]
struct TogglePoseChip(String);

#[derive(Component, Clone)]
struct RemovePoseAtIndex(usize);

#[derive(Component, Clone)]
struct SelectTextureRow(String);

pub struct CharacterPreviewPlugin;

impl Plugin for CharacterPreviewPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<PreviewRequest>()
            .init_resource::<CharacterPreviewState>()
            .add_systems(
                Update,
                (
                    consume_preview_requests,
                    handle_preview_shortcuts,
                    handle_preview_drag_and_scroll,
                    sync_character_preview_ui,
                )
                    .chain(),
            );
    }
}

pub fn character_preview_overlay_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            right: px(28),
            top: px(52),
            width: px(PREVIEW_WIN_W),
            height: px(PREVIEW_WIN_H),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(8)),
            overflow: Overflow::clip(),
        }
        ZIndex(85)
        FloatingCharacterPreviewWindow
        BackgroundColor({colors::PANEL_BG.with_alpha(0.98)})
        BorderColor::all(colors::ROW_SELECTED_BORDER.with_alpha(0.65))
        Pickable::default()
        on(on_window_absorb_press)
        Children [
            // Draggable Header Bar
            Node {
                width: percent(100),
                height: px(36),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::horizontal(px(10)),
                column_gap: px(8),
                border: UiRect::bottom(px(1)),
            }
            PreviewWindowHeader
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(colors::PANEL_BORDER)
            EntityCursor::System(SystemCursorIcon::Grab)
            on(on_header_press)
            Children [
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(7),
                }
                Children [
                    @{icons::icon(Icon::Sparkles, 14.0, colors::GRAPH_NODE_SELECTED_BORDER)}
                    --
                    Text("Character & Asset Preview")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: size::MEDIUM_FONT,
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        margin: UiRect::left(px(8)),
                    }
                    Children [
                        Node {
                            padding: UiRect::axes(px(8), px(4)),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(5),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(5)),
                        }
                        PreviewModeCharBtn
                        BackgroundColor({colors::ROW_SELECTED_BG})
                        BorderColor::all(colors::ROW_SELECTED_BORDER)
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Tooltip("Standing-Art Character Preview")
                        on(on_mode_characters_press)
                        Children [
                            @{icons::icon(Icon::User, 12.5, colors::TEXT_PRIMARY)}
                            --
                            Text("Characters")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: size::COMPACT_FONT,
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                        ]
                        --
                        Node {
                            padding: UiRect::axes(px(8), px(4)),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(5),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(5)),
                        }
                        PreviewModeTexBtn
                        BackgroundColor({colors::GRAPH_PORT_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Tooltip("Background & Texture Preview")
                        on(on_mode_textures_press)
                        Children [
                            @{icons::icon(Icon::Image, 12.5, colors::TEXT_MUTED)}
                            --
                            Text("Textures")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: size::COMPACT_FONT,
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                        ]
                    ]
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
                        @caption: bsn_list! {
                            @{icons::button_icon(Icon::LayoutGrid, 12.5)}
                            --
                            Node { margin: UiRect::left(px(4)) }
                            @caption("Checker")
                            PreviewBackdropLabel
                        },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Cycle Backdrop (Checker / Dark / Light)")
                    on(on_cycle_backdrop)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::RotateCcw, 13.0)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Reload Assets from Disk")
                    on(on_reload_catalog)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::X, 13.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Close (Esc)")
                    on(on_close_preview)
                ]
            ]
            --
            // Main 2-column content area
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Stretch,
            }
            Children [
                // Left column: Preview Stage + Zoom Controls + HKS Snippet Bar
                Node {
                    width: px(452),
                    flex_shrink: 0.0,
                    height: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    align_items: AlignItems::Stretch,
                    border: UiRect::right(px(1)),
                }
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    // Image stage container
                    Node {
                        width: percent(100),
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_height: px(0),
                        display: Display::Flex,
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        overflow: Overflow::clip(),
                        padding: UiRect::all(px(10)),
                    }
                    PreviewStageViewport
                    BackgroundColor({colors::WORKSPACE_BG})
                    Pickable::default()
                    Children [
                        Node {
                            width: px(0),
                            height: px(0),
                            display: Display::None,
                        }
                        ImageNode::default()
                        PreviewCanvasImage
                        Pickable::IGNORE
                        --
                        Text("Select a character or texture to preview.")
                        PreviewEmptyLabel
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    ]
                    --
                    // Zoom & Metadata bar
                    Node {
                        width: percent(100),
                        height: px(30),
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::horizontal(px(10)),
                        border: UiRect::top(px(1)),
                    }
                    BackgroundColor({colors::PANEL_HEADER_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        Text("No asset loaded")
                        PreviewMetaLabel
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                        --
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(3),
                        }
                        Children [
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
                                    PreviewZoomLabel
                                },
                                @variant: ButtonVariant::Plain,
                            }
                            Tooltip("Reset Zoom to Fit")
                            on(on_zoom_fit)
                            --
                            @FeathersToolButton {
                                @caption: bsn! { @{icons::button_icon(Icon::ZoomIn, 12.5)} },
                                @variant: ButtonVariant::Plain,
                            }
                            Tooltip("Zoom In")
                            on(on_zoom_in)
                        ]
                    ]
                    --
                    // Live HKS Snippet + Copy / Insert into Script bar
                    Node {
                        width: percent(100),
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(10)),
                        row_gap: px(7),
                        border: UiRect::top(px(1)),
                    }
                    BackgroundColor({colors::TOOLBAR_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        Node {
                            width: percent(100),
                            padding: UiRect::axes(px(8), px(6)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                            overflow: Overflow::clip(),
                        }
                        BackgroundColor({colors::WORKSPACE_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            Text("// Select an asset to generate HKS")
                            PreviewSnippetLabel
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::CALL_CYAN})
                        ]
                        --
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::FlexEnd,
                            column_gap: px(6),
                        }
                        Children [
                            @FeathersButton {
                                @caption: bsn_list! {
                                    @{icons::button_icon(Icon::Copy, 12.5)}
                                    --
                                    Node { margin: UiRect::left(px(5)) }
                                    @caption("Copy HKS")
                                    PreviewCopyBtnLabel
                                },
                                @variant: ButtonVariant::Normal,
                            }
                            Tooltip("Copy HKS snippet to clipboard")
                            on(on_copy_snippet)
                            --
                            @FeathersButton {
                                @caption: bsn_list! {
                                    @{icons::button_icon(Icon::Plus, 12.5)}
                                    --
                                    Node { margin: UiRect::left(px(5)) }
                                    @caption("Insert into Script")
                                },
                                @variant: ButtonVariant::Primary,
                            }
                            Tooltip("Insert HKS snippet after the selected command")
                            on(on_insert_snippet)
                        ]
                    ]
                ]
                --
                // Right column: Scrollable Character / Pose / Texture selector controls
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: percent(100),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow {
                        x: OverflowAxis::Clip,
                        y: OverflowAxis::Scroll,
                    },
                    padding: UiRect::all(px(10)),
                }
                PreviewRightScrollArea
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
                    PreviewRightBody
                ]
            ]
        ]
    }
}

// ---------------------------------------------------------------------------
// Pointer / Button Observers
// ---------------------------------------------------------------------------

fn on_window_absorb_press(mut press: On<PointerPress>) {
    press.propagate(false);
}

fn on_header_press(mut press: On<PointerPress>, mut state: ResMut<CharacterPreviewState>) {
    press.propagate(false);
    if press.button != PointerButton::Primary {
        return;
    }
    state.dragging = true;
}

fn on_close_preview(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.open = false;
    state.ui_dirty = true;
}

fn on_mode_characters_press(
    mut press: On<PointerPress>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    if state.mode != PreviewMode::Character {
        state.mode = PreviewMode::Character;
        state.ui_dirty = true;
        state.render_dirty = true;
    }
}

fn on_mode_textures_press(
    mut press: On<PointerPress>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    if state.mode != PreviewMode::Texture {
        state.mode = PreviewMode::Texture;
        state.ui_dirty = true;
        state.render_dirty = true;
    }
}

fn on_cycle_backdrop(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.backdrop = state.backdrop.next();
    state.ui_dirty = true;
    state.render_dirty = true;
}

fn on_reload_catalog(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.invalidate_catalog();
}

fn on_zoom_out(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.fit_to_stage = false;
    state.zoom = (state.zoom / 1.25).clamp(0.25, 3.0);
    state.ui_dirty = true;
}

fn on_zoom_in(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.fit_to_stage = false;
    state.zoom = (state.zoom * 1.25).clamp(0.25, 3.0);
    state.ui_dirty = true;
}

fn on_zoom_fit(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.fit_to_stage = true;
    state.zoom = 1.0;
    state.ui_dirty = true;
}

fn on_reset_poses(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    if !state.selected_poses.is_empty() {
        state.selected_poses.clear();
        state.ui_dirty = true;
        state.render_dirty = true;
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
            state.selected_pose_category = "All".to_string();
            state.ui_dirty = true;
            state.render_dirty = true;
        }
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

fn on_select_texture_press(
    mut press: On<PointerPress>,
    rows: Query<&SelectTextureRow>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(row) = rows.get(press.event_target()) {
        if state.selected_texture.as_deref() != Some(row.0.as_str()) {
            state.selected_texture = Some(row.0.clone());
            state.ui_dirty = true;
            state.render_dirty = true;
        }
        press.propagate(false);
    }
}

fn on_copy_snippet(
    _: On<Activate>,
    mut state: ResMut<CharacterPreviewState>,
    mut project: ResMut<EditorProject>,
    mut clipboard: Option<ResMut<Clipboard>>,
) {
    let snippet = state.current_snippet.trim().to_string();
    if snippet.is_empty() || snippet.starts_with("//") {
        project.log_warn("Nothing to copy from Character & Asset Preview");
        return;
    }
    if let Some(cb) = clipboard.as_deref_mut() {
        match cb.set_text(snippet.clone()) {
            Ok(()) => {
                state.copied_feedback_frames = 90;
                state.ui_dirty = true;
                project.log_info(format!("Copied HKS snippet: {snippet}"));
            }
            Err(err) => {
                project.log_warn(format!("Failed to copy HKS snippet to clipboard: {err}"));
            }
        }
    } else {
        project.log_warn("Clipboard resource unavailable in this environment");
    }
}

fn on_insert_snippet(
    _: On<Activate>,
    state: Res<CharacterPreviewState>,
    mut project: ResMut<EditorProject>,
) {
    let snippet = state.current_snippet.trim();
    if snippet.is_empty() || snippet.starts_with("//") {
        project.log_warn("Select a character or texture before inserting into script");
        return;
    }
    let Some(path) = project.active_tab.clone() else {
        project.log_warn("Open a script tab before inserting a preview snippet");
        return;
    };
    let sel = project.selected_command;
    let next_source = {
        let Some(doc) = project.documents.get(&path) else {
            return;
        };
        let after = sel.and_then(|i| doc.commands.get(i));
        insert_raw_snippet_after(&doc.source, after, snippet)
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
    project.log_info(format!("Inserted `{snippet}` into {path}"));
}

// ---------------------------------------------------------------------------
// Systems
// ---------------------------------------------------------------------------

fn consume_preview_requests(
    mut requests: MessageReader<PreviewRequest>,
    mut state: ResMut<CharacterPreviewState>,
) {
    for req in requests.read() {
        match req {
            PreviewRequest::Toggle => {
                state.open = !state.open;
                state.ui_dirty = true;
                if state.open {
                    state.render_dirty = true;
                }
            }
            PreviewRequest::Character {
                character_id,
                poses,
            } => {
                state.open = true;
                state.mode = PreviewMode::Character;
                state.selected_character = Some(character_id.clone());
                state.selected_poses = poses.clone();
                state.selected_pose_category = "All".to_string();
                state.ui_dirty = true;
                state.render_dirty = true;
            }
            PreviewRequest::Texture { texture_id } => {
                state.open = true;
                state.mode = PreviewMode::Texture;
                state.selected_texture = Some(texture_id.clone());
                state.ui_dirty = true;
                state.render_dirty = true;
            }
        }
    }
}

fn handle_preview_shortcuts(
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    editable: Query<(), With<EditableText>>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if !state.open {
        return;
    }
    if focus.get().is_some_and(|e| editable.contains(e)) {
        return;
    }
    if keys.just_pressed(KeyCode::Escape) {
        state.open = false;
        state.ui_dirty = true;
    }
}

fn handle_preview_drag_and_scroll(
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    mut motion: MessageReader<MouseMotion>,
    mut wheel: MessageReader<MouseWheel>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut state: ResMut<CharacterPreviewState>,
    mut q_win: Query<&mut Node, With<FloatingCharacterPreviewWindow>>,
    mut q_header: Query<&mut EntityCursor, With<PreviewWindowHeader>>,
    q_stage: Query<Entity, With<PreviewStageViewport>>,
    mut q_scroll: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        With<PreviewRightScrollArea>,
    >,
    q_body: Query<&ComputedNode, (With<PreviewRightBody>, Without<PreviewRightScrollArea>)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let mut mouse_delta = Vec2::ZERO;
    for ev in motion.read() {
        mouse_delta += ev.delta;
    }

    if !state.open || !mouse_buttons.pressed(MouseButton::Left) {
        if state.dragging {
            state.dragging = false;
            if let Ok(mut cursor) = q_header.single_mut() {
                *cursor = EntityCursor::System(SystemCursorIcon::Grab);
            }
        }
    } else if state.dragging {
        if let Ok(mut cursor) = q_header.single_mut() {
            *cursor = EntityCursor::System(SystemCursorIcon::Grabbing);
        }
        if mouse_delta != Vec2::ZERO {
            let (win_w, win_h) = windows
                .single()
                .map(|w| (w.width(), w.height()))
                .unwrap_or((1540.0, 920.0));
            let pos = state
                .position
                .get_or_insert_with(|| Vec2::new((win_w - PREVIEW_WIN_W - 28.0).max(12.0), 52.0));
            *pos += mouse_delta;
            pos.x = pos.x.clamp(8.0, (win_w - PREVIEW_WIN_W - 8.0).max(8.0));
            pos.y = pos.y.clamp(42.0, (win_h - PREVIEW_WIN_H - 8.0).max(42.0));
            if let Ok(mut node) = q_win.single_mut() {
                node.right = Val::Auto;
                node.left = px(pos.x);
                node.top = px(pos.y);
            }
            redraw.write(RequestRedraw);
        }
    }

    if !state.open {
        wheel.clear();
        return;
    }

    let mut delta_y = 0.0f32;
    for ev in wheel.read() {
        delta_y += match ev.unit {
            MouseScrollUnit::Line => ev.y * 28.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    if delta_y.abs() < f32::EPSILON {
        return;
    }

    // Zoom preview canvas when scrolling over the image stage
    if let Ok(stage_entity) = q_stage.single() {
        let stage_hovered = hover_map.values().any(|map| {
            map.keys().any(|&ent| {
                ent == stage_entity || parents.iter_ancestors(ent).any(|a| a == stage_entity)
            })
        });
        if stage_hovered {
            let factor = if delta_y > 0.0 { 1.12 } else { 1.0 / 1.12 };
            state.fit_to_stage = false;
            state.zoom = (state.zoom * factor).clamp(0.25, 3.0);
            state.ui_dirty = true;
            redraw.write(RequestRedraw);
            return;
        }
    }

    // Otherwise scroll the right selector pane
    let Ok((scroll_entity, scroll_computed, mut scroll_pos)) = q_scroll.single_mut() else {
        return;
    };
    let hovered = hover_map.values().any(|map| {
        map.keys().any(|&ent| {
            ent == scroll_entity || parents.iter_ancestors(ent).any(|a| a == scroll_entity)
        })
    });
    if hovered {
        let viewport_h =
            (scroll_computed.size().y * scroll_computed.inverse_scale_factor() - 20.0).max(1.0);
        let content_h = q_body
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

fn sync_character_preview_ui(
    project: Res<EditorProject>,
    mut state: ResMut<CharacterPreviewState>,
    mut images: ResMut<Assets<Image>>,
    mut q_win: Query<&mut Node, With<FloatingCharacterPreviewWindow>>,
    mut q_img: Query<
        (&mut ImageNode, &mut Node),
        (With<PreviewCanvasImage>, Without<FloatingCharacterPreviewWindow>),
    >,
    mut q_empty: Query<
        (&mut Text, &mut Node),
        (
            With<PreviewEmptyLabel>,
            Without<FloatingCharacterPreviewWindow>,
            Without<PreviewCanvasImage>,
            Without<PreviewMetaLabel>,
            Without<PreviewZoomLabel>,
            Without<PreviewSnippetLabel>,
            Without<PreviewBackdropLabel>,
            Without<PreviewCopyBtnLabel>,
        ),
    >,
    mut q_meta: Query<
        &mut Text,
        (
            With<PreviewMetaLabel>,
            Without<PreviewEmptyLabel>,
            Without<PreviewZoomLabel>,
            Without<PreviewSnippetLabel>,
            Without<PreviewBackdropLabel>,
            Without<PreviewCopyBtnLabel>,
        ),
    >,
    mut q_zoom: Query<
        &mut Text,
        (
            With<PreviewZoomLabel>,
            Without<PreviewEmptyLabel>,
            Without<PreviewMetaLabel>,
            Without<PreviewSnippetLabel>,
            Without<PreviewBackdropLabel>,
            Without<PreviewCopyBtnLabel>,
        ),
    >,
    mut q_snippet: Query<
        &mut Text,
        (
            With<PreviewSnippetLabel>,
            Without<PreviewEmptyLabel>,
            Without<PreviewMetaLabel>,
            Without<PreviewZoomLabel>,
            Without<PreviewBackdropLabel>,
            Without<PreviewCopyBtnLabel>,
        ),
    >,
    mut q_backdrop: Query<
        &mut Text,
        (
            With<PreviewBackdropLabel>,
            Without<PreviewEmptyLabel>,
            Without<PreviewMetaLabel>,
            Without<PreviewZoomLabel>,
            Without<PreviewSnippetLabel>,
            Without<PreviewCopyBtnLabel>,
        ),
    >,
    mut q_copy_lbl: Query<
        &mut Text,
        (
            With<PreviewCopyBtnLabel>,
            Without<PreviewEmptyLabel>,
            Without<PreviewMetaLabel>,
            Without<PreviewZoomLabel>,
            Without<PreviewSnippetLabel>,
            Without<PreviewBackdropLabel>,
        ),
    >,
    mut q_mode_char: Query<
        (&mut BackgroundColor, &mut BorderColor),
        (With<PreviewModeCharBtn>, Without<PreviewModeTexBtn>),
    >,
    mut q_mode_tex: Query<
        (&mut BackgroundColor, &mut BorderColor),
        (With<PreviewModeTexBtn>, Without<PreviewModeCharBtn>),
    >,
    q_body: Query<Entity, With<PreviewRightBody>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if state.copied_feedback_frames > 0 {
        state.copied_feedback_frames -= 1;
        if state.copied_feedback_frames == 0 {
            state.ui_dirty = true;
        }
    }

    if state.last_project_revision != project.revision {
        let root_changed = state.catalog_root.as_deref() != Some(project.root.as_path());
        state.last_project_revision = project.revision;
        if root_changed {
            state.invalidate_catalog();
            state.selected_character = None;
            state.selected_poses.clear();
            state.selected_texture = None;
        } else if state.open {
            // Re-sync catalog in case assets were imported or active script changed.
            state.catalog = None;
            state.ui_dirty = true;
            state.render_dirty = true;
        }
    }

    if !state.ui_dirty && !state.render_dirty {
        return;
    }

    redraw.write(RequestRedraw);
    if let Ok(mut win_node) = q_win.single_mut() {
        win_node.display = if state.open {
            Display::Flex
        } else {
            Display::None
        };
    }

    if !state.open {
        state.ui_dirty = false;
        return;
    }

    // Ensure default selections exist from current project catalog.
    if state.selected_character.is_none()
        && let Some(first) = project.assets.engine_catalog.characters.first()
    {
        state.selected_character = Some(first.id.clone());
        state.render_dirty = true;
    }
    if state.selected_texture.is_none()
        && let Some(first) = preferred_preview_texture(&project)
    {
        state.selected_texture = Some(first);
        state.render_dirty = true;
    }

    // Recompute preview image if needed.
    let mut active_pose_groups: Vec<CharacterPoseGroup> = Vec::new();
    let mut active_spec_info: Option<(String, usize)> = None;

    match state.mode {
        PreviewMode::Character => {
            if let Some(char_id) = state.selected_character.clone() {
                let poses = state.selected_poses.clone();
                let backdrop = state.backdrop;
                let catalog_res = state.ensure_catalog(&project.root).cloned();
                match catalog_res {
                    Ok(catalog) => match catalog.compose_character(&char_id, &poses) {
                        Ok(spec) => {
                            active_pose_groups = spec.pose_groups.clone();
                            active_spec_info = Some((spec.display_name.clone(), spec.layers.len()));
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
                    },
                    Err(err) => {
                        state.status_message = Some(err);
                    }
                }
            } else {
                state.status_message =
                    Some("No characters found in project (add .char.hson in characters/).".into());
                state.composite_handle = None;
            }
        }
        PreviewMode::Texture => {
            if let Some(tex_id) = state.selected_texture.clone() {
                let backdrop = state.backdrop;
                let catalog_res = state.ensure_catalog(&project.root).cloned();
                match catalog_res {
                    Ok(catalog) => match catalog.resolve_texture(&tex_id) {
                        Ok(spec) => {
                            if state.render_dirty {
                                match render_texture_preview_image(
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
                                        state.composite_layer_count = 1;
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
                    },
                    Err(err) => {
                        state.status_message = Some(err);
                    }
                }
            } else {
                state.status_message =
                    Some("No textures found in project (add .texture.hson in textures/).".into());
                state.composite_handle = None;
            }
        }
    }
    state.render_dirty = false;

    // Update live HKS snippet based on active script or global project bindings.
    state.current_snippet = match state.mode {
        PreviewMode::Character => match state.selected_character.as_deref() {
            Some(char_id) => {
                let bound_var = find_bound_actor_var_in_project(&project, char_id);
                format_character_hks_snippet(char_id, bound_var.as_deref(), &state.selected_poses)
            }
            None => "// No character selected".to_string(),
        },
        PreviewMode::Texture => match state.selected_texture.as_deref() {
            Some(tex_id) => format_texture_hks_snippet(tex_id),
            None => "// No texture selected".to_string(),
        },
    };

    // Update Canvas ImageNode + empty/error message
    if let Ok((mut img_node, mut img_style)) = q_img.single_mut() {
        if let Some(handle) = state.composite_handle.clone()
            && state.composite_size.x > 0
            && state.composite_size.y > 0
            && state.status_message.is_none()
        {
            let (disp_w, disp_h) = compute_display_dimensions(
                state.composite_size,
                Vec2::new(PREVIEW_STAGE_W, PREVIEW_STAGE_H),
                state.fit_to_stage,
                state.zoom,
            );
            img_node.image = handle;
            img_style.display = Display::Flex;
            img_style.width = px(disp_w);
            img_style.height = px(disp_h);
        } else {
            img_style.display = Display::None;
        }
    }

    if let Ok((mut empty_txt, mut empty_style)) = q_empty.single_mut() {
        if let Some(msg) = state.status_message.as_ref() {
            empty_txt.0 = msg.clone();
            empty_style.display = Display::Flex;
        } else if state.composite_handle.is_none() {
            empty_txt.0 = "Select a character or texture to preview.".to_string();
            empty_style.display = Display::Flex;
        } else {
            empty_style.display = Display::None;
        }
    }

    if let Ok(mut meta_txt) = q_meta.single_mut() {
        meta_txt.0 = if let Some(msg) = state.status_message.as_ref() {
            format!("Error: {}", truncate_chars(msg, 44))
        } else if state.composite_source_size.x > 0 {
            match state.mode {
                PreviewMode::Character => {
                    let name = active_spec_info
                        .as_ref()
                        .map(|(n, _)| n.as_str())
                        .or(state.selected_character.as_deref())
                        .unwrap_or("character");
                    format!(
                        "{name} · {}×{} · {} layers",
                        state.composite_source_size.x,
                        state.composite_source_size.y,
                        state.composite_layer_count
                    )
                }
                PreviewMode::Texture => format!(
                    "{} · {}×{}",
                    state.selected_texture.as_deref().unwrap_or("texture"),
                    state.composite_source_size.x,
                    state.composite_source_size.y
                ),
            }
        } else {
            "No asset loaded".to_string()
        };
    }

    if let Ok(mut zoom_txt) = q_zoom.single_mut() {
        zoom_txt.0 = if state.fit_to_stage {
            "Fit".to_string()
        } else {
            format!("{}%", (state.zoom * 100.0).round() as i32)
        };
    }

    if let Ok(mut snippet_txt) = q_snippet.single_mut() {
        snippet_txt.0 = state.current_snippet.clone();
    }

    if let Ok(mut backdrop_txt) = q_backdrop.single_mut() {
        backdrop_txt.0 = state.backdrop.label().to_string();
    }

    if let Ok(mut copy_txt) = q_copy_lbl.single_mut() {
        copy_txt.0 = if state.copied_feedback_frames > 0 {
            "Copied!".to_string()
        } else {
            "Copy HKS".to_string()
        };
    }

    if let Ok((mut bg, mut border)) = q_mode_char.single_mut() {
        let active = state.mode == PreviewMode::Character;
        bg.0 = if active {
            colors::ROW_SELECTED_BG
        } else {
            colors::GRAPH_PORT_BG
        };
        *border = BorderColor::all(if active {
            colors::ROW_SELECTED_BORDER
        } else {
            colors::PANEL_BORDER
        });
    }
    if let Ok((mut bg, mut border)) = q_mode_tex.single_mut() {
        let active = state.mode == PreviewMode::Texture;
        bg.0 = if active {
            colors::ROW_SELECTED_BG
        } else {
            colors::GRAPH_PORT_BG
        };
        *border = BorderColor::all(if active {
            colors::ROW_SELECTED_BORDER
        } else {
            colors::PANEL_BORDER
        });
    }

    // Rebuild right pane selector UI
    if let Ok(body_entity) = q_body.single() {
        commands.entity(body_entity).despawn_children();
        match state.mode {
            PreviewMode::Character => {
                rebuild_character_selector_ui(
                    &mut commands,
                    body_entity,
                    &project,
                    &state,
                    &active_pose_groups,
                );
            }
            PreviewMode::Texture => {
                rebuild_texture_selector_ui(&mut commands, body_entity, &project, &state);
            }
        }
    }

    state.ui_dirty = false;
}

fn rebuild_character_selector_ui(
    commands: &mut Commands,
    body_entity: Entity,
    project: &EditorProject,
    state: &CharacterPreviewState,
    pose_groups: &[CharacterPoseGroup],
) {
    // 1. Character Selector Section
    spawn_section_header(
        commands,
        body_entity,
        &format!(
            "CHARACTERS ({})",
            project.assets.engine_catalog.characters.len()
        ),
    );
    let char_wrap = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(5),
                row_gap: px(5),
            }
        })
        .id();
    commands.entity(body_entity).add_child(char_wrap);

    if project.assets.engine_catalog.characters.is_empty() {
        let empty = commands
            .spawn_scene(bsn! {
                Text("No .char.hson characters in project.")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: size::COMPACT_FONT,
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(char_wrap).add_child(empty);
    } else {
        for entry in &project.assets.engine_catalog.characters {
            let selected = state.selected_character.as_deref() == Some(entry.id.as_str());
            let label = if entry.display_name.is_empty() || entry.display_name == entry.id {
                entry.id.clone()
            } else {
                format!("{} ({})", entry.display_name, entry.id)
            };
            let bg = if selected {
                colors::ROW_SELECTED_BG
            } else {
                colors::PANEL_HEADER_BG
            };
            let border = if selected {
                colors::ROW_SELECTED_BORDER
            } else {
                colors::PANEL_BORDER
            };
            let txt_col = if selected {
                colors::TEXT_PRIMARY
            } else {
                colors::TEXT_MUTED
            };
            let mut chip = commands.spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(9), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(5)),
                }
                BackgroundColor({bg})
                BorderColor::all(border)
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({txt_col})
                    Pickable::IGNORE
                ]
            });
            chip.insert(SelectCharacterChip(entry.id.clone()));
            chip.observe(on_select_character_press);
            let chip_id = chip.id();
            commands.entity(char_wrap).add_child(chip_id);
        }
    }

    // 2. Active Pose Stack Section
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
                @FeathersToolButton {
                    @caption: bsn_list! {
                        @{icons::button_icon(Icon::RotateCcw, 11.5)}
                        --
                        Node { margin: UiRect::left(px(4)) }
                        @caption("Reset Default")
                    },
                    @variant: ButtonVariant::Plain,
                }
                Tooltip("Clear pose stack and reset to character basis")
                on(on_reset_poses)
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
                Text("Default basis (click poses below to stack .pose(...) layers)")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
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

    // 3. Pose Categories Strip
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

        // 4. Pose Toggle Grid
        for group in pose_groups {
            if state.selected_pose_category != "All"
                && state.selected_pose_category != group.category
            {
                continue;
            }
            spawn_section_header(
                commands,
                body_entity,
                &format!("{} ({})", group.category.to_uppercase(), group.poses.len()),
            );
            let grid = commands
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
            commands.entity(body_entity).add_child(grid);

            for pose_name in &group.poses {
                let stack_pos = state.selected_poses.iter().position(|p| p == pose_name);
                let active = stack_pos.is_some();
                let label = match stack_pos {
                    Some(idx) => format!("[{}] {}", idx + 1, pose_name),
                    None => pose_name.clone(),
                };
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
                        padding: UiRect::axes(px(7), px(4)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({bg})
                    BorderColor::all(border)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                });
                chip.insert(TogglePoseChip(pose_name.clone()));
                chip.observe(on_toggle_pose_press);
                let chip_id = chip.id();
                commands.entity(grid).add_child(chip_id);
            }
        }
    }
}

fn rebuild_texture_selector_ui(
    commands: &mut Commands,
    body_entity: Entity,
    project: &EditorProject,
    state: &CharacterPreviewState,
) {
    let textures = &project.assets.engine_catalog.textures;
    spawn_section_header(
        commands,
        body_entity,
        &format!("TEXTURES & BACKGROUNDS ({})", textures.len()),
    );
    if textures.is_empty() {
        let empty = commands
            .spawn_scene(bsn! {
                Text("No .texture.hson textures found in project.")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: size::COMPACT_FONT,
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(body_entity).add_child(empty);
        return;
    }

    // Prioritize standalone backgrounds/CGs/transitions ahead of dense character atlas regions.
    let mut ordered: Vec<&hiraku_engine::authoring::ProjectAssetEntry> = textures.iter().collect();
    ordered.sort_by_key(|entry| {
        let priority = if entry.id.starts_with("bg/") {
            0
        } else if entry.id.starts_with("cg/") || entry.id.starts_with("still") {
            1
        } else if !entry.source_path.contains("/characters/") {
            2
        } else {
            3
        };
        (priority, entry.id.as_str())
    });

    for entry in ordered.into_iter().take(240) {
        let active = state.selected_texture.as_deref() == Some(entry.id.as_str());
        let bg = if active {
            colors::ROW_SELECTED_BG
        } else {
            colors::GRAPH_PORT_BG.with_alpha(0.55)
        };
        let border = if active {
            colors::ROW_SELECTED_BORDER
        } else {
            colors::PANEL_BORDER.with_alpha(0.65)
        };
        let mut row = commands.spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::axes(px(8), px(5)),
                row_gap: px(2),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({bg})
            BorderColor::all(border)
            EntityCursor::System(SystemCursorIcon::Pointer)
            Children [
                Text({entry.id.clone()})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_PRIMARY.with_alpha(0.85) }})
                Pickable::IGNORE
                --
                Text({entry.source_path.clone()})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(9.5),
                }
                TextColor({colors::TEXT_MUTED})
                Pickable::IGNORE
            ]
        });
        row.insert(SelectTextureRow(entry.id.clone()));
        row.observe(on_select_texture_press);
        let row_id = row.id();
        commands.entity(body_entity).add_child(row_id);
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

fn preferred_preview_texture(project: &EditorProject) -> Option<String> {
    project
        .assets
        .engine_catalog
        .textures
        .iter()
        .find(|e| e.id.starts_with("bg/"))
        .or_else(|| {
            project
                .assets
                .engine_catalog
                .textures
                .iter()
                .find(|e| !e.source_path.contains("/characters/"))
        })
        .or_else(|| project.assets.engine_catalog.textures.first())
        .map(|e| e.id.clone())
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
    let fit_scale = (stage_size.x / iw).min(stage_size.y / ih).min(1.0);
    let scale = if fit_to_stage {
        (stage_size.x / iw).min(stage_size.y / ih)
    } else {
        fit_scale * zoom.clamp(0.25, 3.0)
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
    let max_y = ((ry + rh - 1.0).floor() as i32).clamp(0, src.height.saturating_sub(1) as i32) as u32;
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
    let tile = 12u32;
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
    // Load unique image paths into cache first so we can borrow them simultaneously.
    for layer in &spec.layers {
        let _ = cache.get_or_load(&layer.image_path)?;
    }
    let borrowed: Vec<(&CharacterPreviewLayer, &DecodedRgbaImage)> = spec
        .layers
        .iter()
        .map(|layer| {
            let img = cache
                .entries
                .get(&layer.image_path)
                .expect("preloaded layer source image");
            (layer, img)
        })
        .collect();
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
        composite_layers_rgba(&[(&single_layer, src)], MAX_COMPOSITE_DIM, backdrop)?;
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
// HKS Snippet Generation & Script Insertion Helpers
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
enum ParsedImport {
    Wildcard { module: String },
    Symbol { module: String, symbol: String, alias: Option<String> },
}

fn parse_module_declaration(source: &str) -> Option<String> {
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("module ") {
            let mod_name = rest
                .split("//")
                .next()
                .unwrap_or(rest)
                .trim()
                .trim_end_matches(';');
            if !mod_name.is_empty() {
                return Some(mod_name.to_string());
            }
        }
    }
    None
}

fn parse_imports(source: &str) -> Vec<ParsedImport> {
    let mut out = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("import ") else {
            continue;
        };
        let cleaned = rest
            .split("//")
            .next()
            .unwrap_or(rest)
            .trim()
            .trim_end_matches(';');
        if let Some(module) = cleaned.strip_suffix(".*") {
            let module = module.trim();
            if !module.is_empty() {
                out.push(ParsedImport::Wildcard {
                    module: module.to_string(),
                });
            }
            continue;
        }
        let (path_part, alias) = match cleaned.split_once(" as ") {
            Some((lhs, rhs)) => {
                let a = rhs.trim();
                (lhs.trim(), (!a.is_empty()).then(|| a.to_string()))
            }
            None => (cleaned, None),
        };
        if let Some((module, symbol)) = path_part.rsplit_once('.')
            && !module.is_empty()
            && !symbol.is_empty()
        {
            out.push(ParsedImport::Symbol {
                module: module.to_string(),
                symbol: symbol.to_string(),
                alias,
            });
        }
    }
    out
}

fn match_char_binding_line(line: &str, character_id: &str, exported_only: bool) -> Option<String> {
    let trimmed = line.trim();
    let rest = trimmed
        .strip_prefix("global let ")
        .or_else(|| trimmed.strip_prefix("global var "))
        .or_else(|| trimmed.strip_prefix("export let "))
        .or_else(|| trimmed.strip_prefix("export var "))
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
/// and all loaded project modules:
/// 1. Direct local or global binding in `active_source`.
/// 2. Binding (`global let`/`global var`/`export let`/`let`/`var`) in a module imported by
///    `active_source` (honoring `import mod.*`, `import mod.sym`, and `import mod.sym as alias`).
/// 3. Exported (`global let`/`global var`/`export let`) binding in any loaded project module.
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

    // 2. Check modules explicitly imported by the active script (matches both `global let` and `let`).
    if let Some(src) = active_source {
        let imports = parse_imports(src);
        if !imports.is_empty() {
            for &(_path, doc_src) in &docs {
                let Some(mod_name) = parse_module_declaration(doc_src) else {
                    continue;
                };
                for imp in &imports {
                    match imp {
                        ParsedImport::Wildcard { module } if module == &mod_name => {
                            if let Some(var) = find_bound_actor_var(doc_src, character_id) {
                                return Some(var);
                            }
                        }
                        ParsedImport::Symbol {
                            module,
                            symbol,
                            alias,
                        } if module == &mod_name => {
                            if let Some(var) = find_bound_actor_var(doc_src, character_id)
                                && &var == symbol
                            {
                                return Some(alias.clone().unwrap_or(var));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    // 3. Fallback: any global/exported actor binding declared across loaded project documents.
    for &(_path, doc_src) in &docs {
        for line in doc_src.lines() {
            if let Some(var) = match_char_binding_line(line, character_id, true) {
                return Some(var);
            }
        }
    }

    None
}

/// Scans `script_source` for a binding like `let hero = char("hero_id")`,
/// `global let hero = char("hero_id")`, or `global var hero = char("hero_id")`
/// and returns the bound identifier (`"hero"`).
pub fn find_bound_actor_var(script_source: &str, character_id: &str) -> Option<String> {
    for line in script_source.lines() {
        if let Some(var) = match_char_binding_line(line, character_id, false) {
            return Some(var);
        }
    }
    None
}

/// Generates a clean HKS statement for showing a character with the selected pose stack.
pub fn format_character_hks_snippet(
    character_id: &str,
    bound_var: Option<&str>,
    poses: &[String],
) -> String {
    let mut out = match bound_var {
        Some(var) if !var.is_empty() => var.to_string(),
        _ => format!("char(\"{}\")", escape_hks_string(character_id)),
    };
    for pose in poses {
        out.push_str(&format!(".pose(\"{}\")", escape_hks_string(pose)));
    }
    out.push_str(".show()");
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
        // Head is at y=+100 (size 40x40 -> y in [80, 120]), body is at y=0 (size 100x200 -> y in [-100, 100]).
        let bounds = compute_composite_bounds(&[([0.0, 0.0], [100.0, 200.0]), ([10.0, 100.0], [40.0, 40.0])])
            .expect("valid bounds");
        assert_eq!(bounds.min_x, -50.0);
        assert_eq!(bounds.max_x, 50.0);
        assert_eq!(bounds.min_y, -100.0);
        assert_eq!(bounds.max_y, 120.0);
        assert_eq!(bounds.width(), 100.0);
        assert_eq!(bounds.height(), 220.0);

        // Head's max_y (120) maps to canvas top y=0!
        let head_rect = bounds.layer_canvas_rect([10.0, 100.0], [40.0, 40.0]);
        assert_eq!(head_rect, [40.0, 0.0, 40.0, 40.0]);

        // Body's max_y (100) maps to canvas top y=20!
        let body_rect = bounds.layer_canvas_rect([0.0, 0.0], [100.0, 200.0]);
        assert_eq!(body_rect, [0.0, 20.0, 100.0, 200.0]);
    }

    #[test]
    fn composite_layers_applies_atlas_rect_stencil_mask_and_multiply_blend() {
        // 8x8 white base layer covering entire canvas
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

        // 8x8 atlas where left half (x 0..4) is opaque red, right half (x 4..8) is transparent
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

        // 8x8 blue reader layer masked by ref 1 -> must ONLY appear on x 0..4, leaving x 4..8 pure white!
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

        // Left pixel (x=1, y=4): masked blue overwrites red!
        let left_px = ((4 * 8 + 1) * 4) as usize;
        assert_eq!(&rgba[left_px..left_px + 4], &[0, 0, 255, 255]);

        // Right pixel (x=6, y=4): outside mask ref 1 -> remains white base!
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
            format_character_hks_snippet("actor_a", Some("speaker"), &[]),
            "speaker.show()"
        );
        assert_eq!(
            format_character_hks_snippet(
                "actor_a",
                Some("speaker"),
                &["Smile".into(), "ArmR2".into()]
            ),
            r#"speaker.pose("Smile").pose("ArmR2").show()"#
        );
        assert_eq!(
            format_character_hks_snippet("actor_b", None, &["Default".into()]),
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
    fn cross_module_actor_var_discovery_supports_imports_aliases_and_globals() {
        let cast_module = r#"
module cast

global let protagonist = char("actor_a")
let sidekick = char("actor_b")
"#;
        let unrelated_script = r#"
let private_npc = char("actor_c")
"#;
        let active_wildcard = r#"
import cast.*

bg("bg/room").show()
"#;
        let active_alias = r#"
import cast.sidekick as ally
"#;
        let active_local_override = r#"
import cast.*
let custom_ref = char("actor_a")
"#;
        let active_no_import = r#"
bg("bg/room").show()
"#;

        let project_docs = [
            ("scripts/cast.hks", cast_module),
            ("scripts/other.hks", unrelated_script),
        ];

        // 1. Wildcard import resolves both `global let` and `let` inside the imported module.
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_wildcard), project_docs, "actor_a")
                .as_deref(),
            Some("protagonist")
        );
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_wildcard), project_docs, "actor_b")
                .as_deref(),
            Some("sidekick")
        );

        // 2. Explicit aliased import resolves to the alias name.
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_alias), project_docs, "actor_b")
                .as_deref(),
            Some("ally")
        );

        // 3. Active script's own local binding takes precedence over imported module binding.
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_local_override), project_docs, "actor_a")
                .as_deref(),
            Some("custom_ref")
        );

        // 4. Without an explicit import, `global let` is still discovered, while private `let` in
        //    non-imported scripts does not leak.
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_no_import), project_docs, "actor_a")
                .as_deref(),
            Some("protagonist")
        );
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_no_import), project_docs, "actor_c"),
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
        let next = insert_raw_snippet_after(src, Some(dialogue), r#"char("actor_a").pose("Smile").show()"#);
        assert!(
            next.contains("        \"Narrator\": \"Line 1\"\n        char(\"actor_a\").pose(\"Smile\").show()\n"),
            "unexpected inserted source:\n{next}"
        );
    }
}
