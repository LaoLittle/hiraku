//! Visual UI Editor workspace tab (`WorkbenchWorkspaceTab::Ui`).
//!
//! Provides a 3-pane layout for authoring Hiraku UI component screens (`ui/*.hks`):
//! - Left pane: UI component document list, quick template creators (Dialogue / Choice / Title /
//!   Overlay), widget tree hierarchy, and `+ Image` / `+ Text` / `+ Button` / `+ Col` / `+ Row` /
//!   `Delete` actions.
//! - Center pane: Interactive scaled logical canvas rendering real textures (including PSD-cached
//!   assets via `VfsOverlay`), styled text with live mock dialogue/choice preview, direct drag-to-move
//!   and corner drag-to-resize, plus a toggleable live monospace Code view and real-time single-entry
//!   engine UI diagnostics (`hiraku_engine::authoring::check_ui_entry_source`).
//! - Right pane: Lossless structured property inspector (`X`, `Y`, `W`, `H`, content/asset,
//!   font size, color RGBA, visibility, quick texture chips, and diagnostics).

use std::collections::HashMap;
use std::path::PathBuf;

use bevy::{
    asset::RenderAssetUsages,
    ecs::system::SystemParam,
    feathers::{
        constants::{fonts, size},
        controls::{
            ButtonVariant, FeathersTextInput, FeathersTextInputContainer, FeathersToolButton,
        },
        display::caption,
    },
    image::Image as BevyImage,
    input::mouse::{MouseMotion, MouseScrollUnit, MouseWheel},
    input_focus::InputFocus,
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
    text::{EditableText, FontSourceTemplate, TextEdit, TextEditChange},
    ui_widgets::Activate,
    window::{RequestRedraw, SystemCursorIcon},
};
use hiraku_engine::authoring::AuthoringPreviewCatalog;
use hiraku_script::ScriptSource;

use crate::icons::{self, Icon};
use crate::layout::{Tooltip, WorkbenchWorkspaceTab};
use crate::model::{
    EditorProject,
    ui_document::{
        UiDocumentModel, UiInsertWidgetKind, UiScreenTemplate, UiWidgetKind, delete_widget_node,
        insert_widget_into_container, move_widget_sibling, parse_ui_document, ui_screen_template,
        update_widget_button_image, update_widget_color, update_widget_content,
        update_widget_font_size, update_widget_hovered_button_image, update_widget_on_click,
        update_widget_rect, update_widget_visible,
    },
};
use crate::theme::colors;
use crate::ui::multi_window::{
    DetachPanelButton, DetachPanelIcon, DetachablePanel, MultiWindowManager, PanelWindowQuery,
    on_toggle_detach_panel_clicked,
};
use crate::ui::start_screen::AppViewMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UiDragKind {
    Move,
    Resize,
}

#[derive(Clone, Debug)]
struct ActiveUiDrag {
    widget_id: usize,
    kind: UiDragKind,
    start_cursor: Vec2,
    start_rect: [f32; 4],
    parent_rect: [f32; 4],
    current_rect: [f32; 4],
}

#[derive(Resource)]
pub struct UiEditorState {
    pub active_doc: Option<String>,
    pub selected_widget: Option<usize>,
    pub code_mode: bool,
    pub on_click_code_mode: bool,
    pub show_grid: bool,
    pub zoom: f32,
    pub model: UiDocumentModel,
    pub diagnostics: Vec<String>,
    last_project_revision: u64,
    last_active_doc: Option<String>,
    last_doc_source_hash: u64,
    last_asset_count: usize,
    left_dirty: bool,
    canvas_dirty: bool,
    inspector_dirty: bool,
    diag_dirty: bool,
    pending_code_seed: bool,
    pending_field_seed: bool,
    drag: Option<ActiveUiDrag>,
    catalog: Option<AuthoringPreviewCatalog>,
    catalog_root: Option<PathBuf>,
    texture_handles: HashMap<String, Option<Handle<BevyImage>>>,
    canvas_scale: f32,
}

impl Default for UiEditorState {
    fn default() -> Self {
        Self {
            active_doc: None,
            selected_widget: None,
            code_mode: false,
            on_click_code_mode: false,
            show_grid: true,
            zoom: 1.0,
            model: UiDocumentModel::default(),
            diagnostics: Vec::new(),
            last_project_revision: u64::MAX,
            last_active_doc: None,
            last_doc_source_hash: 0,
            last_asset_count: usize::MAX,
            left_dirty: true,
            canvas_dirty: true,
            inspector_dirty: true,
            diag_dirty: false,
            pending_code_seed: false,
            pending_field_seed: false,
            drag: None,
            catalog: None,
            catalog_root: None,
            texture_handles: HashMap::new(),
            canvas_scale: 0.35,
        }
    }
}

impl UiEditorState {
    fn invalidate_textures(&mut self) {
        self.catalog = None;
        self.catalog_root = None;
        self.texture_handles.clear();
    }

    fn resolve_texture_handle(
        &mut self,
        texture_id: &str,
        project: &EditorProject,
        images: &mut Assets<BevyImage>,
    ) -> Option<Handle<BevyImage>> {
        if let Some(cached) = self.texture_handles.get(texture_id) {
            return cached.clone();
        }
        if self.catalog.is_none() || self.catalog_root.as_deref() != Some(project.root.as_path()) {
            self.catalog =
                AuthoringPreviewCatalog::load_with_overlay(&project.root, &project.psd_overlay)
                    .ok();
            self.catalog_root = Some(project.root.clone());
        }
        let loaded = (|| {
            let spec = self.catalog.as_ref()?.resolve_texture(texture_id).ok()?;
            let dyn_img = image::open(&spec.image_path).ok()?;
            let mut rgba = dyn_img.to_rgba8();
            if let Some([rx, ry, rw, rh]) = spec.rect {
                let x = (rx.max(0.0).round() as u32).min(rgba.width().saturating_sub(1));
                let y = (ry.max(0.0).round() as u32).min(rgba.height().saturating_sub(1));
                let w = (rw.max(1.0).round() as u32).min(rgba.width().saturating_sub(x));
                let h = (rh.max(1.0).round() as u32).min(rgba.height().saturating_sub(y));
                if w > 0 && h > 0 {
                    rgba = image::imageops::crop_imm(&rgba, x, y, w, h).to_image();
                }
            }
            let (w, h) = rgba.dimensions();
            if w == 0 || h == 0 {
                return None;
            }
            let bevy_img = BevyImage::new(
                Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                TextureDimension::D2,
                rgba.into_raw(),
                TextureFormat::Rgba8UnormSrgb,
                RenderAssetUsages::RENDER_WORLD,
            );
            Some(images.add(bevy_img))
        })();
        self.texture_handles
            .insert(texture_id.to_string(), loaded.clone());
        loaded
    }
}

// ---------------------------------------------------------------------------
// Marker Components
// ---------------------------------------------------------------------------

#[derive(Component, Default, Clone, Copy)]
pub struct UiEditorWorkspaceRoot;

#[derive(Component, Default, Clone, Copy)]
struct UiLeftScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct UiLeftBody;

#[derive(Component, Default, Clone, Copy)]
struct UiCenterHeaderLabel;

#[derive(Component, Default, Clone, Copy)]
struct UiDiagBadgeLabel;

#[derive(Component, Default, Clone, Copy)]
struct UiZoomLabel;

#[derive(Component, Default, Clone, Copy)]
struct UiModeToggleLabel;

#[derive(Component, Default, Clone, Copy)]
struct UiVisualViewport;

#[derive(Component, Default, Clone, Copy)]
struct UiCanvasStageRoot;

#[derive(Component, Default, Clone, Copy)]
struct UiCodePane;

#[derive(Component, Default, Clone, Copy)]
struct UiCodeEditorInput;

#[derive(Component, Default, Clone, Copy)]
struct UiInspectorScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct UiInspectorBody;

#[derive(Component, Clone, Default)]
struct SelectUiDocChip(String);

#[derive(Component, Clone, Copy)]
struct CreateUiTemplateBtn(UiScreenTemplate);

impl Default for CreateUiTemplateBtn {
    fn default() -> Self {
        Self(UiScreenTemplate::Dialogue)
    }
}

#[derive(Component, Clone, Copy, Default)]
struct SelectUiWidgetRow(usize);

#[derive(Component, Clone, Copy, Default)]
struct UiCanvasWidgetBox(usize);

#[derive(Component, Clone, Copy, Default)]
struct UiCanvasResizeHandle(usize);

#[derive(Component, Clone, Copy)]
struct InsertUiWidgetBtn(UiInsertWidgetKind);

impl Default for InsertUiWidgetBtn {
    fn default() -> Self {
        Self(UiInsertWidgetKind::Image)
    }
}

#[derive(Component, Clone, Default)]
struct QuickTextureChip(String);

#[derive(Component, Clone, Default)]
struct QuickOnClickExprChip(String);

#[derive(Component, Clone, Default)]
struct QuickVisibleExprChip(String);

#[derive(Component, Default, Clone, Copy)]
struct ToggleOnClickCodeModeBtn;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum UiFieldKind {
    #[default]
    PosX,
    PosY,
    Width,
    Height,
    Content,
    FontSize,
    ColorRgba,
    Visible,
    ButtonImage,
    HoveredButtonImage,
    OnClick,
}

#[derive(Component, Clone, Copy, Default)]
struct UiFieldInput(UiFieldKind);

#[derive(Component, Clone, Default)]
struct UiFieldSeed(String);

pub struct UiEditorPlugin;

impl Plugin for UiEditorPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<UiEditorState>().add_systems(
            Update,
            (
                sync_ui_editor_model,
                handle_ui_editor_scroll,
                handle_ui_canvas_drag,
                rebuild_ui_editor_views,
                seed_ui_editor_inputs,
            )
                .chain(),
        );
    }
}

/// Full-window 3-pane visual UI Editor mounted under `WorkbenchUiBody`.
pub fn ui_editor_workspace_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            min_width: px(0),
            min_height: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Stretch,
            column_gap: px(6),
            overflow: Overflow::clip(),
        }
        UiEditorWorkspaceRoot
        BackgroundColor({colors::WORKSPACE_BG})
        Children [
            // LEFT PANE: UI Screens + Hierarchy + Insert Bar
            Node {
                width: px(286),
                height: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                overflow: Overflow::clip(),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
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
                        @{icons::icon(Icon::LayoutGrid, 14.0, colors::GRAPH_NODE_SELECTED_BORDER)}
                        --
                        Text("UI Screens & Tree")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(2),
                    }
                    Children [
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::Link2, 12.5)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Bind Active UI Screen in startup.hks")
                        on(on_bind_ui_screen_to_startup)
                        --
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ArrowUp, 12.5)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Move Selected Widget Backward (Draw Earlier)")
                        on(on_move_widget_up)
                        --
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ArrowDown, 12.5)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Move Selected Widget Forward (Draw Later)")
                        on(on_move_widget_down)
                        --
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::Trash2, 12.5)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Delete Selected Widget")
                        on(on_delete_selected_widget)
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
                }
                UiLeftScrollArea
                ScrollPosition::default()
                Children [
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(8)),
                        row_gap: px(8),
                    }
                    UiLeftBody
                ]
                --
                // Bottom widget insertion palette
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    padding: UiRect::axes(px(8), px(6)),
                    column_gap: px(4),
                    row_gap: px(4),
                    border: UiRect::top(px(1)),
                }
                BackgroundColor({colors::TOOLBAR_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    @FeathersToolButton {
                        @caption: bsn! { @caption("+ Img") },
                        @variant: ButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Image)
                    Tooltip("Insert Image Widget")
                    on(on_insert_widget_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("+ Text") },
                        @variant: ButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Text)
                    Tooltip("Insert Text Widget")
                    on(on_insert_widget_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("+ Btn") },
                        @variant: ButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Button)
                    Tooltip("Insert Button Widget")
                    on(on_insert_widget_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("+ ImgBtn") },
                        @variant: ButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::ImageButton)
                    Tooltip("Insert Image Button Widget")
                    on(on_insert_widget_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("+ Col") },
                        @variant: ButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Column)
                    Tooltip("Insert Column Container")
                    on(on_insert_widget_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("+ Row") },
                        @variant: ButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Row)
                    Tooltip("Insert Row Container")
                    on(on_insert_widget_clicked)
                ]
            ]
            --
            // CENTER PANE: Scaled Interactive Visual Canvas / Code View
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                height: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                overflow: Overflow::clip(),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
            }
            BackgroundColor({colors::GRAPH_BG})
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
                        column_gap: px(8),
                    }
                    Children [
                        Text("No UI screen selected")
                        UiCenterHeaderLabel
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        --
                        Text("0 issues")
                        UiDiagBadgeLabel
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::PLAY_GREEN})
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
                            @caption: bsn! { @{icons::button_icon(Icon::Grid3x3, 12.5)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Toggle Layout Grid")
                        on(on_toggle_grid_clicked)
                        --
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ZoomOut, 12.5)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Zoom Out")
                        on(on_zoom_out_clicked)
                        --
                        @FeathersToolButton {
                            @caption: bsn! {
                                @caption("Fit")
                                UiZoomLabel
                            },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Reset Canvas Zoom")
                        on(on_zoom_reset_clicked)
                        --
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ZoomIn, 12.5)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Zoom In")
                        on(on_zoom_in_clicked)
                        --
                        @FeathersToolButton {
                            @caption: bsn! {
                                @caption("Code")
                                UiModeToggleLabel
                            },
                            @variant: ButtonVariant::Normal,
                        }
                        Tooltip("Toggle Visual Canvas / Raw HKS Code")
                        on(on_toggle_code_mode_clicked)
                        --
                        @FeathersToolButton {
                            @caption: bsn! {
                                @{icons::button_icon(Icon::ExternalLink, 12.5)}
                                DetachPanelIcon(DetachablePanel::UiEditor)
                            },
                            @variant: ButtonVariant::Plain,
                        }
                        DetachPanelButton(DetachablePanel::UiEditor)
                        Tooltip("Pop Out to Separate OS Window")
                        on(on_toggle_detach_panel_clicked)
                    ]
                ]
                --
                // Visual Canvas Viewport
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    overflow: Overflow::clip(),
                    padding: UiRect::all(px(16)),
                }
                UiVisualViewport
                BackgroundColor({Color::srgb(0.075, 0.082, 0.095)})
                Children [
                    Node {
                        width: px(768),
                        height: px(432),
                        position_type: PositionType::Relative,
                        overflow: Overflow::clip(),
                        border: UiRect::all(px(1)),
                    }
                    UiCanvasStageRoot
                    BackgroundColor({Color::srgb(0.05, 0.055, 0.07)})
                    BorderColor::all(colors::PANEL_BORDER)
                ]
                --
                // Raw `.ui.hks` Code Editor View (hidden unless `code_mode == true`)
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::None,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(px(8)),
                    overflow: Overflow::clip(),
                }
                UiCodePane
                BackgroundColor({colors::WORKSPACE_BG})
                Children [
                    @FeathersTextInputContainer
                    Node {
                        width: percent(100),
                        height: percent(100),
                        align_items: AlignItems::FlexStart,
                        padding: UiRect::all(px(8)),
                    }
                    Children [
                        @FeathersTextInput
                        UiCodeEditorInput
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(12.0),
                        }
                        on(on_ui_code_changed)
                    ]
                ]
            ]
            --
            // RIGHT PANE: Structured UI Widget Inspector
            Node {
                width: px(312),
                height: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                overflow: Overflow::clip(),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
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
                    padding: UiRect::horizontal(px(10)),
                    column_gap: px(6),
                    border: UiRect::bottom(px(1)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    @{icons::icon(Icon::SlidersHorizontal, 14.0, colors::GRAPH_NODE_SELECTED_BORDER)}
                    --
                    Text("UI Inspector")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_PRIMARY})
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
                }
                UiInspectorScrollArea
                ScrollPosition::default()
                Children [
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(10)),
                        row_gap: px(8),
                    }
                    UiInspectorBody
                ]
            ]
        ]
    }
}

fn quick_hash(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn collect_ui_doc_paths(project: &EditorProject) -> Vec<String> {
    let mut paths: Vec<String> = project
        .documents
        .iter()
        .filter(|(p, d)| p.ends_with(".hks") && d.is_ui_script)
        .map(|(p, _)| p.clone())
        .collect();
    paths.sort();
    paths
}

fn sync_ui_editor_model(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    multi_window: Res<MultiWindowManager>,
    project: Res<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let ui_active = *workspace_tab == WorkbenchWorkspaceTab::Ui
        || multi_window.is_detached(DetachablePanel::UiEditor);
    if *view_mode != AppViewMode::Workbench || !ui_active {
        return;
    }

    let doc_missing = state
        .active_doc
        .as_deref()
        .is_none_or(|p| !project.documents.contains_key(p));
    if doc_missing {
        let ui_paths = collect_ui_doc_paths(&project);
        state.active_doc = ui_paths
            .iter()
            .find(|p| p.ends_with("dialogue.hks"))
            .or_else(|| ui_paths.first())
            .cloned();
        state.selected_widget = None;
        state.left_dirty = true;
        state.canvas_dirty = true;
        state.inspector_dirty = true;
        state.pending_code_seed = true;
    }

    let source_hash = state
        .active_doc
        .as_deref()
        .and_then(|p| project.documents.get(p))
        .map(|d| quick_hash(&d.source))
        .unwrap_or(0);

    let asset_sig = project.assets.engine_catalog.textures.len()
        ^ (project.psd_sources.len() << 16);
    if state.last_asset_count != asset_sig
        || state.catalog_root.as_deref() != Some(project.root.as_path())
    {
        state.invalidate_textures();
        state.last_asset_count = asset_sig;
        state.canvas_dirty = true;
    }

    let project_changed = state.last_project_revision != project.revision;
    let doc_changed = state.last_active_doc != state.active_doc
        || state.last_doc_source_hash != source_hash;
    let tab_changed = workspace_tab.is_changed();

    if project_changed || doc_changed || tab_changed {
        state.last_project_revision = project.revision;
        if project_changed {
            state.left_dirty = true;
        }
        if doc_changed || tab_changed {
            state.last_active_doc = state.active_doc.clone();
            state.last_doc_source_hash = source_hash;

            if let Some(path) = state.active_doc.clone()
                && let Some(doc) = project.documents.get(&path)
            {
                state.model = parse_ui_document(&doc.source, project.canvas_size);
                if state
                    .selected_widget
                    .is_some_and(|id| id >= state.model.nodes.len())
                {
                    state.selected_widget = state.model.nodes.first().map(|n| n.id);
                }
                if state.selected_widget.is_none() {
                    state.selected_widget = state
                        .model
                        .nodes
                        .iter()
                        .find(|n| !matches!(n.kind, UiWidgetKind::Canvas))
                        .or_else(|| state.model.nodes.first())
                        .map(|n| n.id);
                }
                state.diag_dirty = true;
            } else {
                state.model = UiDocumentModel::default();
                state.diagnostics.clear();
                state.selected_widget = None;
                state.diag_dirty = false;
            }
            state.left_dirty = true;
            state.canvas_dirty = true;
            state.inspector_dirty = true;
            state.pending_field_seed = true;
            if !state.code_mode {
                state.pending_code_seed = true;
            }
        }
    }

    // Validate only the active UI `.hks` entry (plus its transitive UI/declaration `@` closure)
    // once editing/dragging settles, avoiding full-project Story+UI compilation stalls.
    if state.diag_dirty && state.drag.is_none() {
        state.diag_dirty = false;
        if let Some(path) = state.active_doc.clone()
            && project.documents.contains_key(&path)
        {
            let relevant_sources: Vec<ScriptSource> = project
                .documents
                .values()
                .map(|d| ScriptSource {
                    path: d.path.clone(),
                    namespace: None,
                    source: d.source.clone(),
                })
                .collect();
            let diags = hiraku_engine::authoring::check_ui_entry_source(&path, &relevant_sources);
            state.diagnostics = diags
                .into_iter()
                .filter(|d| {
                    d.labels
                        .first()
                        .is_none_or(|l| l.source.as_str() == path.as_str())
                })
                .map(|d| d.message)
                .collect();
            state.inspector_dirty = true;
        }
    }
}

fn apply_ui_source_edit(project: &mut EditorProject, state: &mut UiEditorState, new_source: String) {
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    state.model = parse_ui_document(&new_source, project.canvas_size);
    project.update_raw_source(&path, new_source);
    state.left_dirty = true;
    state.canvas_dirty = true;
    state.inspector_dirty = true;
    state.pending_field_seed = true;
}

// ---------------------------------------------------------------------------
// Button & Pointer Observers
// ---------------------------------------------------------------------------

fn on_select_ui_doc_press(
    mut press: On<PointerPress>,
    q_chips: Query<&SelectUiDocChip>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = q_chips.get(press.event_target()) {
        state.active_doc = Some(chip.0.clone());
        state.selected_widget = None;
        state.last_doc_source_hash = 0;
        state.left_dirty = true;
        state.canvas_dirty = true;
        state.inspector_dirty = true;
        state.pending_code_seed = true;
        state.pending_field_seed = true;
        press.propagate(false);
    }
}

fn on_create_ui_template_press(
    mut press: On<PointerPress>,
    q_btns: Query<&CreateUiTemplateBtn>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let base = btn.0.default_path();
    let mut path = base.to_string();
    let mut idx = 2usize;
    while project.documents.contains_key(&path) {
        let stem = base.strip_suffix(".hks").unwrap_or("ui/screen");
        path = format!("{stem}_{idx}.hks");
        idx += 1;
    }
    let template_src = ui_screen_template(btn.0, project.canvas_size);
    if let Ok(created) = project.create_script_with_source(&path, template_src) {
        state.active_doc = Some(created);
        state.selected_widget = None;
        state.last_doc_source_hash = 0;
        state.left_dirty = true;
        state.canvas_dirty = true;
        state.inspector_dirty = true;
        state.pending_code_seed = true;
        state.pending_field_seed = true;
    }
}

fn on_select_widget_row_press(
    mut press: On<PointerPress>,
    q_rows: Query<&SelectUiWidgetRow>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(row) = q_rows.get(press.event_target()) {
        state.selected_widget = Some(row.0);
        state.left_dirty = true;
        state.canvas_dirty = true;
        state.inspector_dirty = true;
        state.pending_field_seed = true;
        press.propagate(false);
    }
}

fn on_canvas_widget_press(
    mut press: On<PointerPress>,
    q_boxes: Query<&UiCanvasWidgetBox>,
    panel_win: PanelWindowQuery,
    project: Res<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(wbox) = q_boxes.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    if state.selected_widget != Some(wbox.0) {
        state.selected_widget = Some(wbox.0);
        state.left_dirty = true;
        state.canvas_dirty = true;
        state.inspector_dirty = true;
        state.pending_field_seed = true;
    }

    if let Some(node) = state.model.node(wbox.0).cloned()
        && node.kind != UiWidgetKind::Canvas
        && let Some(cursor) = panel_win.cursor(DetachablePanel::UiEditor)
    {
        let parent_rect = state.model.coord_reference_rect(wbox.0, project.canvas_size);
        state.drag = Some(ActiveUiDrag {
            widget_id: wbox.0,
            kind: UiDragKind::Move,
            start_cursor: cursor,
            start_rect: node.resolved_rect,
            parent_rect,
            current_rect: node.resolved_rect,
        });
    }
}

fn on_canvas_resize_press(
    mut press: On<PointerPress>,
    q_handles: Query<&UiCanvasResizeHandle>,
    panel_win: PanelWindowQuery,
    project: Res<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(handle) = q_handles.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    if let Some(node) = state.model.node(handle.0).cloned()
        && let Some(cursor) = panel_win.cursor(DetachablePanel::UiEditor)
    {
        let parent_rect = state.model.coord_reference_rect(handle.0, project.canvas_size);
        state.drag = Some(ActiveUiDrag {
            widget_id: handle.0,
            kind: UiDragKind::Resize,
            start_cursor: cursor,
            start_rect: node.resolved_rect,
            parent_rect,
            current_rect: node.resolved_rect,
        });
    }
}

fn on_insert_widget_clicked(
    act: On<Activate>,
    q_btns: Query<&InsertUiWidgetBtn>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let Ok(btn) = q_btns.get(act.event_target()) else {
        return;
    };
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let target_container = state
        .selected_widget
        .and_then(|id| state.model.node(id))
        .and_then(|n| {
            if n.kind.is_container() && n.block_span.is_some() {
                Some(n)
            } else {
                n.parent_id.and_then(|pid| state.model.node(pid))
            }
        })
        .or_else(|| {
            state
                .model
                .root_container_id()
                .and_then(|id| state.model.node(id))
        });
    let target_container_id = target_container.map(|n| n.id);
    let old_node_count = state.model.nodes.len();
    let default_tex = project.assets.default_background_id();
    let updated = insert_widget_into_container(
        &source,
        target_container,
        btn.0,
        project.canvas_size,
        default_tex.as_deref(),
    );
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
        // Auto-select the newly inserted widget so the user can edit it immediately.
        let new_id = target_container_id
            .and_then(|cid| state.model.node(cid))
            .and_then(|c| c.children.last().copied())
            .or_else(|| {
                (state.model.nodes.len() > old_node_count).then_some(old_node_count)
            });
        if let Some(id) = new_id {
            state.selected_widget = Some(id);
        }
    }
}

fn on_bind_ui_screen_to_startup(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    state: Res<UiEditorState>,
) {
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let stem = path
        .rsplit('/')
        .next()
        .unwrap_or(&path)
        .strip_suffix(".hks")
        .unwrap_or("title")
        .to_ascii_lowercase();
    let role = if stem == "dialogue" || stem.starts_with("dialogue_") {
        "dialogue"
    } else if stem == "choice" || stem.starts_with("choice_") {
        "choice"
    } else if stem == "history" || stem.starts_with("history_") {
        "history"
    } else if stem == "save" || stem.starts_with("save_") {
        "save"
    } else if stem == "load" || stem.starts_with("load_") {
        "load"
    } else if stem == "settings" || stem.starts_with("settings_") {
        "settings"
    } else if stem == "menu" || stem.starts_with("menu_") {
        "menu"
    } else if stem == "gallery" || stem.starts_with("gallery_") {
        "gallery"
    } else if stem == "loading" || stem.starts_with("loading_") {
        "loading"
    } else {
        "title"
    };
    project.bind_ui_screen_in_startup(&path, role);
}

fn on_move_widget_up(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    move_selected_ui_widget(&mut project, &mut state, true);
}

fn on_move_widget_down(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    move_selected_ui_widget(&mut project, &mut state, false);
}

fn move_selected_ui_widget(
    project: &mut EditorProject,
    state: &mut UiEditorState,
    move_up: bool,
) {
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    if let Some((updated, next_sel)) =
        move_widget_sibling(&source, &state.model, sel_id, move_up, project.canvas_size)
        && updated != source
    {
        state.selected_widget = Some(next_sel);
        apply_ui_source_edit(project, state, updated);
    }
}

fn on_delete_selected_widget(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(node) = state.model.node(sel_id).cloned() else {
        return;
    };
    if node.kind == UiWidgetKind::Canvas {
        return;
    }
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = delete_widget_node(&source, &node);
    if updated != source {
        state.selected_widget = node.parent_id;
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

fn on_toggle_grid_clicked(_: On<Activate>, mut state: ResMut<UiEditorState>) {
    state.show_grid = !state.show_grid;
    state.canvas_dirty = true;
}

fn on_zoom_in_clicked(_: On<Activate>, mut state: ResMut<UiEditorState>) {
    state.zoom = (state.zoom * 1.15).clamp(0.4, 2.5);
    state.canvas_dirty = true;
}

fn on_zoom_out_clicked(_: On<Activate>, mut state: ResMut<UiEditorState>) {
    state.zoom = (state.zoom / 1.15).clamp(0.4, 2.5);
    state.canvas_dirty = true;
}

fn on_zoom_reset_clicked(_: On<Activate>, mut state: ResMut<UiEditorState>) {
    state.zoom = 1.0;
    state.canvas_dirty = true;
}

fn on_toggle_code_mode_clicked(_: On<Activate>, mut state: ResMut<UiEditorState>) {
    state.code_mode = !state.code_mode;
    state.canvas_dirty = true;
    if state.code_mode {
        state.pending_code_seed = true;
    }
}

fn on_ui_code_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q_input: Query<&EditableText, With<UiCodeEditorInput>>,
    mut project: ResMut<EditorProject>,
    state: Res<UiEditorState>,
) {
    if !state.code_mode || focus.get() != Some(change.event_target()) {
        return;
    }
    if let Ok(editable) = q_input.get(change.event_target()) {
        let new_src = editable.value().to_string();
        if let Some(path) = state.active_doc.clone()
            && project
                .documents
                .get(&path)
                .is_some_and(|d| d.source != new_src)
        {
            project.update_raw_source(&path, new_src);
        }
    }
}

fn on_quick_texture_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&QuickTextureChip>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(node) = state.model.node(sel_id).cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = update_widget_content(&source, &node, &format!("\"{}\"", chip.0));
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

fn on_toggle_on_click_code_mode(
    mut press: On<PointerPress>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.on_click_code_mode = !state.on_click_code_mode;
    state.inspector_dirty = true;
    press.propagate(false);
}

fn on_quick_on_click_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&QuickOnClickExprChip>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(node) = state.model.node(sel_id).cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = update_widget_on_click(&source, &node, &chip.0);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

fn on_quick_visible_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&QuickVisibleExprChip>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(node) = state.model.node(sel_id).cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = update_widget_visible(&source, &node, &chip.0);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ParsedUiClickAction {
    None,
    Goto(String),
    OpenUi(String),
    Close,
    Save(String),
    Load(String),
    Custom(String),
}

fn parse_ui_click_action(raw: &str) -> ParsedUiClickAction {
    let t = raw.trim();
    if t.is_empty() {
        return ParsedUiClickAction::None;
    }
    if let Some(inner) = t.strip_prefix("story.goto(").and_then(|s| s.strip_suffix(')')) {
        return ParsedUiClickAction::Goto(inner.trim().to_string());
    }
    if let Some(inner) = t.strip_prefix("ui.open(").and_then(|s| s.strip_suffix(')')) {
        return ParsedUiClickAction::OpenUi(inner.trim().to_string());
    }
    if t == "close()" || t == "ui.close()" || t.starts_with("close(") {
        return ParsedUiClickAction::Close;
    }
    if let Some(inner) = t.strip_prefix("storage.save(").and_then(|s| s.strip_suffix(')')) {
        return ParsedUiClickAction::Save(inner.trim().to_string());
    }
    if let Some(inner) = t.strip_prefix("storage.load(").and_then(|s| s.strip_suffix(')')) {
        return ParsedUiClickAction::Load(inner.trim().to_string());
    }
    ParsedUiClickAction::Custom(t.to_string())
}

fn on_ui_field_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q_fields: Query<(&UiFieldInput, &EditableText)>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if focus.get() != Some(change.event_target()) {
        return;
    }
    let Ok((field, editable)) = q_fields.get(change.event_target()) else {
        return;
    };
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(node) = state.model.node(sel_id).cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };

    let val_owned = editable.value().to_string();
    let val = val_owned.trim();
    let parent_rect = state.model.coord_reference_rect(sel_id, project.canvas_size);
    let r = node.resolved_rect;

    let updated = match field.0 {
        UiFieldKind::PosX => {
            let Ok(x) = val.parse::<f32>() else { return };
            update_widget_rect(&source, &node, parent_rect, x, r[1], r[2], r[3])
        }
        UiFieldKind::PosY => {
            let Ok(y) = val.parse::<f32>() else { return };
            update_widget_rect(&source, &node, parent_rect, r[0], y, r[2], r[3])
        }
        UiFieldKind::Width => {
            let Ok(w) = val.parse::<f32>() else { return };
            update_widget_rect(&source, &node, parent_rect, r[0], r[1], w, r[3])
        }
        UiFieldKind::Height => {
            let Ok(h) = val.parse::<f32>() else { return };
            update_widget_rect(&source, &node, parent_rect, r[0], r[1], r[2], h)
        }
        UiFieldKind::Content => update_widget_content(&source, &node, val),
        UiFieldKind::FontSize => {
            let Ok(fs) = val.parse::<f32>() else { return };
            update_widget_font_size(&source, &node, fs)
        }
        UiFieldKind::ColorRgba => {
            let parts: Vec<f32> = val
                .split(',')
                .filter_map(|p| p.trim().parse::<f32>().ok())
                .collect();
            if parts.len() < 3 {
                return;
            }
            let a = parts.get(3).copied().unwrap_or(1.0);
            update_widget_color(&source, &node, parts[0], parts[1], parts[2], a)
        }
        UiFieldKind::Visible => update_widget_visible(&source, &node, val),
        UiFieldKind::ButtonImage => update_widget_button_image(&source, &node, val),
        UiFieldKind::HoveredButtonImage => update_widget_hovered_button_image(&source, &node, val),
        UiFieldKind::OnClick => update_widget_on_click(&source, &node, val),
    };

    if updated != source {
        project.update_raw_source(&path, updated);
        state.canvas_dirty = true;
    }
}

// ---------------------------------------------------------------------------
// Direct Canvas Drag-to-Move & Corner Resize
// ---------------------------------------------------------------------------

fn handle_ui_canvas_drag(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    mouse: Res<ButtonInput<MouseButton>>,
    mut motion: MessageReader<MouseMotion>,
    panel_win: PanelWindowQuery,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut q_boxes: Query<(&UiCanvasWidgetBox, &mut Node)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let ui_active = *workspace_tab == WorkbenchWorkspaceTab::Ui
        || panel_win.multi.is_detached(DetachablePanel::UiEditor);
    if !ui_active {
        motion.clear();
        state.drag = None;
        return;
    }

    let moved = motion.read().next().is_some();
    let Some(mut drag) = state.drag.clone() else {
        return;
    };

    let scale = state.canvas_scale.max(0.05);
    if mouse.pressed(MouseButton::Left) {
        if moved && let Some(cursor) = panel_win.cursor(DetachablePanel::UiEditor) {
            let delta = (cursor - drag.start_cursor) / scale;
            match drag.kind {
                UiDragKind::Move => {
                    drag.current_rect[0] = (drag.start_rect[0] + delta.x).round();
                    drag.current_rect[1] = (drag.start_rect[1] + delta.y).round();
                }
                UiDragKind::Resize => {
                    drag.current_rect[2] = (drag.start_rect[2] + delta.x).round().max(16.0);
                    drag.current_rect[3] = (drag.start_rect[3] + delta.y).round().max(16.0);
                }
            }
            if let Some(n) = state.model.nodes.get_mut(drag.widget_id) {
                n.resolved_rect = drag.current_rect;
            }
            // Update the dragged widget's Node in-place without rebuilding the canvas or left pane.
            for (wbox, mut node) in &mut q_boxes {
                if wbox.0 == drag.widget_id {
                    node.left = px((drag.current_rect[0] * scale).round());
                    node.top = px((drag.current_rect[1] * scale).round());
                    node.width = px((drag.current_rect[2] * scale).round().max(12.0));
                    node.height = px((drag.current_rect[3] * scale).round().max(12.0));
                    break;
                }
            }
            state.drag = Some(drag);
            redraw.write(RequestRedraw);
        }
        return;
    }

    // Mouse released: commit lossless span edit into `.ui.hks`!
    state.drag = None;
    if drag.current_rect != drag.start_rect
        && let Some(path) = state.active_doc.clone()
        && let Some(source) = project.documents.get(&path).map(|d| d.source.clone())
        && let Some(node) = state.model.node(drag.widget_id).cloned()
    {
        let updated = update_widget_rect(
            &source,
            &node,
            drag.parent_rect,
            drag.current_rect[0],
            drag.current_rect[1],
            drag.current_rect[2],
            drag.current_rect[3],
        );
        if updated != source {
            apply_ui_source_edit(&mut project, &mut state, updated);
        }
    }
}

fn handle_ui_editor_scroll(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    multi_window: Res<MultiWindowManager>,
    mut wheel: MessageReader<MouseWheel>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    mut q_left: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        (With<UiLeftScrollArea>, Without<UiInspectorScrollArea>),
    >,
    q_left_body: Query<
        &ComputedNode,
        (With<UiLeftBody>, Without<UiLeftScrollArea>, Without<UiInspectorScrollArea>),
    >,
    mut q_insp: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        (With<UiInspectorScrollArea>, Without<UiLeftScrollArea>),
    >,
    q_insp_body: Query<
        &ComputedNode,
        (With<UiInspectorBody>, Without<UiInspectorScrollArea>, Without<UiLeftScrollArea>),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let ui_active = *workspace_tab == WorkbenchWorkspaceTab::Ui
        || multi_window.is_detached(DetachablePanel::UiEditor);
    if *view_mode != AppViewMode::Workbench || !ui_active {
        wheel.clear();
        return;
    }
    let mut dy = 0.0f32;
    for ev in wheel.read() {
        dy += match ev.unit {
            MouseScrollUnit::Line => ev.y * 28.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    if dy.abs() < f32::EPSILON {
        return;
    }
    let is_hovered = |root: Entity| {
        hover_map.values().any(|m| {
            m.keys()
                .any(|&e| e == root || parents.iter_ancestors(e).any(|a| a == root))
        })
    };
    if let Ok((ent, comp, mut sp)) = q_left.single_mut()
        && is_hovered(ent)
    {
        let vh = (comp.size().y * comp.inverse_scale_factor() - 12.0).max(1.0);
        let ch = q_left_body
            .single()
            .ok()
            .map(|b| b.size().y * b.inverse_scale_factor())
            .unwrap_or(0.0);
        sp.y = (sp.y - dy).clamp(0.0, (ch - vh).max(0.0));
        redraw.write(RequestRedraw);
    }
    if let Ok((ent, comp, mut sp)) = q_insp.single_mut()
        && is_hovered(ent)
    {
        let vh = (comp.size().y * comp.inverse_scale_factor() - 12.0).max(1.0);
        let ch = q_insp_body
            .single()
            .ok()
            .map(|b| b.size().y * b.inverse_scale_factor())
            .unwrap_or(0.0);
        sp.y = (sp.y - dy).clamp(0.0, (ch - vh).max(0.0));
        redraw.write(RequestRedraw);
    }
}

// ---------------------------------------------------------------------------
// Visual Canvas + Hierarchy + Inspector Rebuild
// ---------------------------------------------------------------------------

#[derive(SystemParam)]
struct UiEditorHeaderLabels<'w, 's> {
    header: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<UiCenterHeaderLabel>,
            Without<UiDiagBadgeLabel>,
            Without<UiZoomLabel>,
            Without<UiModeToggleLabel>,
        ),
    >,
    diag: Query<
        'w,
        's,
        (&'static mut Text, &'static mut TextColor),
        (
            With<UiDiagBadgeLabel>,
            Without<UiCenterHeaderLabel>,
            Without<UiZoomLabel>,
            Without<UiModeToggleLabel>,
        ),
    >,
    zoom: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<UiZoomLabel>,
            Without<UiCenterHeaderLabel>,
            Without<UiDiagBadgeLabel>,
            Without<UiModeToggleLabel>,
        ),
    >,
    mode: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<UiModeToggleLabel>,
            Without<UiCenterHeaderLabel>,
            Without<UiDiagBadgeLabel>,
            Without<UiZoomLabel>,
        ),
    >,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn rebuild_ui_editor_views(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    multi_window: Res<MultiWindowManager>,
    project: Res<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut images: ResMut<Assets<BevyImage>>,
    q_left_body: Query<Entity, With<UiLeftBody>>,
    q_insp_body: Query<Entity, With<UiInspectorBody>>,
    q_stage: Query<(Entity, &mut Node), (With<UiCanvasStageRoot>, Without<UiVisualViewport>, Without<UiCodePane>)>,
    q_visual_vp: Query<(&ComputedNode, &mut Node), (With<UiVisualViewport>, Without<UiCanvasStageRoot>, Without<UiCodePane>)>,
    mut q_code_pane: Query<&mut Node, (With<UiCodePane>, Without<UiVisualViewport>, Without<UiCanvasStageRoot>)>,
    mut labels: UiEditorHeaderLabels,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    let ui_active = *workspace_tab == WorkbenchWorkspaceTab::Ui
        || multi_window.is_detached(DetachablePanel::UiEditor);
    if *view_mode != AppViewMode::Workbench || !ui_active {
        return;
    }
    if multi_window.is_changed() {
        state.left_dirty = true;
        state.canvas_dirty = true;
    }
    if !state.left_dirty && !state.canvas_dirty && !state.inspector_dirty {
        return;
    }
    let rebuild_left = state.left_dirty;
    let rebuild_canvas = state.canvas_dirty;
    let rebuild_insp = state.inspector_dirty;
    state.left_dirty = false;
    state.canvas_dirty = false;
    state.inspector_dirty = false;
    redraw.write(RequestRedraw);

    // Header labels
    if let Ok(mut hdr) = labels.header.single_mut() {
        let doc_label = state
            .active_doc
            .as_deref()
            .unwrap_or("No UI screen");
        hdr.0 = format!(
            "{doc_label}  ·  {}×{}",
            project.canvas_size.0, project.canvas_size.1
        );
    }
    if let Ok((mut diag_txt, mut diag_col)) = labels.diag.single_mut() {
        let n = state.diagnostics.len();
        if n == 0 {
            diag_txt.0 = "0 issues".to_string();
            diag_col.0 = colors::PLAY_GREEN;
        } else {
            diag_txt.0 = format!("{n} issue(s)");
            diag_col.0 = colors::ERROR_RED;
        }
    }
    if let Ok(mut zoom_txt) = labels.zoom.single_mut() {
        zoom_txt.0 = if (state.zoom - 1.0).abs() < 0.02 {
            "Fit".to_string()
        } else {
            format!("{}%", (state.zoom * 100.0).round() as i32)
        };
    }
    if let Ok(mut mode_txt) = labels.mode.single_mut() {
        mode_txt.0 = if state.code_mode {
            "Visual".to_string()
        } else {
            "Code".to_string()
        };
    }

    // Visual vs Code pane visibility + compute canvas scale
    let mut vp_size = Vec2::new(820.0, 740.0);
    let mut vp_query = q_visual_vp;
    if let Ok((vp_comp, mut vp_node)) = vp_query.single_mut() {
        vp_node.display = if state.code_mode {
            Display::None
        } else {
            Display::Flex
        };
        let sz = vp_comp.size() * vp_comp.inverse_scale_factor();
        if sz.x > 64.0 && sz.y > 64.0 {
            vp_size = sz - Vec2::splat(32.0);
        }
    }
    if let Ok(mut code_node) = q_code_pane.single_mut() {
        code_node.display = if state.code_mode {
            Display::Flex
        } else {
            Display::None
        };
    }

    let cw = project.canvas_size.0.max(1) as f32;
    let ch = project.canvas_size.1.max(1) as f32;
    let fit_scale = (vp_size.x / cw).min(vp_size.y / ch).clamp(0.12, 1.0);
    let scale = (fit_scale * state.zoom).clamp(0.1, 2.0);
    state.canvas_scale = scale;

    if rebuild_left {
        // 1. Rebuild Left Pane (UI Screens + Templates + Widget Hierarchy)
        if let Ok(left_ent) = q_left_body.single() {
            commands.entity(left_ent).despawn_children();
            let ui_docs = collect_ui_doc_paths(&project);

            // Section: UI SCREENS
            let header_screens = spawn_section_title(&mut commands, &format!("UI SCREENS ({})", ui_docs.len()));
            commands.entity(left_ent).add_child(header_screens);

            let screens_wrap = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        max_height: px(152),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        align_content: AlignContent::FlexStart,
                        column_gap: px(4),
                        row_gap: px(4),
                        padding: UiRect::all(px(4)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                        overflow: Overflow {
                            x: OverflowAxis::Clip,
                            y: OverflowAxis::Scroll,
                        },
                    }
                    BackgroundColor({colors::WORKSPACE_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                })
                .id();
            for doc_path in &ui_docs {
                let active = state.active_doc.as_deref() == Some(doc_path.as_str());
                let short = doc_path
                    .strip_prefix("ui/")
                    .unwrap_or(doc_path)
                    .strip_suffix(".hks")
                    .unwrap_or(doc_path)
                    .to_string();
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(7), px(3)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                        BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                        SelectUiDocChip({doc_path.clone()})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_select_ui_doc_press)
                        Children [
                            Text({short})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(10.5),
                            }
                            TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(screens_wrap).add_child(chip);
            }
            commands.entity(left_ent).add_child(screens_wrap);

            // Quick "+ New Screen" template chips
            let tmpl_title = spawn_section_title(&mut commands, "NEW UI TEMPLATE");
            commands.entity(left_ent).add_child(tmpl_title);
            let tmpl_row = commands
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
            for tmpl in [
                UiScreenTemplate::Dialogue,
                UiScreenTemplate::Choice,
                UiScreenTemplate::Title,
                UiScreenTemplate::Menu,
                UiScreenTemplate::Save,
                UiScreenTemplate::Load,
                UiScreenTemplate::History,
                UiScreenTemplate::Settings,
                UiScreenTemplate::Overlay,
            ] {
                let label = format!("+ {}", tmpl.label());
                let btn = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(6), px(2)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({colors::TOOLBAR_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        CreateUiTemplateBtn(tmpl)
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_create_ui_template_press)
                        Children [
                            Text({label})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({colors::CALL_CYAN})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(tmpl_row).add_child(btn);
            }
            commands.entity(left_ent).add_child(tmpl_row);

            // Section: WIDGET HIERARCHY
            let tree_title = spawn_section_title(
                &mut commands,
                &format!("WIDGET HIERARCHY ({})", state.model.nodes.len()),
            );
            commands.entity(left_ent).add_child(tree_title);

            for node in &state.model.nodes {
                let selected = state.selected_widget == Some(node.id);
                let (glyph, accent) = widget_icon_and_color(node.kind);
                let indent = (node.depth as f32 * 12.0).min(72.0);
                let lbl = node.label.clone();
                let row = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(6),
                            padding: UiRect {
                                left: px(6.0 + indent),
                                right: px(6.0),
                                top: px(4.0),
                                bottom: px(4.0),
                            },
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                            overflow: Overflow::clip(),
                        }
                        BackgroundColor({if selected { colors::ROW_SELECTED_BG } else { Color::NONE }})
                        BorderColor::all(if selected { colors::ROW_SELECTED_BORDER } else { Color::NONE })
                        SelectUiWidgetRow({node.id})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_select_widget_row_press)
                        Children [
                            @{icons::icon(glyph, 12.0, accent)}
                            --
                            Text({lbl})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({if selected { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                            TextLayout { linebreak: LineBreak::NoWrap }
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(left_ent).add_child(row);
            }
        }
    }

    if rebuild_canvas {
        // 2. Rebuild Center Visual Canvas
        let mut stage_query = q_stage;
        if let Ok((stage_ent, mut stage_node)) = stage_query.single_mut() {
            stage_node.width = px((cw * scale).round());
            stage_node.height = px((ch * scale).round());
            commands.entity(stage_ent).despawn_children();

            if !state.code_mode {
                // Optional subtle 3x3 guide grid
                if state.show_grid {
                    let grid_color = Color::srgba(1.0, 1.0, 1.0, 0.06);
                    for frac in [0.25f32, 0.5, 0.75] {
                        let vline = commands
                            .spawn((
                                Node {
                                    position_type: PositionType::Absolute,
                                    left: percent(frac * 100.0),
                                    top: px(0),
                                    width: px(1),
                                    height: percent(100),
                                    ..default()
                                },
                                BackgroundColor(grid_color),
                                Pickable::IGNORE,
                            ))
                            .id();
                        let hline = commands
                            .spawn((
                                Node {
                                    position_type: PositionType::Absolute,
                                    left: px(0),
                                    top: percent(frac * 100.0),
                                    width: percent(100),
                                    height: px(1),
                                    ..default()
                                },
                                BackgroundColor(grid_color),
                                Pickable::IGNORE,
                            ))
                            .id();
                        commands.entity(stage_ent).add_children(&[vline, hline]);
                    }
                }

                // Render every parsed widget node in back-to-front order!
                let nodes_snapshot = state.model.nodes.clone();
                let selected_id = state.selected_widget;
                for w in &nodes_snapshot {
                    let [x, y, rw, rh] = w.resolved_rect;
                    let sx = (x * scale).round();
                    let sy = (y * scale).round();
                    let sw = (rw * scale).round().max(12.0);
                    let sh = (rh * scale).round().max(12.0);
                    let is_sel = selected_id == Some(w.id);

                    let tex_id = match w.kind {
                        UiWidgetKind::Image => w.content_literal.as_deref(),
                        UiWidgetKind::Button => w
                            .button_image
                            .as_ref()
                            .and_then(|b| b.literal.as_deref()),
                        UiWidgetKind::Canvas => w
                            .background_image
                            .as_ref()
                            .and_then(|b| b.literal.as_deref()),
                        _ => None,
                    };
                    let tex_handle = tex_id
                        .and_then(|id| state.resolve_texture_handle(id, &project, &mut images));

                    let bg_color = if let Some(ov) = &w.overlay_color {
                        Color::srgba(ov.r, ov.g, ov.b, ov.a)
                    } else if tex_handle.is_some() {
                        Color::NONE
                    } else {
                        match w.kind {
                            UiWidgetKind::Canvas => Color::NONE,
                            UiWidgetKind::Button => Color::srgba(0.18, 0.24, 0.34, 0.72),
                            UiWidgetKind::Image => Color::srgba(0.24, 0.19, 0.30, 0.38),
                            UiWidgetKind::Column | UiWidgetKind::Row | UiWidgetKind::ChoiceOptions => {
                                Color::srgba(0.14, 0.17, 0.22, 0.22)
                            }
                            UiWidgetKind::Text => Color::NONE,
                            _ => Color::srgba(0.18, 0.20, 0.24, 0.45),
                        }
                    };

                    let border_col = if is_sel {
                        colors::GRAPH_NODE_SELECTED_BORDER
                    } else if w.kind == UiWidgetKind::Canvas {
                        Color::NONE
                    } else {
                        Color::srgba(0.55, 0.65, 0.80, 0.28)
                    };
                    let border_w = if is_sel { 2.0 } else { 1.0 };

                    let mut ent_cmd = commands.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(sx),
                            top: px(sy),
                            width: px(sw),
                            height: px(sh),
                            border: UiRect::all(px(border_w)),
                            overflow: Overflow::clip(),
                            display: Display::Flex,
                            align_items: if w.kind == UiWidgetKind::Button {
                                AlignItems::Center
                            } else {
                                AlignItems::FlexStart
                            },
                            justify_content: if w.kind == UiWidgetKind::Button {
                                JustifyContent::Center
                            } else {
                                JustifyContent::FlexStart
                            },
                            ..default()
                        },
                        BackgroundColor(bg_color),
                        BorderColor::all(border_col),
                        UiCanvasWidgetBox(w.id),
                        EntityCursor::System(if w.kind == UiWidgetKind::Canvas {
                            SystemCursorIcon::Default
                        } else {
                            SystemCursorIcon::Grab
                        }),
                    ));
                    ent_cmd.observe(on_canvas_widget_press);
                    let w_ent = ent_cmd.id();

                    if let Some(handle) = tex_handle {
                        let img_ent = commands
                            .spawn((
                                Node {
                                    width: percent(100),
                                    height: percent(100),
                                    ..default()
                                },
                                ImageNode::new(handle),
                                Pickable::IGNORE,
                            ))
                            .id();
                        commands.entity(w_ent).add_child(img_ent);
                    } else if w.kind == UiWidgetKind::Text {
                        let preview_txt = mock_preview_text(
                            w.content_literal.as_deref(),
                            w.content_raw.as_deref(),
                        );
                        let fs = (w.font_size.as_ref().map_or(36.0, |f| f.value) * scale)
                            .clamp(8.0, 72.0);
                        let col = w.color.as_ref().map_or(Color::WHITE, |c| {
                            Color::srgba(c.r, c.g, c.b, c.a)
                        });
                        let txt_ent = commands
                            .spawn_scene(bsn! {
                                Text({preview_txt})
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                                    font_size: FontSize::Px(fs),
                                }
                                TextColor({col})
                                Pickable::IGNORE
                            })
                            .id();
                        commands.entity(w_ent).add_child(txt_ent);
                    } else if w.kind == UiWidgetKind::Image {
                        let ph = w.content_literal.clone().unwrap_or_else(|| "Image".into());
                        let lbl_ent = commands
                            .spawn_scene(bsn! {
                                Text({ph})
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::MONO),
                                    font_size: FontSize::Px(10.0),
                                }
                                TextColor({colors::TEXT_MUTED})
                                Pickable::IGNORE
                            })
                            .id();
                        commands.entity(w_ent).add_child(lbl_ent);
                    }

                    // Bottom-right corner resize handle on the currently selected non-canvas widget!
                    if is_sel && w.kind != UiWidgetKind::Canvas {
                        let handle_ent = commands
                            .spawn((
                                Node {
                                    position_type: PositionType::Absolute,
                                    right: px(-1),
                                    bottom: px(-1),
                                    width: px(10),
                                    height: px(10),
                                    border: UiRect::all(px(1)),
                                    ..default()
                                },
                                BackgroundColor(colors::GRAPH_NODE_SELECTED_BORDER),
                                BorderColor::all(Color::WHITE),
                                UiCanvasResizeHandle(w.id),
                                EntityCursor::System(SystemCursorIcon::NwseResize),
                            ))
                            .observe(on_canvas_resize_press)
                            .id();
                        commands.entity(w_ent).add_child(handle_ent);
                    }

                    commands.entity(stage_ent).add_child(w_ent);
                }
            }
        }
    }

    // 3. Rebuild Right Inspector Pane
    if rebuild_insp && let Ok(insp_ent) = q_insp_body.single() {
        commands.entity(insp_ent).despawn_children();
        if let Some(sel_id) = state.selected_widget
            && let Some(node) = state.model.node(sel_id).cloned()
        {
            let (glyph, accent) = widget_icon_and_color(node.kind);
            let badge_hdr = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::axes(px(8), px(6)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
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
                            @{icons::icon(glyph, 13.0, accent)}
                            --
                            Text({node.kind.display_name().to_string()})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(12.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                        ]
                        --
                        Text({format!("{}×{}", node.resolved_rect[2].round() as i32, node.resolved_rect[3].round() as i32)})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                    ]
                })
                .id();
            commands.entity(insp_ent).add_child(badge_hdr);

            // Geometry fields (X, Y, W, H)
            let geom_title = spawn_section_title(&mut commands, "TRANSFORM");
            commands.entity(insp_ent).add_child(geom_title);

            let row_xy = spawn_two_field_row(
                &mut commands,
                "X",
                UiFieldKind::PosX,
                format!("{}", node.resolved_rect[0].round() as i32),
                "Y",
                UiFieldKind::PosY,
                format!("{}", node.resolved_rect[1].round() as i32),
            );
            let row_wh = spawn_two_field_row(
                &mut commands,
                "W",
                UiFieldKind::Width,
                format!("{}", node.resolved_rect[2].round() as i32),
                "H",
                UiFieldKind::Height,
                format!("{}", node.resolved_rect[3].round() as i32),
            );
            commands.entity(insp_ent).add_children(&[row_xy, row_wh]);

            // Content / Asset field
            if let Some(content) = &node.content_raw {
                let lbl = match node.kind {
                    UiWidgetKind::Image => "Asset Texture",
                    UiWidgetKind::Text => "Text Expression",
                    _ => "Argument",
                };
                let f = spawn_single_field_row(
                    &mut commands,
                    lbl,
                    UiFieldKind::Content,
                    content.clone(),
                );
                commands.entity(insp_ent).add_child(f);
            }

            // Style fields
            if matches!(node.kind, UiWidgetKind::Text | UiWidgetKind::Button) || node.font_size.is_some() {
                let fs_val = node
                    .font_size
                    .as_ref()
                    .map_or("36".to_string(), |f| format!("{}", f.value));
                let fs_row = spawn_single_field_row(
                    &mut commands,
                    "Font Size",
                    UiFieldKind::FontSize,
                    fs_val,
                );
                commands.entity(insp_ent).add_child(fs_row);
            }

            if matches!(node.kind, UiWidgetKind::Text) || node.color.is_some() {
                let col_val = node.color.as_ref().map_or(
                    "1.0, 1.0, 1.0, 1.0".to_string(),
                    |c| format!("{:.2}, {:.2}, {:.2}, {:.2}", c.r, c.g, c.b, c.a),
                );
                let col_row = spawn_single_field_row(
                    &mut commands,
                    "Color RGBA",
                    UiFieldKind::ColorRgba,
                    col_val,
                );
                commands.entity(insp_ent).add_child(col_row);
            }

            let vis_val = node
                .visible
                .as_ref()
                .map(|v| v.raw.clone())
                .unwrap_or_default();
            let vis_row = spawn_single_field_row(
                &mut commands,
                "Visible",
                UiFieldKind::Visible,
                vis_val.clone(),
            );
            commands.entity(insp_ent).add_child(vis_row);
            let vis_chips = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                })
                .id();
            for (expr, lbl) in [("", "Always"), ("true", "True"), ("false", "Hidden")] {
                let active = vis_val.trim() == expr;
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(6), px(2)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                        BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                        QuickVisibleExprChip({expr.to_string()})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_quick_visible_chip_press)
                        Children [
                            Text({lbl})
                            TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(10.0) }
                            TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(vis_chips).add_child(chip);
            }
            commands.entity(insp_ent).add_child(vis_chips);

            if node.kind == UiWidgetKind::Button
                || node.button_image.is_some()
                || node.hovered_button_image.is_some()
                || node.on_click_raw.is_some()
            {
                let bi_val = node
                    .button_image
                    .as_ref()
                    .map_or(String::new(), |p| p.raw.clone());
                let hi_val = node
                    .hovered_button_image
                    .as_ref()
                    .map_or(String::new(), |p| p.raw.clone());
                let oc_val = node.on_click_raw.clone().unwrap_or_default();
                let bi_row = spawn_single_field_row(
                    &mut commands,
                    "Button Image",
                    UiFieldKind::ButtonImage,
                    bi_val,
                );
                let hi_row = spawn_single_field_row(
                    &mut commands,
                    "Hovered Image",
                    UiFieldKind::HoveredButtonImage,
                    hi_val,
                );
                commands.entity(insp_ent).add_children(&[bi_row, hi_row]);

                // Structured On Click Action Picker (with 1-click Code toggle)
                let parsed_action = parse_ui_click_action(&oc_val);
                let show_raw_code = state.on_click_code_mode
                    || matches!(parsed_action, ParsedUiClickAction::Custom(_));
                let oc_card = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(5),
                            padding: UiRect::all(px(6)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({colors::GRAPH_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                justify_content: JustifyContent::SpaceBetween,
                            }
                            Children [
                                Text("On Click Action")
                                TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.5) }
                                TextColor({colors::TEXT_PRIMARY})
                                --
                                Node {
                                    padding: UiRect::axes(px(5), px(1)),
                                    border: UiRect::all(px(1)),
                                    border_radius: BorderRadius::all(px(3)),
                                }
                                BackgroundColor({if show_raw_code { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                                BorderColor::all(if show_raw_code { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                                ToggleOnClickCodeModeBtn
                                Tooltip("Toggle structured action picker / raw HKS code")
                                EntityCursor::System(SystemCursorIcon::Pointer)
                                on(on_toggle_on_click_code_mode)
                                Children [
                                    Text("Code")
                                    TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                    TextColor({if show_raw_code { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                                    Pickable::IGNORE
                                ]
                            ]
                        ]
                    })
                    .id();

                let active_ui_path = state.active_doc.as_deref().unwrap_or("ui/screen.hks");
                let first_story = project
                    .documents
                    .keys()
                    .find(|p| !project.is_ui_script(p))
                    .map(|p| EditorProject::format_relative_script_target(active_ui_path, p))
                    .unwrap_or_else(|| "@root.startup".to_string());
                let ui_fn_ref = |target_path: &str| -> String {
                    let mod_ref =
                        EditorProject::format_relative_script_target(active_ui_path, target_path);
                    let fn_name = project
                        .documents
                        .get(target_path)
                        .and_then(|d| hiraku_script::parse_program(&d.source).ok())
                        .and_then(|p| hiraku_ui::exported_ui_functions(&p).into_iter().next())
                        .unwrap_or_else(|| "view".to_string());
                    format!("{mod_ref}.{fn_name}")
                };
                let first_ui = project
                    .documents
                    .keys()
                    .find(|p| project.is_ui_script(p))
                    .map(|p| ui_fn_ref(p))
                    .unwrap_or_else(|| "@root.ui.title.view".to_string());

                let raw_on_click = node.on_click_raw.as_deref().unwrap_or("");
                let action_presets = [
                    ("None", String::new(), matches!(parsed_action, ParsedUiClickAction::None)),
                    (
                        "Goto Script",
                        format!("story.goto({first_story})"),
                        matches!(parsed_action, ParsedUiClickAction::Goto(_)),
                    ),
                    (
                        "Open UI",
                        format!("ui.open({first_ui})"),
                        matches!(parsed_action, ParsedUiClickAction::OpenUi(_)),
                    ),
                    (
                        "Close",
                        "close()".to_string(),
                        matches!(parsed_action, ParsedUiClickAction::Close),
                    ),
                    (
                        "Start Game",
                        "close(\"newGame\")".to_string(),
                        raw_on_click.contains("close(\"newGame\")")
                            || raw_on_click.contains("close(\"start\")"),
                    ),
                    (
                        "Save",
                        "storage.save(\"slot_1\")".to_string(),
                        matches!(parsed_action, ParsedUiClickAction::Save(_)),
                    ),
                    (
                        "Load",
                        "storage.load(\"slot_1\")".to_string(),
                        matches!(parsed_action, ParsedUiClickAction::Load(_)),
                    ),
                    (
                        "Auto",
                        "preferences.setAutoDialogue(!dialogue.autoEnabled)".to_string(),
                        raw_on_click.contains("setAutoDialogue"),
                    ),
                    (
                        "Skip",
                        "preferences.setFastForward(!dialogue.fastForwardEnabled)".to_string(),
                        raw_on_click.contains("setFastForward"),
                    ),
                    (
                        "Hide UI",
                        "story.hideInterface()".to_string(),
                        raw_on_click.contains("hideInterface"),
                    ),
                    (
                        "Voice",
                        "audio.playVoice(dialogue.voice)".to_string(),
                        raw_on_click.contains("playVoice"),
                    ),
                    (
                        "Exit",
                        "exit()".to_string(),
                        raw_on_click.trim() == "exit()",
                    ),
                ];

                let preset_wrap = commands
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
                for (lbl, expr, active) in action_presets {
                    let chip = commands
                        .spawn_scene(bsn! {
                            Node {
                                padding: UiRect::axes(px(6), px(2)),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(3)),
                            }
                            BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                            BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                            QuickOnClickExprChip({expr})
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_quick_on_click_chip_press)
                            Children [
                                Text({lbl})
                                TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(10.0) }
                                TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(preset_wrap).add_child(chip);
                }
                commands.entity(oc_card).add_child(preset_wrap);

                // Target picker chips tailored to the selected structured action
                if !show_raw_code {
                    match &parsed_action {
                        ParsedUiClickAction::Goto(cur_target) => {
                            let target_wrap = commands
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
                            for p in project
                                .documents
                                .keys()
                                .filter(|p| !project.is_ui_script(p))
                                .take(10)
                            {
                                let rel = EditorProject::format_relative_script_target(active_ui_path, p);
                                let active = cur_target == &rel;
                                let expr = format!("story.goto({rel})");
                                let chip = commands
                                    .spawn_scene(bsn! {
                                        Node {
                                            padding: UiRect::axes(px(5), px(2)),
                                            border: UiRect::all(px(1)),
                                            border_radius: BorderRadius::all(px(3)),
                                        }
                                        BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                                        BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                                        QuickOnClickExprChip({expr})
                                        EntityCursor::System(SystemCursorIcon::Pointer)
                                        on(on_quick_on_click_chip_press)
                                        Children [
                                            Text({rel})
                                            TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                            TextColor({colors::TEXT_PRIMARY})
                                            Pickable::IGNORE
                                        ]
                                    })
                                    .id();
                                commands.entity(target_wrap).add_child(chip);
                            }
                            commands.entity(oc_card).add_child(target_wrap);
                        }
                        ParsedUiClickAction::OpenUi(cur_target) => {
                            let target_wrap = commands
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
                            for p in project
                                .documents
                                .keys()
                                .filter(|p| project.is_ui_script(p))
                                .take(10)
                            {
                                let rel = ui_fn_ref(p);
                                let active = cur_target == &rel;
                                let expr = format!("ui.open({rel})");
                                let chip = commands
                                    .spawn_scene(bsn! {
                                        Node {
                                            padding: UiRect::axes(px(5), px(2)),
                                            border: UiRect::all(px(1)),
                                            border_radius: BorderRadius::all(px(3)),
                                        }
                                        BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                                        BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                                        QuickOnClickExprChip({expr})
                                        EntityCursor::System(SystemCursorIcon::Pointer)
                                        on(on_quick_on_click_chip_press)
                                        Children [
                                            Text({rel})
                                            TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                            TextColor({colors::TEXT_PRIMARY})
                                            Pickable::IGNORE
                                        ]
                                    })
                                    .id();
                                commands.entity(target_wrap).add_child(chip);
                            }
                            commands.entity(oc_card).add_child(target_wrap);
                        }
                        ParsedUiClickAction::Save(slot) | ParsedUiClickAction::Load(slot) => {
                            let is_save = matches!(parsed_action, ParsedUiClickAction::Save(_));
                            let fn_name = if is_save { "storage.save" } else { "storage.load" };
                            let slot_row = commands
                                .spawn_scene(bsn! {
                                    Node {
                                        width: percent(100),
                                        display: Display::Flex,
                                        flex_direction: FlexDirection::Row,
                                        column_gap: px(4),
                                    }
                                })
                                .id();
                            for s in ["\"slot_1\"", "\"slot_2\"", "\"slot_3\"", "\"quick\""] {
                                let active = slot == s;
                                let expr = format!("{fn_name}({s})");
                                let chip = commands
                                    .spawn_scene(bsn! {
                                        Node {
                                            padding: UiRect::axes(px(6), px(2)),
                                            border: UiRect::all(px(1)),
                                            border_radius: BorderRadius::all(px(3)),
                                        }
                                        BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                                        BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                                        QuickOnClickExprChip({expr})
                                        EntityCursor::System(SystemCursorIcon::Pointer)
                                        on(on_quick_on_click_chip_press)
                                        Children [
                                            Text({format!("Slot {s}")})
                                            TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                            TextColor({colors::TEXT_PRIMARY})
                                            Pickable::IGNORE
                                        ]
                                    })
                                    .id();
                                commands.entity(slot_row).add_child(chip);
                            }
                            commands.entity(oc_card).add_child(slot_row);
                        }
                        _ => {}
                    }
                }

                if show_raw_code {
                    let oc_row = spawn_single_field_row(
                        &mut commands,
                        "onClick { ... }",
                        UiFieldKind::OnClick,
                        oc_val,
                    );
                    commands.entity(oc_card).add_child(oc_row);
                }
                commands.entity(insp_ent).add_child(oc_card);
            }

            // Quick Texture picker chips for Image widgets
            if node.kind == UiWidgetKind::Image {
                let tex_candidates: Vec<String> = project
                    .assets
                    .texture_candidates()
                    .into_iter()
                    .map(|(id, _)| id)
                    .filter(|id| !id.contains("/arm") && !id.contains("/eyes") && !id.contains("/mouth"))
                    .take(16)
                    .collect();
                if !tex_candidates.is_empty() {
                    let t_hdr = spawn_section_title(&mut commands, "QUICK TEXTURE PICKER");
                    commands.entity(insp_ent).add_child(t_hdr);
                    let wrap = commands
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
                    for tid in tex_candidates {
                        let active = node.content_literal.as_deref() == Some(tid.as_str());
                        let chip = commands
                            .spawn_scene(bsn! {
                                Node {
                                    padding: UiRect::axes(px(6), px(2)),
                                    border: UiRect::all(px(1)),
                                    border_radius: BorderRadius::all(px(4)),
                                }
                                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                                QuickTextureChip({tid.clone()})
                                EntityCursor::System(SystemCursorIcon::Pointer)
                                on(on_quick_texture_chip_press)
                                Children [
                                    Text({tid})
                                    TextFont {
                                        font: FontSourceTemplate::Handle(fonts::MONO),
                                        font_size: FontSize::Px(9.5),
                                    }
                                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                                    Pickable::IGNORE
                                ]
                            })
                            .id();
                        commands.entity(wrap).add_child(chip);
                    }
                    commands.entity(insp_ent).add_child(wrap);
                }
            }

            // Diagnostics box if any
            if !state.diagnostics.is_empty() {
                let d_hdr = spawn_section_title(&mut commands, "UI DIAGNOSTICS");
                commands.entity(insp_ent).add_child(d_hdr);
                for diag in state.diagnostics.iter().take(6) {
                    let d_msg = diag.clone();
                    let box_ent = commands
                        .spawn_scene(bsn! {
                            Node {
                                width: percent(100),
                                padding: UiRect::all(px(6)),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(4)),
                            }
                            BackgroundColor({Color::srgba(0.45, 0.12, 0.12, 0.25)})
                            BorderColor::all(colors::ERROR_RED.with_alpha(0.55))
                            Children [
                                Text({d_msg})
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::MONO),
                                    font_size: FontSize::Px(10.0),
                                }
                                TextColor({colors::ERROR_RED})
                                TextLayout::new(Justify::Left, LineBreak::AnyCharacter)
                            ]
                        })
                        .id();
                    commands.entity(insp_ent).add_child(box_ent);
                }
            }
        } else {
            let empty = commands
                .spawn_scene(bsn! {
                    Text("Select a UI screen or widget to inspect and edit its layout.")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .id();
            commands.entity(insp_ent).add_child(empty);
        }
    }
}

fn seed_ui_editor_inputs(
    project: Res<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut q_code: Query<&mut EditableText, (With<UiCodeEditorInput>, Without<UiFieldSeed>)>,
    mut q_fields: Query<(Entity, &UiFieldSeed, &mut EditableText), Without<UiCodeEditorInput>>,
    mut commands: Commands,
) {
    if state.code_mode
        && state.pending_code_seed
        && let Ok(mut editable) = q_code.single_mut()
    {
        let src = state
            .active_doc
            .as_deref()
            .and_then(|p| project.documents.get(p))
            .map(|d| d.source.clone())
            .unwrap_or_default();
        editable.queue_edit(TextEdit::SelectAll);
        editable.queue_edit(TextEdit::Insert(src.into()));
        editable.queue_edit(TextEdit::LineStart(false));
        state.pending_code_seed = false;
    }

    if state.pending_field_seed {
        let mut any = false;
        for (ent, seed, mut editable) in &mut q_fields {
            editable.queue_edit(TextEdit::SelectAll);
            editable.queue_edit(TextEdit::Insert(seed.0.clone().into()));
            editable.queue_edit(TextEdit::LineStart(false));
            commands.entity(ent).remove::<UiFieldSeed>();
            any = true;
        }
        if any {
            state.pending_field_seed = false;
        }
    }
}

fn spawn_section_title(commands: &mut Commands, title: &str) -> Entity {
    let text = title.to_string();
    commands
        .spawn_scene(bsn! {
            Text({text})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(9.5),
            }
            TextColor({colors::TEXT_MUTED})
        })
        .id()
}

fn spawn_single_field_row(
    commands: &mut Commands,
    label: &str,
    kind: UiFieldKind,
    seed: String,
) -> Entity {
    let lbl = label.to_string();
    commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(3),
            }
            Children [
                Text({lbl})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_MUTED})
                --
                @FeathersTextInputContainer
                Node {
                    width: percent(100),
                    height: px(25),
                    align_items: AlignItems::Center,
                }
                Children [
                    @FeathersTextInput
                    UiFieldInput({kind})
                    UiFieldSeed({seed})
                    on(on_ui_field_changed)
                ]
            ]
        })
        .id()
}

fn spawn_two_field_row(
    commands: &mut Commands,
    l1: &str,
    k1: UiFieldKind,
    s1: String,
    l2: &str,
    k2: UiFieldKind,
    s2: String,
) -> Entity {
    let a = spawn_single_field_row(commands, l1, k1, s1);
    let b = spawn_single_field_row(commands, l2, k2, s2);
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                column_gap: px(6),
            }
        })
        .id();
    let wrap_a = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
            }
        })
        .add_child(a)
        .id();
    let wrap_b = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
            }
        })
        .add_child(b)
        .id();
    commands.entity(row).add_children(&[wrap_a, wrap_b]);
    row
}

fn widget_icon_and_color(kind: UiWidgetKind) -> (Icon, Color) {
    match kind {
        UiWidgetKind::Canvas => (Icon::Monitor, colors::GRAPH_NODE_SELECTED_BORDER),
        UiWidgetKind::Column => (Icon::Rows2, colors::TEXT_MUTED),
        UiWidgetKind::Row => (Icon::Columns2, colors::TEXT_MUTED),
        UiWidgetKind::Image => (Icon::Image, Color::srgb(0.58, 0.80, 1.0)),
        UiWidgetKind::Text => (Icon::Type, Color::srgb(0.95, 0.80, 0.45)),
        UiWidgetKind::Button => (Icon::MousePointerClick, Color::srgb(0.55, 0.90, 0.65)),
        UiWidgetKind::ChoiceOptions => (Icon::GitBranch, Color::srgb(0.84, 0.56, 0.98)),
        _ => (Icon::Square, colors::TEXT_MUTED),
    }
}

fn mock_preview_text(literal: Option<&str>, raw: Option<&str>) -> String {
    if let Some(lit) = literal
        && !lit.is_empty()
    {
        return lit.to_string();
    }
    let expr = raw.unwrap_or("");
    if expr.contains("dialogue.speaker") || expr.contains("nameFirst") || expr.contains("fallbackName") {
        "Speaker".to_string()
    } else if expr.contains("dialogue.text") || expr.contains("printerPage") {
        "Lorem ipsum dolor sit amet, consectetur adipiscing elit. Sed do eiusmod tempor incididunt ut labore et dolore magna aliqua.".to_string()
    } else if expr.contains("dialogue.secondaryText") {
        "Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris.".to_string()
    } else if expr.contains("choice.prompt") {
        "Choice Prompt".to_string()
    } else if expr == "label" {
        "Choice Option".to_string()
    } else if !expr.is_empty() {
        format!("{{{expr}}}")
    } else {
        "Text".to_string()
    }
}
