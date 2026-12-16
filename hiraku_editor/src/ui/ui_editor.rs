//! Visual UI Editor workspace tab (`WorkbenchWorkspaceTab::Ui`).
//!
//! Provides a 3-pane pure-GUI workspace for authoring Hiraku UI component screens (`ui/*.hks`):
//! - Left pane: Custom UI Screen creator (`+ Screen`, `Rename`, `Duplicate`, `Delete`), screen
//!   list, multi-export `global fn` entry selector, quick templates, widget & control-flow tree
//!   hierarchy, and full widget/logic insertion palette.
//! - Center pane: Interactive scaled logical canvas with Preview State switcher (`Normal | Hovered
//!   | Pressed | Disabled`), bounded 64-entry LRU texture cache (including PSD-cached assets via
//!   `VfsOverlay`), styled widget previews, direct drag-to-move and corner drag-to-resize, plus a
//!   toggleable live monospace Code view and real-time single-entry engine UI diagnostics.
//! - Right pane: Collapsible Screen Header, State & Helpers drawer (typed screen params, `close`
//!   callback, `@module` imports, `global var` state, helper `fn`s), structured widget inspector,
//!   categorized `+ Add Modifier` picker & active modifier list, fast `matching_texture_ids`
//!   texture picker chips, and diagnostics.

use std::collections::{HashMap, VecDeque};
use std::ops::Range;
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
        UiDocumentModel, UiInsertWidgetKind, UiModifierCategory, UiScreenTemplate, UiWidgetKind,
        add_helper_function, add_module_import, add_module_state_var, custom_ui_screen_starter,
        delete_widget_node, insert_widget_into_container, move_widget_sibling,
        parse_ui_document_entry, remove_entry_param, remove_outline_span,
        remove_widget_modifier_at, set_entry_close_callback, ui_modifier_catalog,
        ui_modifier_spec, ui_screen_template, update_widget_button_image, update_widget_color,
        update_widget_content, update_widget_enabled, update_widget_font_size,
        update_widget_hovered_button_image, update_widget_on_click, update_widget_rect,
        update_widget_visible, upsert_entry_param,
        upsert_widget_modifier, upsert_widget_modifier_at,
    },
};
use crate::theme::colors;
use crate::ui::multi_window::{
    DetachPanelButton, DetachPanelIcon, DetachablePanel, MultiWindowManager, PanelWindowQuery,
    on_toggle_detach_panel_clicked,
};
use crate::ui::start_screen::AppViewMode;

const MAX_UI_TEXTURE_CACHE: usize = 64;
const MAX_UI_PREVIEW_TEXTURE_DIM: u32 = 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UiPreviewState {
    #[default]
    Normal,
    Hovered,
    Pressed,
    Disabled,
}

impl UiPreviewState {
    fn short_label(self) -> &'static str {
        match self {
            Self::Normal => "Norm",
            Self::Hovered => "Hov",
            Self::Pressed => "Prs",
            Self::Disabled => "Dis",
        }
    }
}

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
    pub active_entry: Option<String>,
    pub selected_widget: Option<usize>,
    pub code_mode: bool,
    pub on_click_code_mode: bool,
    pub show_grid: bool,
    pub zoom: f32,
    pub preview_state: UiPreviewState,
    pub modifier_category: UiModifierCategory,
    pub screen_drawer_open: bool,
    pub model: UiDocumentModel,
    pub diagnostics: Vec<String>,
    custom_screen_name: String,
    screen_status_msg: Option<String>,
    texture_filter: String,
    draft_param_name: String,
    draft_param_type: String,
    draft_import_names: String,
    draft_import_module: String,
    draft_var_name: String,
    draft_var_type: String,
    draft_var_init: String,
    draft_helper_name: String,
    draft_helper_params: String,
    draft_helper_ret: String,
    draft_helper_body: String,
    last_project_revision: u64,
    last_active_doc: Option<String>,
    last_active_entry: Option<String>,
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
    texture_cache_order: VecDeque<String>,
    canvas_scale: f32,
}

impl Default for UiEditorState {
    fn default() -> Self {
        Self {
            active_doc: None,
            active_entry: None,
            selected_widget: None,
            code_mode: false,
            on_click_code_mode: false,
            show_grid: true,
            zoom: 1.0,
            preview_state: UiPreviewState::Normal,
            modifier_category: UiModifierCategory::Layout,
            screen_drawer_open: false,
            model: UiDocumentModel::default(),
            diagnostics: Vec::new(),
            custom_screen_name: String::new(),
            screen_status_msg: None,
            texture_filter: String::new(),
            draft_param_name: String::new(),
            draft_param_type: "Int".to_string(),
            draft_import_names: String::new(),
            draft_import_module: "@ui.locale".to_string(),
            draft_var_name: String::new(),
            draft_var_type: "Int".to_string(),
            draft_var_init: "0".to_string(),
            draft_helper_name: String::new(),
            draft_helper_params: String::new(),
            draft_helper_ret: "String".to_string(),
            draft_helper_body: "\"\"".to_string(),
            last_project_revision: u64::MAX,
            last_active_doc: None,
            last_active_entry: None,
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
            texture_cache_order: VecDeque::new(),
            canvas_scale: 0.35,
        }
    }
}

impl UiEditorState {
    fn invalidate_textures(&mut self) {
        self.catalog = None;
        self.catalog_root = None;
        self.texture_handles.clear();
        self.texture_cache_order.clear();
    }

    fn resolve_texture_handle(
        &mut self,
        texture_id: &str,
        project: &EditorProject,
        images: &mut Assets<BevyImage>,
    ) -> Option<Handle<BevyImage>> {
        if let Some(cached) = self.texture_handles.get(texture_id).cloned() {
            if let Some(pos) = self
                .texture_cache_order
                .iter()
                .position(|k| k.as_str() == texture_id)
            {
                self.texture_cache_order.remove(pos);
            }
            self.texture_cache_order.push_back(texture_id.to_string());
            return cached;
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
            let (mut w, mut h) = rgba.dimensions();
            if w == 0 || h == 0 {
                return None;
            }
            if w > MAX_UI_PREVIEW_TEXTURE_DIM || h > MAX_UI_PREVIEW_TEXTURE_DIM {
                let scale = (MAX_UI_PREVIEW_TEXTURE_DIM as f32 / w.max(h) as f32).min(1.0);
                let nw = ((w as f32 * scale).round() as u32).max(1);
                let nh = ((h as f32 * scale).round() as u32).max(1);
                rgba = image::imageops::resize(
                    &rgba,
                    nw,
                    nh,
                    image::imageops::FilterType::Triangle,
                );
                w = nw;
                h = nh;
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
        self.texture_cache_order.push_back(texture_id.to_string());
        while self.texture_handles.len() > MAX_UI_TEXTURE_CACHE {
            if let Some(oldest) = self.texture_cache_order.pop_front() {
                self.texture_handles.remove(&oldest);
            } else {
                break;
            }
        }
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

#[derive(Component, Clone, Default)]
struct SelectUiEntryChip(String);

#[derive(Component, Clone, Copy, Default)]
struct CreateCustomUiScreenBtn;

#[derive(Component, Clone, Copy, Default)]
struct RenameUiScreenBtn;

#[derive(Component, Clone, Copy, Default)]
struct DuplicateUiScreenBtn;

#[derive(Component, Clone, Copy, Default)]
struct DeleteUiScreenBtn;

#[derive(Component, Clone, Copy, Default)]
struct PreviewStateChip(UiPreviewState);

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

#[derive(Component, Clone, Default)]
struct QuickEnabledExprChip(String);

#[derive(Component, Default, Clone, Copy)]
struct ToggleOnClickCodeModeBtn;

#[derive(Component, Clone, Copy, Default)]
struct SelectModifierCategoryBtn(UiModifierCategory);

#[derive(Component, Clone, Default)]
struct AddUiModifierChip(String);

#[derive(Component, Clone, Copy, Default)]
struct RemoveUiModifierBtn(usize);

#[derive(Component, Clone, Copy, Default)]
struct UiModifierValueInput(usize);

#[derive(Component, Clone, Default)]
struct QuickModifierPresetChip {
    modifier_index: usize,
    value: String,
}

#[derive(Component, Clone, Copy, Default)]
struct ToggleScreenDrawerBtn;

#[derive(Component, Clone, Default)]
struct SetCloseCallbackBtn(Option<String>);

#[derive(Component, Clone, Default)]
struct RemoveEntryParamBtn(String);

#[derive(Component, Clone, Copy, Default)]
struct AddEntryParamBtn;

#[derive(Component, Clone, Default)]
struct RemoveOutlineSpanBtn(Range<usize>);

#[derive(Component, Clone, Copy, Default)]
struct AddModuleImportBtn;

#[derive(Component, Clone, Copy, Default)]
struct AddStateVarBtn;

#[derive(Component, Clone, Copy, Default)]
struct AddHelperFnBtn;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum UiDraftField {
    #[default]
    CustomScreenName,
    TextureFilter,
    ParamName,
    ParamType,
    ImportNames,
    ImportModule,
    VarName,
    VarType,
    VarInit,
    HelperName,
    HelperParams,
    HelperRet,
    HelperBody,
}

#[derive(Component, Clone, Copy, Default)]
struct UiDraftInput(UiDraftField);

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
    Enabled,
    ButtonImage,
    HoveredButtonImage,
    OnClick,
    OnClickCloseVal,
    OnClickBgmTrack,
    OnClickStateVar,
    OnClickStateVal,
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
                width: px(296),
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
                // Bottom widget & logic insertion palette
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
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("+ Slider") },
                        @variant: ButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Slider)
                    Tooltip("Insert Slider Control")
                    on(on_insert_widget_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("+ Toggle") },
                        @variant: ButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Toggle)
                    Tooltip("Insert Toggle Switch")
                    on(on_insert_widget_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("+ Check") },
                        @variant: ButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Checkbox)
                    Tooltip("Insert Checkbox Control")
                    on(on_insert_widget_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("+ Scroll") },
                        @variant: ButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Scrollable)
                    Tooltip("Insert Scrollable Container")
                    on(on_insert_widget_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("+ Prog") },
                        @variant: ButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Progress)
                    Tooltip("Insert Progress Bar")
                    on(on_insert_widget_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("+ Input") },
                        @variant: ButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::TextInput)
                    Tooltip("Insert TextInput Field")
                    on(on_insert_widget_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("+ Space") },
                        @variant: ButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Spacer)
                    Tooltip("Insert Spacer")
                    on(on_insert_widget_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("+ Choice") },
                        @variant: ButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::ChoiceOptions)
                    Tooltip("Insert ChoiceOptions Block")
                    on(on_insert_widget_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("+ If") },
                        @variant: ButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::IfBlock)
                    Tooltip("Insert Conditional If Block")
                    on(on_insert_widget_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @caption("+ Loop") },
                        @variant: ButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::WhileLoop)
                    Tooltip("Insert While Loop Block")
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
                        Node {
                            display: Display::None,
                        }
                        Text("")
                        UiDiagBadgeLabel
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::ERROR_RED})
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                    Children [
                        // Canvas Preview State switcher: Normal | Hovered | Pressed | Disabled
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(2),
                            margin: UiRect::right(px(4)),
                        }
                        Children [
                            @{preview_state_pill(UiPreviewState::Normal, "Preview Normal State")}
                            --
                            @{preview_state_pill(UiPreviewState::Hovered, "Preview Hovered State")}
                            --
                            @{preview_state_pill(UiPreviewState::Pressed, "Preview Pressed State")}
                            --
                            @{preview_state_pill(UiPreviewState::Disabled, "Preview Disabled State")}
                        ]
                        --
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
                // Raw `.hks` Code Editor View (hidden unless `code_mode == true`)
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
            // RIGHT PANE: Structured UI Widget Inspector & Screen Drawer
            Node {
                width: px(328),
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

fn preview_state_pill(preview_state: UiPreviewState, tip: &'static str) -> impl Scene {
    let label = preview_state.short_label();
    let active = preview_state == UiPreviewState::Normal;
    bsn! {
        Node {
            padding: UiRect::axes(px(5), px(2)),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(3)),
        }
        BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
        BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
        PreviewStateChip(preview_state)
        Tooltip(tip)
        EntityCursor::System(SystemCursorIcon::Pointer)
        on(on_select_preview_state_press)
        Children [
            Text(label)
            TextFont {
                font: FontSourceTemplate::Handle(fonts::MONO),
                font_size: FontSize::Px(9.5),
            }
            TextColor({colors::TEXT_PRIMARY})
            Pickable::IGNORE
        ]
    }
}

fn quick_hash(s: &str) -> u64 {
    use std::hash::BuildHasher;
    foldhash::fast::FixedState::with_seed(0).hash_one(s)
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

fn normalize_custom_ui_path(raw: &str) -> String {
    let cleaned = raw
        .trim()
        .replace('\\', "/")
        .trim_matches('/')
        .to_string();
    let base = if cleaned.is_empty() {
        "ui/custom_screen.hks".to_string()
    } else if cleaned.starts_with("ui/") {
        cleaned
    } else {
        format!("ui/{cleaned}")
    };
    if base.ends_with(".hks") {
        base
    } else {
        format!("{base}.hks")
    }
}

fn title_from_ui_path(path: &str) -> String {
    let stem = path
        .rsplit('/')
        .next()
        .unwrap_or(path)
        .strip_suffix(".hks")
        .unwrap_or(path);
    stem.split(['_', '-'])
        .filter(|s| !s.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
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
        state.active_entry = None;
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

    let asset_sig =
        project.assets.engine_catalog.textures.len() ^ (project.psd_sources.len() << 16);
    if state.last_asset_count != asset_sig
        || state.catalog_root.as_deref() != Some(project.root.as_path())
    {
        state.invalidate_textures();
        state.last_asset_count = asset_sig;
        state.canvas_dirty = true;
    }

    let project_changed = state.last_project_revision != project.revision;
    let doc_changed = state.last_active_doc != state.active_doc
        || state.last_active_entry != state.active_entry
        || state.last_doc_source_hash != source_hash;
    let tab_changed = workspace_tab.is_changed();

    if project_changed || doc_changed || tab_changed {
        state.last_project_revision = project.revision;
        if project_changed {
            state.left_dirty = true;
        }
        if doc_changed || tab_changed {
            state.last_active_doc = state.active_doc.clone();
            state.last_active_entry = state.active_entry.clone();
            state.last_doc_source_hash = source_hash;

            if let Some(path) = state.active_doc.clone()
                && let Some(doc) = project.documents.get(&path)
            {
                state.model = parse_ui_document_entry(
                    &doc.source,
                    project.canvas_size,
                    state.active_entry.as_deref(),
                );
                state.active_entry = state.model.outline.active_entry_name.clone();
                state.last_active_entry = state.active_entry.clone();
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
    state.model = parse_ui_document_entry(
        &new_source,
        project.canvas_size,
        state.active_entry.as_deref(),
    );
    state.last_doc_source_hash = quick_hash(&new_source);
    project.update_raw_source(&path, new_source);
    state.left_dirty = true;
    state.canvas_dirty = true;
    state.inspector_dirty = true;
    state.diag_dirty = true;
    state.pending_field_seed = true;
}

// ---------------------------------------------------------------------------
// Button & Pointer Observers
// ---------------------------------------------------------------------------

fn on_select_preview_state_press(
    mut press: On<PointerPress>,
    q_chips: Query<&PreviewStateChip>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = q_chips.get(press.event_target()) {
        state.preview_state = chip.0;
        state.canvas_dirty = true;
        press.propagate(false);
    }
}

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
        state.active_entry = None;
        state.selected_widget = None;
        state.screen_status_msg = None;
        state.last_doc_source_hash = 0;
        state.left_dirty = true;
        state.canvas_dirty = true;
        state.inspector_dirty = true;
        state.pending_code_seed = true;
        state.pending_field_seed = true;
        press.propagate(false);
    }
}

fn on_select_ui_entry_press(
    mut press: On<PointerPress>,
    q_chips: Query<&SelectUiEntryChip>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = q_chips.get(press.event_target()) {
        state.active_entry = Some(chip.0.clone());
        state.selected_widget = None;
        state.left_dirty = true;
        state.canvas_dirty = true;
        state.inspector_dirty = true;
        state.pending_field_seed = true;
        press.propagate(false);
    }
}

fn on_create_custom_screen_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let base = normalize_custom_ui_path(&state.custom_screen_name);
    let mut path = base.clone();
    let mut idx = 2usize;
    while project.documents.contains_key(&path) {
        let stem = base.strip_suffix(".hks").unwrap_or("ui/custom_screen");
        path = format!("{stem}_{idx}.hks");
        idx += 1;
    }
    let title = title_from_ui_path(&path);
    let starter = custom_ui_screen_starter(
        if title.is_empty() { "Screen" } else { &title },
        project.canvas_size,
    );
    match project.create_script_named(&path, Some(starter)) {
        Ok(created) => {
            state.custom_screen_name.clear();
            state.screen_status_msg = Some(format!("Created {created}"));
            state.active_doc = Some(created);
            state.active_entry = None;
            state.selected_widget = None;
            state.last_doc_source_hash = 0;
            state.left_dirty = true;
            state.canvas_dirty = true;
            state.inspector_dirty = true;
            state.pending_code_seed = true;
            state.pending_field_seed = true;
        }
        Err(err) => {
            state.screen_status_msg = Some(err);
            state.left_dirty = true;
        }
    }
}

fn on_rename_ui_screen_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let Some(active) = state.active_doc.clone() else {
        return;
    };
    let raw = state.custom_screen_name.trim().to_string();
    if raw.is_empty() {
        let cur_stem = active
            .strip_prefix("ui/")
            .unwrap_or(&active)
            .strip_suffix(".hks")
            .unwrap_or(&active)
            .to_string();
        state.custom_screen_name = cur_stem;
        state.screen_status_msg = Some("Edit name above, then click Rename".to_string());
        state.left_dirty = true;
        state.pending_field_seed = true;
        return;
    }
    let target = if raw.contains('/') {
        normalize_custom_ui_path(&raw)
    } else {
        raw
    };
    match project.rename_script(&active, &target) {
        Ok(renamed) => {
            state.custom_screen_name.clear();
            state.screen_status_msg = Some(format!("Renamed -> {renamed}"));
            state.active_doc = Some(renamed);
            state.last_doc_source_hash = 0;
            state.left_dirty = true;
            state.canvas_dirty = true;
            state.inspector_dirty = true;
            state.pending_code_seed = true;
            state.pending_field_seed = true;
        }
        Err(err) => {
            state.screen_status_msg = Some(err);
            state.left_dirty = true;
        }
    }
}

fn on_duplicate_ui_screen_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let Some(active) = state.active_doc.clone() else {
        return;
    };
    let Some(source) = project.documents.get(&active).map(|d| d.source.clone()) else {
        return;
    };
    let stem = active.strip_suffix(".hks").unwrap_or("ui/screen");
    let mut path = format!("{stem}_copy.hks");
    let mut idx = 2usize;
    while project.documents.contains_key(&path) {
        path = format!("{stem}_copy_{idx}.hks");
        idx += 1;
    }
    match project.create_script_named(&path, Some(source)) {
        Ok(created) => {
            state.screen_status_msg = Some(format!("Duplicated -> {created}"));
            state.active_doc = Some(created);
            state.selected_widget = None;
            state.last_doc_source_hash = 0;
            state.left_dirty = true;
            state.canvas_dirty = true;
            state.inspector_dirty = true;
            state.pending_code_seed = true;
            state.pending_field_seed = true;
        }
        Err(err) => {
            state.screen_status_msg = Some(err);
            state.left_dirty = true;
        }
    }
}

fn on_delete_ui_screen_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let Some(active) = state.active_doc.clone() else {
        return;
    };
    if project.delete_script(&active) {
        state.screen_status_msg = Some(format!("Deleted {active}"));
        state.active_doc = None;
        state.active_entry = None;
        state.selected_widget = None;
        state.last_doc_source_hash = 0;
        state.left_dirty = true;
        state.canvas_dirty = true;
        state.inspector_dirty = true;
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
    if let Ok(created) = project.create_script_named(&path, Some(template_src)) {
        state.active_doc = Some(created);
        state.active_entry = None;
        state.selected_widget = None;
        state.screen_status_msg = None;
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
        && !node.kind.is_control_flow()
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
        && !node.kind.is_control_flow()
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
        let new_id = target_container_id
            .and_then(|cid| state.model.node(cid))
            .and_then(|c| c.children.last().copied())
            .or_else(|| (state.model.nodes.len() > old_node_count).then_some(old_node_count));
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

fn on_ui_draft_input_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q_inputs: Query<(&UiDraftInput, &EditableText)>,
    mut state: ResMut<UiEditorState>,
) {
    if focus.get() != Some(change.event_target()) {
        return;
    }
    let Ok((field, editable)) = q_inputs.get(change.event_target()) else {
        return;
    };
    let val = editable.value().to_string();
    match field.0 {
        UiDraftField::CustomScreenName => state.custom_screen_name = val,
        UiDraftField::TextureFilter => {
            if state.texture_filter != val {
                state.texture_filter = val;
                state.inspector_dirty = true;
            }
        }
        UiDraftField::ParamName => state.draft_param_name = val,
        UiDraftField::ParamType => state.draft_param_type = val,
        UiDraftField::ImportNames => state.draft_import_names = val,
        UiDraftField::ImportModule => state.draft_import_module = val,
        UiDraftField::VarName => state.draft_var_name = val,
        UiDraftField::VarType => state.draft_var_type = val,
        UiDraftField::VarInit => state.draft_var_init = val,
        UiDraftField::HelperName => state.draft_helper_name = val,
        UiDraftField::HelperParams => state.draft_helper_params = val,
        UiDraftField::HelperRet => state.draft_helper_ret = val,
        UiDraftField::HelperBody => state.draft_helper_body = val,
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
    let updated = match node.kind {
        UiWidgetKind::Button => {
            update_widget_button_image(&source, &node, &format!("\"{}\"", chip.0))
        }
        _ => update_widget_content(&source, &node, &format!("\"{}\"", chip.0)),
    };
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

fn on_quick_enabled_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&QuickEnabledExprChip>,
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
    let updated = update_widget_enabled(&source, &node, &chip.0);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

fn on_select_modifier_category_press(
    mut press: On<PointerPress>,
    q_btns: Query<&SelectModifierCategoryBtn>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q_btns.get(press.event_target()) {
        state.modifier_category = btn.0;
        state.inspector_dirty = true;
        press.propagate(false);
    }
}

fn on_add_modifier_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&AddUiModifierChip>,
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
    let default_val = ui_modifier_spec(&chip.0)
        .map(|s| s.default_syntax)
        .unwrap_or("()");
    let updated = upsert_widget_modifier(&source, &node, &chip.0, default_val);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

fn on_remove_modifier_press(
    mut press: On<PointerPress>,
    q_btns: Query<&RemoveUiModifierBtn>,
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
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(modifier) = state
        .model
        .node(sel_id)
        .and_then(|n| n.modifiers.get(btn.0))
        .cloned()
    else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = remove_widget_modifier_at(&source, &modifier);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

fn on_quick_modifier_preset_press(
    mut press: On<PointerPress>,
    q_chips: Query<&QuickModifierPresetChip>,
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
    let Some(modifier) = state
        .model
        .node(sel_id)
        .and_then(|n| n.modifiers.get(chip.modifier_index))
        .cloned()
    else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = upsert_widget_modifier_at(&source, &modifier, &chip.value);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

fn on_ui_modifier_value_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q_inputs: Query<(&UiModifierValueInput, &EditableText)>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if focus.get() != Some(change.event_target()) {
        return;
    }
    let Ok((input, editable)) = q_inputs.get(change.event_target()) else {
        return;
    };
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(modifier) = state
        .model
        .node(sel_id)
        .and_then(|n| n.modifiers.get(input.0))
        .cloned()
    else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let val = editable.value().to_string();
    let updated = upsert_widget_modifier_at(&source, &modifier, &val);
    if updated != source && hiraku_script::parse_program(&updated).is_ok() {
        state.model = parse_ui_document_entry(
            &updated,
            project.canvas_size,
            state.active_entry.as_deref(),
        );
        state.last_doc_source_hash = quick_hash(&updated);
        project.update_raw_source(&path, updated);
        state.canvas_dirty = true;
        state.diag_dirty = true;
    }
}

// ---------------------------------------------------------------------------
// Screen Header, State & Helpers Drawer Observers
// ---------------------------------------------------------------------------

fn on_toggle_screen_drawer_press(
    mut press: On<PointerPress>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.screen_drawer_open = !state.screen_drawer_open;
    state.inspector_dirty = true;
    state.pending_field_seed = true;
    press.propagate(false);
}

fn on_set_close_callback_press(
    mut press: On<PointerPress>,
    q_btns: Query<&SetCloseCallbackBtn>,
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
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(entry) = state.model.outline.active_entry().cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = set_entry_close_callback(&source, &entry, btn.0.as_deref());
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

fn on_remove_entry_param_press(
    mut press: On<PointerPress>,
    q_btns: Query<&RemoveEntryParamBtn>,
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
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(entry) = state.model.outline.active_entry().cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = remove_entry_param(&source, &entry, &btn.0);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

fn on_add_entry_param_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(entry) = state.model.outline.active_entry().cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let name = state.draft_param_name.trim().to_string();
    let ty = state.draft_param_type.trim().to_string();
    if name.is_empty() {
        return;
    }
    let updated = upsert_entry_param(&source, &entry, &name, &ty);
    if updated != source {
        state.draft_param_name.clear();
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

fn on_remove_outline_span_press(
    mut press: On<PointerPress>,
    q_btns: Query<&RemoveOutlineSpanBtn>,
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
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = remove_outline_span(&source, btn.0.clone());
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

fn on_add_module_import_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let names = state.draft_import_names.trim().to_string();
    let module_ref = state.draft_import_module.trim().to_string();
    if module_ref.is_empty() {
        return;
    }
    let updated = add_module_import(&source, &state.model.outline, &names, &module_ref);
    if updated != source {
        state.draft_import_names.clear();
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

fn on_add_state_var_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let name = state.draft_var_name.trim().to_string();
    let ty = state.draft_var_type.trim().to_string();
    let init = state.draft_var_init.trim().to_string();
    if name.is_empty() {
        return;
    }
    let updated = add_module_state_var(
        &source,
        &state.model.outline,
        true,
        true,
        &name,
        (!ty.is_empty()).then_some(ty.as_str()),
        if init.is_empty() { "0" } else { &init },
    );
    if updated != source {
        state.draft_var_name.clear();
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

fn on_add_helper_fn_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let name = state.draft_helper_name.trim().to_string();
    let params = state.draft_helper_params.trim().to_string();
    let ret = state.draft_helper_ret.trim().to_string();
    let body = state.draft_helper_body.trim().to_string();
    if name.is_empty() {
        return;
    }
    let updated = add_helper_function(
        &source,
        &state.model.outline,
        false,
        &name,
        &params,
        &ret,
        &body,
    );
    if updated != source {
        state.draft_helper_name.clear();
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ParsedUiClickAction {
    None,
    Goto(String),
    OpenUi(String),
    Close(String),
    PlayBgm(String),
    StopBgm,
    SetState { var: String, value: String },
    Save(String),
    Load(String),
    Custom(String),
}

fn strip_unit_tail(raw: &str) -> &str {
    let t = raw.trim();
    t.strip_suffix("; ()")
        .or_else(|| t.strip_suffix(";()"))
        .map(str::trim)
        .unwrap_or(t)
}

fn unquote_hks_literal(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

fn parse_ui_click_action(raw: &str) -> ParsedUiClickAction {
    let t = strip_unit_tail(raw);
    if t.is_empty() {
        return ParsedUiClickAction::None;
    }
    if let Some(inner) = t.strip_prefix("story.goto(").and_then(|s| s.strip_suffix(')')) {
        return ParsedUiClickAction::Goto(inner.trim().to_string());
    }
    if let Some(inner) = t.strip_prefix("ui.open(").and_then(|s| s.strip_suffix(')')) {
        return ParsedUiClickAction::OpenUi(inner.trim().to_string());
    }
    if t == "close()" || t == "ui.close()" {
        return ParsedUiClickAction::Close(String::new());
    }
    if let Some(inner) = t.strip_prefix("close(").and_then(|s| s.strip_suffix(')')) {
        return ParsedUiClickAction::Close(inner.trim().to_string());
    }
    if let Some(inner) = t
        .strip_prefix("audio.playBgm(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let first_arg = inner.split(',').next().unwrap_or("").trim();
        return ParsedUiClickAction::PlayBgm(unquote_hks_literal(first_arg));
    }
    if t == "audio.stopBgm()" {
        return ParsedUiClickAction::StopBgm;
    }
    if let Some(inner) = t.strip_prefix("storage.save(").and_then(|s| s.strip_suffix(')')) {
        return ParsedUiClickAction::Save(inner.trim().to_string());
    }
    if let Some(inner) = t.strip_prefix("storage.load(").and_then(|s| s.strip_suffix(')')) {
        return ParsedUiClickAction::Load(inner.trim().to_string());
    }
    // Simple state assignment: `var_name = expr` (no `;`, no `==`, `!=`, `<=`, `>=`)
    if !t.contains(';')
        && let Some(eq_pos) = t.find('=')
        && t.as_bytes().get(eq_pos + 1) != Some(&b'=')
        && eq_pos > 0
        && !matches!(t.as_bytes().get(eq_pos - 1), Some(b'!' | b'<' | b'>' | b'='))
    {
        let lhs = t[..eq_pos].trim();
        let rhs = t[eq_pos + 1..].trim();
        if !lhs.is_empty()
            && lhs
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
            && !rhs.is_empty()
        {
            return ParsedUiClickAction::SetState {
                var: lhs.to_string(),
                value: rhs.to_string(),
            };
        }
    }
    ParsedUiClickAction::Custom(t.to_string())
}

fn format_close_action(arg: &str) -> String {
    let t = arg.trim();
    if t.is_empty() {
        "close()".to_string()
    } else if (t.starts_with('"') && t.ends_with('"'))
        || t.starts_with('.')
        || t == "true"
        || t == "false"
        || t.parse::<i64>().is_ok()
    {
        format!("close({t})")
    } else {
        let esc = t.replace('\\', "\\\\").replace('"', "\\\"");
        format!("close(\"{esc}\")")
    }
}

fn format_play_bgm_action(track: &str) -> String {
    let clean = unquote_hks_literal(track);
    let esc = clean.replace('\\', "\\\\").replace('"', "\\\"");
    format!("audio.playBgm(\"{esc}\"); ()")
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
        UiFieldKind::Enabled => update_widget_enabled(&source, &node, val),
        UiFieldKind::ButtonImage => update_widget_button_image(&source, &node, val),
        UiFieldKind::HoveredButtonImage => update_widget_hovered_button_image(&source, &node, val),
        UiFieldKind::OnClick => update_widget_on_click(&source, &node, val),
        UiFieldKind::OnClickCloseVal => {
            update_widget_on_click(&source, &node, &format_close_action(val))
        }
        UiFieldKind::OnClickBgmTrack => {
            update_widget_on_click(&source, &node, &format_play_bgm_action(val))
        }
        UiFieldKind::OnClickStateVar => {
            let cur_val = match parse_ui_click_action(node.on_click_raw.as_deref().unwrap_or("")) {
                ParsedUiClickAction::SetState { value, .. } => value,
                _ => "\"\"".to_string(),
            };
            if val.is_empty() {
                return;
            }
            update_widget_on_click(&source, &node, &format!("{val} = {cur_val}"))
        }
        UiFieldKind::OnClickStateVal => {
            let cur_var = match parse_ui_click_action(node.on_click_raw.as_deref().unwrap_or("")) {
                ParsedUiClickAction::SetState { var, .. } => var,
                _ => state
                    .model
                    .outline
                    .state_vars
                    .first()
                    .map(|sv| sv.name.clone())
                    .unwrap_or_else(|| "selected".to_string()),
            };
            let rhs = if val.is_empty() { "\"\"" } else { val };
            update_widget_on_click(&source, &node, &format!("{cur_var} = {rhs}"))
        }
    };

    if updated != source && hiraku_script::parse_program(&updated).is_ok() {
        state.model = parse_ui_document_entry(
            &updated,
            project.canvas_size,
            state.active_entry.as_deref(),
        );
        state.last_doc_source_hash = quick_hash(&updated);
        project.update_raw_source(&path, updated);
        state.canvas_dirty = true;
        state.diag_dirty = true;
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
        (
            With<UiLeftBody>,
            Without<UiLeftScrollArea>,
            Without<UiInspectorScrollArea>,
        ),
    >,
    mut q_insp: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        (With<UiInspectorScrollArea>, Without<UiLeftScrollArea>),
    >,
    q_insp_body: Query<
        &ComputedNode,
        (
            With<UiInspectorBody>,
            Without<UiInspectorScrollArea>,
            Without<UiLeftScrollArea>,
        ),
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
        (&'static mut Node, &'static mut Text, &'static mut TextColor),
        (
            With<UiDiagBadgeLabel>,
            Without<UiCenterHeaderLabel>,
            Without<UiZoomLabel>,
            Without<UiModeToggleLabel>,
            Without<UiCanvasStageRoot>,
            Without<UiVisualViewport>,
            Without<UiCodePane>,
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
    preview_pills: Query<
        'w,
        's,
        (
            &'static PreviewStateChip,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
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
    q_stage: Query<
        (Entity, &mut Node),
        (
            With<UiCanvasStageRoot>,
            Without<UiVisualViewport>,
            Without<UiCodePane>,
            Without<UiDiagBadgeLabel>,
        ),
    >,
    q_visual_vp: Query<
        (&ComputedNode, &mut Node),
        (
            With<UiVisualViewport>,
            Without<UiCanvasStageRoot>,
            Without<UiCodePane>,
            Without<UiDiagBadgeLabel>,
        ),
    >,
    mut q_code_pane: Query<
        &mut Node,
        (
            With<UiCodePane>,
            Without<UiVisualViewport>,
            Without<UiCanvasStageRoot>,
            Without<UiDiagBadgeLabel>,
        ),
    >,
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
        let doc_label = state.active_doc.as_deref().unwrap_or("No UI screen");
        let entry_suffix = state
            .active_entry
            .as_deref()
            .filter(|_| state.model.outline.entries.len() > 1)
            .map(|e| format!(" :: {e}()"))
            .unwrap_or_default();
        hdr.0 = format!(
            "{doc_label}{entry_suffix}  ·  {}×{}",
            project.canvas_size.0, project.canvas_size.1
        );
    }
    if let Ok((mut diag_node, mut diag_txt, mut diag_col)) = labels.diag.single_mut() {
        let n = state.diagnostics.len();
        if n == 0 {
            diag_node.display = Display::None;
            if !diag_txt.0.is_empty() {
                diag_txt.0.clear();
            }
        } else {
            diag_node.display = Display::Flex;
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
    for (chip, mut bg, mut border) in &mut labels.preview_pills {
        let active = chip.0 == state.preview_state;
        bg.0 = if active {
            colors::TAB_ACTIVE_BG
        } else {
            colors::GRAPH_PORT_BG
        };
        *border = BorderColor::all(if active {
            colors::TAB_ACTIVE_BORDER
        } else {
            colors::PANEL_BORDER
        });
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
        rebuild_left_pane(&mut commands, &project, &state, &q_left_body);
    }

    if rebuild_canvas {
        rebuild_center_canvas(
            &mut commands,
            &project,
            &mut state,
            &mut images,
            q_stage,
            cw,
            ch,
            scale,
        );
    }

    if rebuild_insp {
        rebuild_right_inspector(&mut commands, &project, &state, &q_insp_body);
    }
}

fn rebuild_left_pane(
    commands: &mut Commands,
    project: &EditorProject,
    state: &UiEditorState,
    q_left_body: &Query<Entity, With<UiLeftBody>>,
) {
    let Ok(left_ent) = q_left_body.single() else {
        return;
    };
    commands.entity(left_ent).despawn_children();
    let ui_docs = collect_ui_doc_paths(project);

    // Section: CUSTOM UI SCREEN BAR
    let custom_hdr = spawn_section_title(commands, "CUSTOM UI SCREEN");
    commands.entity(left_ent).add_child(custom_hdr);

    let custom_name_seed = state.custom_screen_name.clone();
    let custom_bar = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4),
            }
            Children [
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: px(24),
                    align_items: AlignItems::Center,
                }
                Children [
                    @FeathersTextInput
                    UiDraftInput(UiDraftField::CustomScreenName)
                    UiFieldSeed({custom_name_seed})
                    on(on_ui_draft_input_changed)
                ]
                --
                Node {
                    padding: UiRect::axes(px(7), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::TAB_ACTIVE_BG})
                BorderColor::all(colors::TAB_ACTIVE_BORDER)
                CreateCustomUiScreenBtn
                Tooltip("Create Custom UI Screen under ui/<name>.hks")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_create_custom_screen_press)
                Children [
                    Text("+ Screen")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            ]
        })
        .id();
    commands.entity(left_ent).add_child(custom_bar);

    // Rename / Duplicate / Delete active screen controls
    if state.active_doc.is_some() {
        let actions_row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    RenameUiScreenBtn
                    Tooltip("Rename Active UI Screen using input above")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_rename_ui_screen_press)
                    Children [
                        Text("Rename")
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    DuplicateUiScreenBtn
                    Tooltip("Duplicate Active UI Screen")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_duplicate_ui_screen_press)
                    Children [
                        Text("Duplicate")
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({Color::srgba(0.35, 0.12, 0.14, 0.55)})
                    BorderColor::all(colors::ERROR_RED.with_alpha(0.45))
                    DeleteUiScreenBtn
                    Tooltip("Delete Active UI Screen")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_delete_ui_screen_press)
                    Children [
                        Text("Delete")
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                        TextColor({colors::ERROR_RED})
                        Pickable::IGNORE
                    ]
                ]
            })
            .id();
        commands.entity(left_ent).add_child(actions_row);
    }

    if let Some(msg) = &state.screen_status_msg {
        let msg_text = msg.clone();
        let status_ent = commands
            .spawn_scene(bsn! {
                Text({msg_text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(9.5),
                }
                TextColor({colors::CALL_CYAN})
            })
            .id();
        commands.entity(left_ent).add_child(status_ent);
    }

    // Section: UI SCREENS
    let header_screens = spawn_section_title(commands, &format!("UI SCREENS ({})", ui_docs.len()));
    commands.entity(left_ent).add_child(header_screens);

    let screens_wrap = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                max_height: px(136),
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

    // Multi-export active `global fn` entry selector
    if state.model.outline.entries.len() > 1 {
        let entry_hdr = spawn_section_title(
            commands,
            &format!("EXPORTED ENTRIES ({})", state.model.outline.entries.len()),
        );
        commands.entity(left_ent).add_child(entry_hdr);

        let entry_wrap = commands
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
        for entry in &state.model.outline.entries {
            let active = state.active_entry.as_deref() == Some(entry.name.as_str());
            let lbl = format!("fn {}", entry.name);
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    SelectUiEntryChip({entry.name.clone()})
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_select_ui_entry_press)
                    Children [
                        Text({lbl})
                        TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.0) }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(entry_wrap).add_child(chip);
        }
        commands.entity(left_ent).add_child(entry_wrap);
    }

    // Quick "+ New Template" chips
    let tmpl_title = spawn_section_title(commands, "NEW UI TEMPLATE");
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
        commands,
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

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn rebuild_center_canvas(
    commands: &mut Commands,
    project: &EditorProject,
    state: &mut UiEditorState,
    images: &mut Assets<BevyImage>,
    mut q_stage: Query<
        (Entity, &mut Node),
        (
            With<UiCanvasStageRoot>,
            Without<UiVisualViewport>,
            Without<UiCodePane>,
            Without<UiDiagBadgeLabel>,
        ),
    >,
    cw: f32,
    ch: f32,
    scale: f32,
) {
    let Ok((stage_ent, mut stage_node)) = q_stage.single_mut() else {
        return;
    };
    stage_node.width = px((cw * scale).round());
    stage_node.height = px((ch * scale).round());
    commands.entity(stage_ent).despawn_children();

    if state.code_mode {
        return;
    }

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

    let nodes_snapshot = state.model.nodes.clone();
    let selected_id = state.selected_widget;
    let preview_state = state.preview_state;

    for w in &nodes_snapshot {
        let [x, y, rw, rh] = w.resolved_rect;
        let sx = (x * scale).round();
        let sy = (y * scale).round();
        let sw = (rw * scale).round().max(12.0);
        let sh = (rh * scale).round().max(12.0);
        let is_sel = selected_id == Some(w.id);

        let is_interactive = matches!(
            w.kind,
            UiWidgetKind::Button
                | UiWidgetKind::Slider
                | UiWidgetKind::Toggle
                | UiWidgetKind::Checkbox
                | UiWidgetKind::TextInput
        );
        let disabled_dim = preview_state == UiPreviewState::Disabled && is_interactive;
        let alpha_mult = if disabled_dim { 0.42 } else { 1.0 };

        let tex_id = match w.kind {
            UiWidgetKind::Image => w.content_literal.as_deref(),
            UiWidgetKind::Button => match preview_state {
                UiPreviewState::Hovered => w
                    .hovered_image_literal
                    .as_deref()
                    .or_else(|| {
                        w.hovered_button_image
                            .as_ref()
                            .and_then(|b| b.literal.as_deref())
                    })
                    .or_else(|| {
                        w.button_image
                            .as_ref()
                            .and_then(|b| b.literal.as_deref())
                    }),
                UiPreviewState::Pressed => w
                    .pressed_image_literal
                    .as_deref()
                    .or_else(|| {
                        w.button_image
                            .as_ref()
                            .and_then(|b| b.literal.as_deref())
                    }),
                UiPreviewState::Normal | UiPreviewState::Disabled => w
                    .button_image
                    .as_ref()
                    .and_then(|b| b.literal.as_deref()),
            },
            UiWidgetKind::Canvas => w
                .background_image
                .as_ref()
                .and_then(|b| b.literal.as_deref()),
            _ => None,
        };
        let tex_handle =
            tex_id.and_then(|id| state.resolve_texture_handle(id, project, images));

        let bg_color = if w.kind == UiWidgetKind::Button
            && preview_state == UiPreviewState::Hovered
            && let Some(hs) = &w.hovered_surface_color
        {
            Color::srgba(hs.r, hs.g, hs.b, hs.a * alpha_mult)
        } else if let Some(sf) = &w.surface_color {
            Color::srgba(sf.r, sf.g, sf.b, sf.a * alpha_mult)
        } else if let Some(ov) = &w.overlay_color {
            Color::srgba(ov.r, ov.g, ov.b, ov.a * alpha_mult)
        } else if tex_handle.is_some() {
            Color::NONE
        } else {
            match w.kind {
                UiWidgetKind::Canvas => Color::NONE,
                UiWidgetKind::Button => match preview_state {
                    UiPreviewState::Hovered => Color::srgba(0.24, 0.34, 0.48, 0.85),
                    UiPreviewState::Pressed => Color::srgba(0.12, 0.17, 0.26, 0.90),
                    UiPreviewState::Disabled => Color::srgba(0.16, 0.18, 0.22, 0.36),
                    UiPreviewState::Normal => Color::srgba(0.18, 0.24, 0.34, 0.72),
                },
                UiWidgetKind::Image => Color::srgba(0.24, 0.19, 0.30, 0.38),
                UiWidgetKind::Column
                | UiWidgetKind::Row
                | UiWidgetKind::ChoiceOptions
                | UiWidgetKind::Scroll => Color::srgba(0.14, 0.17, 0.22, 0.22),
                UiWidgetKind::TextInput => Color::srgba(0.09, 0.11, 0.15, 0.88 * alpha_mult),
                UiWidgetKind::Slider | UiWidgetKind::Progress => {
                    Color::srgba(0.12, 0.15, 0.22, 0.65 * alpha_mult)
                }
                UiWidgetKind::Toggle | UiWidgetKind::Checkbox => {
                    Color::srgba(0.16, 0.22, 0.30, 0.75 * alpha_mult)
                }
                UiWidgetKind::Spacer => Color::srgba(0.45, 0.55, 0.65, 0.08),
                UiWidgetKind::IfBranch | UiWidgetKind::ElseBranch => {
                    Color::srgba(0.60, 0.38, 0.88, 0.08)
                }
                UiWidgetKind::LoopBlock => Color::srgba(0.22, 0.72, 0.72, 0.08),
                UiWidgetKind::Text => Color::NONE,
                _ => Color::srgba(0.18, 0.20, 0.24, 0.45),
            }
        };

        let border_col = if is_sel {
            colors::GRAPH_NODE_SELECTED_BORDER
        } else if w.kind == UiWidgetKind::Canvas {
            Color::NONE
        } else if w.kind == UiWidgetKind::Button && preview_state == UiPreviewState::Hovered {
            colors::CALL_CYAN.with_alpha(0.75)
        } else if w.kind == UiWidgetKind::Button && preview_state == UiPreviewState::Pressed {
            colors::PLAY_GREEN.with_alpha(0.75)
        } else if matches!(w.kind, UiWidgetKind::IfBranch | UiWidgetKind::ElseBranch) {
            Color::srgba(0.75, 0.50, 0.96, 0.42)
        } else if w.kind == UiWidgetKind::LoopBlock {
            Color::srgba(0.32, 0.84, 0.84, 0.42)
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
                align_items: if matches!(
                    w.kind,
                    UiWidgetKind::Button | UiWidgetKind::TextInput | UiWidgetKind::Checkbox
                ) {
                    AlignItems::Center
                } else {
                    AlignItems::FlexStart
                },
                justify_content: if matches!(w.kind, UiWidgetKind::Button | UiWidgetKind::Checkbox) {
                    JustifyContent::Center
                } else {
                    JustifyContent::FlexStart
                },
                ..default()
            },
            BackgroundColor(bg_color),
            BorderColor::all(border_col),
            UiCanvasWidgetBox(w.id),
            EntityCursor::System(
                if w.kind == UiWidgetKind::Canvas || w.kind.is_control_flow() {
                    SystemCursorIcon::Default
                } else {
                    SystemCursorIcon::Grab
                },
            ),
        ));
        ent_cmd.observe(on_canvas_widget_press);
        let w_ent = ent_cmd.id();

        if let Some(handle) = tex_handle {
            let tint = w
                .tint_color
                .as_ref()
                .map(|c| Color::srgba(c.r, c.g, c.b, c.a * alpha_mult))
                .unwrap_or_else(|| Color::srgba(1.0, 1.0, 1.0, alpha_mult));
            let img_ent = commands
                .spawn((
                    Node {
                        width: percent(100),
                        height: percent(100),
                        ..default()
                    },
                    ImageNode {
                        image: handle,
                        color: tint,
                        ..default()
                    },
                    Pickable::IGNORE,
                ))
                .id();
            commands.entity(w_ent).add_child(img_ent);
        } else if w.kind == UiWidgetKind::Text {
            let preview_txt =
                mock_preview_text(w.content_literal.as_deref(), w.content_raw.as_deref());
            let fs = (w.font_size.as_ref().map_or(36.0, |f| f.value) * scale).clamp(8.0, 72.0);
            let col = w
                .color
                .as_ref()
                .map_or(Color::WHITE, |c| Color::srgba(c.r, c.g, c.b, c.a));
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
            let ph = w
                .content_literal
                .clone()
                .or_else(|| w.content_raw.clone())
                .unwrap_or_else(|| "Image".into());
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
        } else if matches!(w.kind, UiWidgetKind::Slider | UiWidgetKind::Progress) {
            let is_vertical = w.modifiers.iter().any(|m| m.method == "vertical");
            let fill_ent = commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0),
                        bottom: px(0),
                        width: if is_vertical { percent(100) } else { percent(55) },
                        height: if is_vertical { percent(55) } else { percent(100) },
                        ..default()
                    },
                    BackgroundColor(colors::CALL_CYAN.with_alpha(0.55 * alpha_mult)),
                    Pickable::IGNORE,
                ))
                .id();
            commands.entity(w_ent).add_child(fill_ent);
            if w.kind == UiWidgetKind::Slider {
                let thumb = commands
                    .spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: if is_vertical { percent(25) } else { percent(52) },
                            top: if is_vertical { percent(42) } else { px(1) },
                            width: px(10),
                            height: px(10),
                            border_radius: BorderRadius::all(px(5)),
                            ..default()
                        },
                        BackgroundColor(Color::srgba(0.95, 0.98, 1.0, alpha_mult)),
                        Pickable::IGNORE,
                    ))
                    .id();
                commands.entity(w_ent).add_child(thumb);
            }
        } else if w.kind == UiWidgetKind::TextInput {
            let placeholder = w
                .modifiers
                .iter()
                .find(|m| m.method == "placeholder")
                .map(|m| m.args_raw.trim_matches('"').to_string())
                .or_else(|| w.content_literal.clone())
                .unwrap_or_else(|| "TextInput...".to_string());
            let ph_ent = commands
                .spawn_scene(bsn! {
                    Text({placeholder})
                    TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(10.5) }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                })
                .id();
            commands.entity(w_ent).add_child(ph_ent);
        } else if matches!(w.kind, UiWidgetKind::Toggle | UiWidgetKind::Checkbox) {
            let mark = if w.kind == UiWidgetKind::Checkbox {
                "✓"
            } else {
                "ON"
            };
            let lbl_ent = commands
                .spawn_scene(bsn! {
                    Text(mark)
                    TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.0) }
                    TextColor({colors::CALL_CYAN.with_alpha(alpha_mult)})
                    Pickable::IGNORE
                })
                .id();
            commands.entity(w_ent).add_child(lbl_ent);
        } else if w.kind.is_control_flow() {
            let tag_text = match w.kind {
                UiWidgetKind::LoopBlock => format!("{} (1×)", w.label),
                _ => w.label.clone(),
            };
            let tag_bg = if w.kind == UiWidgetKind::LoopBlock {
                Color::srgba(0.14, 0.44, 0.46, 0.85)
            } else {
                Color::srgba(0.36, 0.22, 0.55, 0.85)
            };
            let tag = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(4), px(1)),
                        border_radius: BorderRadius::all(px(2)),
                    }
                    BackgroundColor({tag_bg})
                    Pickable::IGNORE
                    Children [
                        Text({tag_text})
                        TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(8.5) }
                        TextColor({Color::WHITE})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(w_ent).add_child(tag);
        }

        // Bottom-right corner resize handle on the currently selected non-canvas, non-control-flow widget
        if is_sel && w.kind != UiWidgetKind::Canvas && !w.kind.is_control_flow() {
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

fn rebuild_right_inspector(
    commands: &mut Commands,
    project: &EditorProject,
    state: &UiEditorState,
    q_insp_body: &Query<Entity, With<UiInspectorBody>>,
) {
    let Ok(insp_ent) = q_insp_body.single() else {
        return;
    };
    commands.entity(insp_ent).despawn_children();

    // Collapsible Screen Header, State & Helpers Drawer (always accessible when a UI doc is open)
    if state.active_doc.is_some() {
        spawn_screen_outline_drawer(commands, insp_ent, state);
    }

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

        if !node.kind.is_control_flow() {
            // Geometry fields (X, Y, W, H)
            let geom_title = spawn_section_title(commands, "TRANSFORM");
            commands.entity(insp_ent).add_child(geom_title);

            let row_xy = spawn_two_field_row(
                commands,
                "X",
                UiFieldKind::PosX,
                format!("{}", node.resolved_rect[0].round() as i32),
                "Y",
                UiFieldKind::PosY,
                format!("{}", node.resolved_rect[1].round() as i32),
            );
            let row_wh = spawn_two_field_row(
                commands,
                "W",
                UiFieldKind::Width,
                format!("{}", node.resolved_rect[2].round() as i32),
                "H",
                UiFieldKind::Height,
                format!("{}", node.resolved_rect[3].round() as i32),
            );
            commands.entity(insp_ent).add_children(&[row_xy, row_wh]);
        }

        // Content / Asset / Condition field
        if let Some(content) = &node.content_raw {
            let lbl = match node.kind {
                UiWidgetKind::Image => "Asset Texture",
                UiWidgetKind::Text => "Text Expression",
                UiWidgetKind::IfBranch => "If Condition",
                UiWidgetKind::LoopBlock => "While Condition",
                UiWidgetKind::Slider
                | UiWidgetKind::Toggle
                | UiWidgetKind::Checkbox
                | UiWidgetKind::Progress
                | UiWidgetKind::TextInput => "Bound Value",
                _ => "Argument",
            };
            let f = spawn_single_field_row(commands, lbl, UiFieldKind::Content, content.clone());
            commands.entity(insp_ent).add_child(f);
        }

        if !node.kind.is_control_flow() {
            // Style fields
            if matches!(node.kind, UiWidgetKind::Text | UiWidgetKind::Button)
                || node.font_size.is_some()
            {
                let fs_val = node
                    .font_size
                    .as_ref()
                    .map_or("36".to_string(), |f| format!("{}", f.value));
                let fs_row =
                    spawn_single_field_row(commands, "Font Size", UiFieldKind::FontSize, fs_val);
                commands.entity(insp_ent).add_child(fs_row);
            }

            if matches!(node.kind, UiWidgetKind::Text) || node.color.is_some() {
                let col_val = node.color.as_ref().map_or(
                    "1.0, 1.0, 1.0, 1.0".to_string(),
                    |c| format!("{:.2}, {:.2}, {:.2}, {:.2}", c.r, c.g, c.b, c.a),
                );
                let col_row = spawn_single_field_row(
                    commands,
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
                commands,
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
                        flex_wrap: FlexWrap::Wrap,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        row_gap: px(3),
                    }
                })
                .id();
            let state_vis_expr = state
                .model
                .outline
                .state_vars
                .first()
                .map(|sv| format!("{} != \"\"", sv.name))
                .unwrap_or_else(|| "ui.state(\"preview\", \"\") != \"\"".to_string());
            let vis_presets: [(&str, &str); 5] = [
                ("", "Always"),
                ("true", "True"),
                ("false", "Hidden"),
                ("profile.read<Bool>(\"cleared\") ?: false", "Profile Flag"),
                (state_vis_expr.as_str(), "When State Set"),
            ];
            for (expr, lbl) in vis_presets {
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

            let en_val = node
                .enabled
                .as_ref()
                .map(|v| v.raw.clone())
                .unwrap_or_default();
            let en_row = spawn_single_field_row(
                commands,
                "Enabled",
                UiFieldKind::Enabled,
                en_val.clone(),
            );
            commands.entity(insp_ent).add_child(en_row);
            let en_chips = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        row_gap: px(3),
                    }
                })
                .id();
            for (expr, lbl) in [
                ("", "Always"),
                ("true", "True"),
                ("false", "Disabled"),
                ("profile.read<Bool>(\"cleared\") ?: false", "Profile Flag"),
            ] {
                let active = en_val.trim() == expr;
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(6), px(2)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                        BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                        QuickEnabledExprChip({expr.to_string()})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_quick_enabled_chip_press)
                        Children [
                            Text({lbl})
                            TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(10.0) }
                            TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(en_chips).add_child(chip);
            }
            commands.entity(insp_ent).add_child(en_chips);

            if node.kind == UiWidgetKind::Button
                || node.button_image.is_some()
                || node.hovered_button_image.is_some()
                || node.on_click_raw.is_some()
            {
                spawn_button_action_section(commands, insp_ent, project, state, &node);
            }

            // Applied Modifiers list & Categorized `+ Add Modifier` section
            spawn_modifiers_section(commands, insp_ent, state, &node);

            // Fast O(K) Quick Texture Picker chips via `project.assets.matching_texture_ids`
            if matches!(node.kind, UiWidgetKind::Image | UiWidgetKind::Button) {
                spawn_quick_texture_picker(commands, insp_ent, project, state, &node);
            }
        }

        // Diagnostics box if any
        if !state.diagnostics.is_empty() {
            let d_hdr = spawn_section_title(commands, "UI DIAGNOSTICS");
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

fn spawn_screen_outline_drawer(
    commands: &mut Commands,
    insp_ent: Entity,
    state: &UiEditorState,
) {
    let outline = &state.model.outline;
    let is_open = state.screen_drawer_open;
    let chevron = if is_open {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    let summary = format!(
        "SCREEN HEADER & STATE ({}v · {}fn)",
        outline.state_vars.len(),
        outline.helpers.len()
    );
    let header_btn = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(5),
                padding: UiRect::axes(px(7), px(5)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(if is_open { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
            ToggleScreenDrawerBtn
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_toggle_screen_drawer_press)
            Children [
                @{icons::icon(chevron, 11.5, colors::CALL_CYAN)}
                --
                Text({summary})
                TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.0) }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(insp_ent).add_child(header_btn);

    if !state.screen_drawer_open {
        return;
    }

    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(6),
                padding: UiRect::all(px(7)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_BG})
            BorderColor::all(colors::PANEL_BORDER)
        })
        .id();

    // 1. Entry Point Signature & Close Callback
    if let Some(entry) = outline.active_entry() {
        let sig_title = spawn_section_title(commands, &format!("ENTRY: global fn {}(...)", entry.name));
        commands.entity(card).add_child(sig_title);

        let close_row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                    row_gap: px(4),
                }
            })
            .id();
        let close_modes: [(&str, Option<&str>); 4] = [
            ("Non-Modal", None),
            ("Close: Unit", Some("Unit")),
            ("Close: String", Some("String")),
            ("Close: Bool", Some("Bool")),
        ];
        for (lbl, target) in close_modes {
            let active = entry.close_return_type.as_deref() == target;
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    SetCloseCallbackBtn({target.map(str::to_string)})
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_set_close_callback_press)
                    Children [
                        Text({lbl})
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(close_row).add_child(chip);
        }
        commands.entity(card).add_child(close_row);

        // Existing params (excluding `close`, which has its own picker above)
        for p in entry.params.iter().filter(|p| p.name != "close") {
            let txt = match &p.ty_raw {
                Some(t) => format!("{}: {t}", p.name),
                None => p.name.clone(),
            };
            let row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::axes(px(5), px(2)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    Children [
                        Text({txt})
                        TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.0) }
                        TextColor({colors::TEXT_PRIMARY})
                        --
                        Node {
                            padding: UiRect::axes(px(4), px(1)),
                            border_radius: BorderRadius::all(px(2)),
                        }
                        RemoveEntryParamBtn({p.name.clone()})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_remove_entry_param_press)
                        Children [
                            Text("×")
                            TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.5) }
                            TextColor({colors::ERROR_RED})
                            Pickable::IGNORE
                        ]
                    ]
                })
                .id();
            commands.entity(card).add_child(row);
        }

        // Add param row
        let add_param_row = spawn_compact_two_draft_add_row(
            commands,
            UiDraftField::ParamName,
            state.draft_param_name.clone(),
            UiDraftField::ParamType,
            state.draft_param_type.clone(),
            "+ Param",
        );
        commands
            .entity(add_param_row.1)
            .insert(AddEntryParamBtn)
            .observe(on_add_entry_param_press);
        commands.entity(card).add_child(add_param_row.0);
    }

    // 2. Module Imports (`@module`)
    let imp_hdr = spawn_section_title(commands, &format!("IMPORTS ({})", outline.imports.len()));
    commands.entity(card).add_child(imp_hdr);
    for imp in &outline.imports {
        let lbl = format!("let .{{ {} }} = {}", imp.names.join(", "), imp.module_raw);
        let row = spawn_removable_outline_row(commands, lbl, imp.span.clone());
        commands.entity(card).add_child(row);
    }
    let add_imp_row = spawn_compact_two_draft_add_row(
        commands,
        UiDraftField::ImportNames,
        state.draft_import_names.clone(),
        UiDraftField::ImportModule,
        state.draft_import_module.clone(),
        "+ Import",
    );
    commands
        .entity(add_imp_row.1)
        .insert(AddModuleImportBtn)
        .observe(on_add_module_import_press);
    commands.entity(card).add_child(add_imp_row.0);

    // 3. Module State (`global var`)
    let var_hdr = spawn_section_title(
        commands,
        &format!("STATE VARS ({})", outline.state_vars.len()),
    );
    commands.entity(card).add_child(var_hdr);
    for sv in &outline.state_vars {
        let kw = match (sv.is_global, sv.mutable) {
            (true, true) => "global var",
            (true, false) => "global let",
            (false, true) => "var",
            (false, false) => "let",
        };
        let ty = sv
            .ty_raw
            .as_deref()
            .map(|t| format!(": {t}"))
            .unwrap_or_default();
        let val = sv
            .value_raw
            .as_deref()
            .map(|v| format!(" = {v}"))
            .unwrap_or_default();
        let row =
            spawn_removable_outline_row(commands, format!("{kw} {}{ty}{val}", sv.name), sv.span.clone());
        commands.entity(card).add_child(row);
    }
    let var_name_type = spawn_compact_two_draft_row(
        commands,
        UiDraftField::VarName,
        state.draft_var_name.clone(),
        UiDraftField::VarType,
        state.draft_var_type.clone(),
    );
    let var_init_add = spawn_compact_one_draft_add_row(
        commands,
        UiDraftField::VarInit,
        state.draft_var_init.clone(),
        "+ Global Var",
    );
    commands
        .entity(var_init_add.1)
        .insert(AddStateVarBtn)
        .observe(on_add_state_var_press);
    commands
        .entity(card)
        .add_children(&[var_name_type, var_init_add.0]);

    // 4. Helper Functions (`fn`)
    let fn_hdr = spawn_section_title(commands, &format!("HELPERS ({})", outline.helpers.len()));
    commands.entity(card).add_child(fn_hdr);
    for hf in &outline.helpers {
        let ps = hf
            .params
            .iter()
            .map(|p| match &p.ty_raw {
                Some(t) => format!("{}: {t}", p.name),
                None => p.name.clone(),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let ret = hf
            .return_type_raw
            .as_deref()
            .map(|r| format!(" -> {r}"))
            .unwrap_or_default();
        let prefix = if hf.exported { "global fn" } else { "fn" };
        let row = spawn_removable_outline_row(
            commands,
            format!("{prefix} {}({ps}){ret}", hf.name),
            hf.span.clone(),
        );
        commands.entity(card).add_child(row);
    }
    let fn_name_params = spawn_compact_two_draft_row(
        commands,
        UiDraftField::HelperName,
        state.draft_helper_name.clone(),
        UiDraftField::HelperParams,
        state.draft_helper_params.clone(),
    );
    let fn_ret_body = spawn_compact_two_draft_add_row(
        commands,
        UiDraftField::HelperRet,
        state.draft_helper_ret.clone(),
        UiDraftField::HelperBody,
        state.draft_helper_body.clone(),
        "+ Helper Fn",
    );
    commands
        .entity(fn_ret_body.1)
        .insert(AddHelperFnBtn)
        .observe(on_add_helper_fn_press);
    commands
        .entity(card)
        .add_children(&[fn_name_params, fn_ret_body.0]);

    commands.entity(insp_ent).add_child(card);
}

fn spawn_removable_outline_row(
    commands: &mut Commands,
    label: String,
    span: Range<usize>,
) -> Entity {
    commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(px(5), px(2)),
                border_radius: BorderRadius::all(px(3)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            Children [
                Text({label})
                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                TextColor({colors::TEXT_PRIMARY})
                TextLayout { linebreak: LineBreak::NoWrap }
                --
                Node {
                    padding: UiRect::axes(px(4), px(1)),
                    border_radius: BorderRadius::all(px(2)),
                }
                RemoveOutlineSpanBtn({span})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_remove_outline_span_press)
                Children [
                    Text("×")
                    TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.5) }
                    TextColor({colors::ERROR_RED})
                    Pickable::IGNORE
                ]
            ]
        })
        .id()
}

fn spawn_compact_two_draft_row(
    commands: &mut Commands,
    f1: UiDraftField,
    s1: String,
    f2: UiDraftField,
    s2: String,
) -> Entity {
    commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                column_gap: px(4),
            }
            Children [
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: px(22),
                    align_items: AlignItems::Center,
                }
                Children [
                    @FeathersTextInput
                    UiDraftInput(f1)
                    UiFieldSeed({s1})
                    on(on_ui_draft_input_changed)
                ]
                --
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: px(22),
                    align_items: AlignItems::Center,
                }
                Children [
                    @FeathersTextInput
                    UiDraftInput(f2)
                    UiFieldSeed({s2})
                    on(on_ui_draft_input_changed)
                ]
            ]
        })
        .id()
}

fn spawn_compact_two_draft_add_row(
    commands: &mut Commands,
    f1: UiDraftField,
    s1: String,
    f2: UiDraftField,
    s2: String,
    btn_label: &'static str,
) -> (Entity, Entity) {
    let btn = commands
        .spawn_scene(bsn! {
            Node {
                padding: UiRect::axes(px(6), px(3)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(3)),
                flex_shrink: 0.0,
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            EntityCursor::System(SystemCursorIcon::Pointer)
            Children [
                Text(btn_label)
                TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                TextColor({colors::CALL_CYAN})
                Pickable::IGNORE
            ]
        })
        .id();
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4),
            }
            Children [
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: px(22),
                    align_items: AlignItems::Center,
                }
                Children [
                    @FeathersTextInput
                    UiDraftInput(f1)
                    UiFieldSeed({s1})
                    on(on_ui_draft_input_changed)
                ]
                --
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: px(22),
                    align_items: AlignItems::Center,
                }
                Children [
                    @FeathersTextInput
                    UiDraftInput(f2)
                    UiFieldSeed({s2})
                    on(on_ui_draft_input_changed)
                ]
            ]
        })
        .add_child(btn)
        .id();
    (row, btn)
}

fn spawn_compact_one_draft_add_row(
    commands: &mut Commands,
    f1: UiDraftField,
    s1: String,
    btn_label: &'static str,
) -> (Entity, Entity) {
    let btn = commands
        .spawn_scene(bsn! {
            Node {
                padding: UiRect::axes(px(6), px(3)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(3)),
                flex_shrink: 0.0,
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            EntityCursor::System(SystemCursorIcon::Pointer)
            Children [
                Text(btn_label)
                TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                TextColor({colors::CALL_CYAN})
                Pickable::IGNORE
            ]
        })
        .id();
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4),
            }
            Children [
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: px(22),
                    align_items: AlignItems::Center,
                }
                Children [
                    @FeathersTextInput
                    UiDraftInput(f1)
                    UiFieldSeed({s1})
                    on(on_ui_draft_input_changed)
                ]
            ]
        })
        .add_child(btn)
        .id();
    (row, btn)
}

fn spawn_modifiers_section(
    commands: &mut Commands,
    insp_ent: Entity,
    state: &UiEditorState,
    node: &crate::model::ui_document::UiWidgetNode,
) {
    // 1. Applied Modifiers list (excluding `at`/`size` which are in TRANSFORM)
    let visible_mods: Vec<(usize, &crate::model::ui_document::UiModifier)> = node
        .modifiers
        .iter()
        .enumerate()
        .filter(|(_, m)| !matches!(m.method.as_str(), "at" | "size"))
        .collect();

    let applied_hdr = spawn_section_title(
        commands,
        &format!("MODIFIERS ({})", visible_mods.len()),
    );
    commands.entity(insp_ent).add_child(applied_hdr);

    for (mod_idx, m) in visible_mods {
        let method_lbl = format!(".{}", m.method);
        let cat_lbl = m.category.label();
        let edit_seed = m.edit_value();
        let mod_card = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                    padding: UiRect::all(px(5)),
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
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(5),
                        }
                        Children [
                            Text({method_lbl})
                            TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.5) }
                            TextColor({colors::CALL_CYAN})
                            --
                            Text({cat_lbl})
                            TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.0) }
                            TextColor({colors::TEXT_MUTED})
                        ]
                        --
                        Node {
                            padding: UiRect::axes(px(5), px(1)),
                            border_radius: BorderRadius::all(px(2)),
                        }
                        RemoveUiModifierBtn(mod_idx)
                        Tooltip("Remove Modifier")
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_remove_modifier_press)
                        Children [
                            Text("×")
                            TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.5) }
                            TextColor({colors::ERROR_RED})
                            Pickable::IGNORE
                        ]
                    ]
                    --
                    @FeathersTextInputContainer
                    Node {
                        width: percent(100),
                        height: px(23),
                        align_items: AlignItems::Center,
                    }
                    Children [
                        @FeathersTextInput
                        UiModifierValueInput(mod_idx)
                        UiFieldSeed({edit_seed})
                        on(on_ui_modifier_value_changed)
                    ]
                ]
            })
            .id();

        // Structured quick presets for common event & state modifiers
        let presets: &[(&str, &str)] = match m.method.as_str() {
            "onBack" => &[
                ("close()", "{ close() }"),
                ("ui.close", "{ ui.close(()) }"),
                ("Hide UI", "{ story.hideInterface() }"),
            ],
            "onShortcut" => &[
                ("Esc -> close", "(\"Escape\") { close() }"),
                ("RightClick", "(\"MouseRight\") { close() }"),
                ("H -> History", "(\"KeyH\") { ui.open(.history) }"),
            ],
            "onHoverChange" => &[("No-op", "{ h: Bool -> () }")],
            "onChange" => ON_CHANGE_PRESETS,
            "onCommit" => &[
                ("Float", "{ v: Float -> () }"),
                ("String", "{ v: String -> () }"),
            ],
            "after" => &[("close()", "{ close() }"), ("ui.close", "{ ui.close(()) }")],
            _ => &[],
        };
        if !presets.is_empty() {
            let p_row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: px(3),
                        row_gap: px(3),
                    }
                })
                .id();
            for (plbl, pval) in presets {
                let p_label = (*plbl).to_string();
                let p_val = (*pval).to_string();
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(5), px(1)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        BackgroundColor({colors::GRAPH_PORT_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        QuickModifierPresetChip {
                            modifier_index: {mod_idx},
                            value: {p_val},
                        }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_quick_modifier_preset_press)
                        Children [
                            Text({p_label})
                            TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.0) }
                            TextColor({colors::TEXT_MUTED})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(p_row).add_child(chip);
            }
            commands.entity(mod_card).add_child(p_row);
        }

        commands.entity(insp_ent).add_child(mod_card);
    }

    // 2. Categorized `+ ADD MODIFIER` picker
    let add_hdr = spawn_section_title(commands, "+ ADD MODIFIER");
    commands.entity(insp_ent).add_child(add_hdr);

    let cat_row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(3),
                row_gap: px(3),
            }
        })
        .id();
    for &cat in UiModifierCategory::all() {
        let active = state.modifier_category == cat;
        let lbl = cat.label();
        let btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(5), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                SelectModifierCategoryBtn(cat)
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_select_modifier_category_press)
                Children [
                    Text(lbl)
                    TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(cat_row).add_child(btn);
    }
    commands.entity(insp_ent).add_child(cat_row);

    let specs_wrap = commands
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
    for spec in ui_modifier_catalog()
        .iter()
        .filter(|s| s.category == state.modifier_category && !matches!(s.method, "at" | "size"))
    {
        let present = node.modifiers.iter().any(|m| m.method == spec.method);
        let lbl = format!("+ .{}", spec.method);
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(5), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if present { colors::ROW_SELECTED_BG } else { colors::TOOLBAR_BG }})
                BorderColor::all(if present { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                AddUiModifierChip({spec.method.to_string()})
                Tooltip({spec.description})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_add_modifier_chip_press)
                Children [
                    Text({lbl})
                    TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                    TextColor({if present { colors::TEXT_PRIMARY } else { colors::CALL_CYAN }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(specs_wrap).add_child(chip);
    }
    commands.entity(insp_ent).add_child(specs_wrap);
}

fn spawn_quick_texture_picker(
    commands: &mut Commands,
    insp_ent: Entity,
    project: &EditorProject,
    state: &UiEditorState,
    node: &crate::model::ui_document::UiWidgetNode,
) {
    let tex_candidates = project
        .assets
        .matching_texture_ids(state.texture_filter.trim(), 16);
    let t_hdr = spawn_section_title(commands, "QUICK TEXTURE PICKER");
    commands.entity(insp_ent).add_child(t_hdr);

    let filter_seed = state.texture_filter.clone();
    let filter_box = commands
        .spawn_scene(bsn! {
            @FeathersTextInputContainer
            Node {
                width: percent(100),
                height: px(22),
                align_items: AlignItems::Center,
            }
            Children [
                @FeathersTextInput
                UiDraftInput(UiDraftField::TextureFilter)
                UiFieldSeed({filter_seed})
                on(on_ui_draft_input_changed)
            ]
        })
        .id();
    commands.entity(insp_ent).add_child(filter_box);

    if tex_candidates.is_empty() {
        return;
    }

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
        let active = match node.kind {
            UiWidgetKind::Button => {
                node.button_image
                    .as_ref()
                    .and_then(|p| p.literal.as_deref())
                    == Some(tid)
            }
            _ => node.content_literal.as_deref() == Some(tid),
        };
        let tid_owned = tid.to_string();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                QuickTextureChip({tid_owned.clone()})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_quick_texture_chip_press)
                Children [
                    Text({tid_owned})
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

fn spawn_button_action_section(
    commands: &mut Commands,
    insp_ent: Entity,
    project: &EditorProject,
    state: &UiEditorState,
    node: &crate::model::ui_document::UiWidgetNode,
) {
    let bi_val = node
        .button_image
        .as_ref()
        .map_or(String::new(), |p| p.raw.clone());
    let hi_val = node
        .hovered_button_image
        .as_ref()
        .map_or(String::new(), |p| p.raw.clone());
    let oc_val = node.on_click_raw.clone().unwrap_or_default();
    let bi_row =
        spawn_single_field_row(commands, "Button Image", UiFieldKind::ButtonImage, bi_val);
    let hi_row = spawn_single_field_row(
        commands,
        "Hovered Image",
        UiFieldKind::HoveredButtonImage,
        hi_val,
    );
    commands.entity(insp_ent).add_children(&[bi_row, hi_row]);

    let parsed_action = parse_ui_click_action(&oc_val);
    let show_raw_code =
        state.on_click_code_mode || matches!(parsed_action, ParsedUiClickAction::Custom(_));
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
        let mod_ref = EditorProject::format_relative_script_target(active_ui_path, target_path);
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

    let first_bgm = project
        .assets
        .engine_catalog
        .music
        .first()
        .map(|m| m.id.clone())
        .unwrap_or_else(|| "theme".to_string());
    let first_state_var = state
        .model
        .outline
        .state_vars
        .first()
        .map(|sv| sv.name.clone())
        .unwrap_or_else(|| "selected".to_string());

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
            matches!(parsed_action, ParsedUiClickAction::Close(_)),
        ),
        (
            "Start Game",
            "close(\"newGame\")".to_string(),
            raw_on_click.contains("close(\"newGame\")")
                || raw_on_click.contains("close(\"start\")"),
        ),
        (
            "Play BGM",
            format_play_bgm_action(&first_bgm),
            matches!(parsed_action, ParsedUiClickAction::PlayBgm(_)),
        ),
        (
            "Stop BGM",
            "audio.stopBgm(); ()".to_string(),
            matches!(parsed_action, ParsedUiClickAction::StopBgm),
        ),
        (
            "Set State",
            format!("{first_state_var} = \"\""),
            matches!(parsed_action, ParsedUiClickAction::SetState { .. }),
        ),
        (
            "Save",
            "storage.save(\"slot_1\"); ()".to_string(),
            matches!(parsed_action, ParsedUiClickAction::Save(_)),
        ),
        (
            "Load",
            "storage.load(\"slot_1\"); ()".to_string(),
            matches!(parsed_action, ParsedUiClickAction::Load(_)),
        ),
        (
            "Auto",
            "preferences.setAutoDialogue(!dialogue.autoEnabled); ()".to_string(),
            raw_on_click.contains("setAutoDialogue"),
        ),
        (
            "Skip",
            "preferences.setFastForward(!dialogue.fastForwardEnabled); ()".to_string(),
            raw_on_click.contains("setFastForward"),
        ),
        (
            "Hide UI",
            "story.hideInterface(); ()".to_string(),
            raw_on_click.contains("hideInterface"),
        ),
        (
            "Voice",
            "audio.playVoice(dialogue.voice); ()".to_string(),
            raw_on_click.contains("playVoice"),
        ),
        (
            "Exit",
            "exit(); ()".to_string(),
            raw_on_click.trim().starts_with("exit()"),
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
                for role in [".settings", ".save", ".load", ".history", ".menu"] {
                    let active = cur_target == role;
                    let expr = format!("ui.open({role})");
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
                                Text({role})
                                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                TextColor({colors::TEXT_MUTED})
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(target_wrap).add_child(chip);
                }
                commands.entity(oc_card).add_child(target_wrap);
            }
            ParsedUiClickAction::Close(cur_val) => {
                let val_row = spawn_single_field_row(
                    commands,
                    "Return Value",
                    UiFieldKind::OnClickCloseVal,
                    cur_val.clone(),
                );
                commands.entity(oc_card).add_child(val_row);
                let val_wrap = commands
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
                for (lbl, expr) in [
                    ("close()", "close()"),
                    ("\"newGame\"", "close(\"newGame\")"),
                    ("\"continue\"", "close(\"continue\")"),
                    ("\"load\"", "close(\"load\")"),
                    ("\"settings\"", "close(\"settings\")"),
                    ("\"extra\"", "close(\"extra\")"),
                ] {
                    let active = format_close_action(cur_val) == expr;
                    let chip = commands
                        .spawn_scene(bsn! {
                            Node {
                                padding: UiRect::axes(px(5), px(2)),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(3)),
                            }
                            BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                            BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                            QuickOnClickExprChip({expr.to_string()})
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_quick_on_click_chip_press)
                            Children [
                                Text({lbl})
                                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                TextColor({colors::TEXT_PRIMARY})
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(val_wrap).add_child(chip);
                }
                commands.entity(oc_card).add_child(val_wrap);
            }
            ParsedUiClickAction::PlayBgm(cur_track) => {
                let track_row = spawn_single_field_row(
                    commands,
                    "BGM Track",
                    UiFieldKind::OnClickBgmTrack,
                    cur_track.clone(),
                );
                commands.entity(oc_card).add_child(track_row);
                let bgm_wrap = commands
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
                for entry in &project.assets.engine_catalog.music {
                    let active = cur_track == &entry.id;
                    let expr = format_play_bgm_action(&entry.id);
                    let lbl = entry.id.clone();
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
                                Text({lbl})
                                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                TextColor({colors::TEXT_PRIMARY})
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(bgm_wrap).add_child(chip);
                }
                commands.entity(oc_card).add_child(bgm_wrap);
            }
            ParsedUiClickAction::SetState { var, value } => {
                let var_row = spawn_single_field_row(
                    commands,
                    "State Var",
                    UiFieldKind::OnClickStateVar,
                    var.clone(),
                );
                let val_row = spawn_single_field_row(
                    commands,
                    "State Value",
                    UiFieldKind::OnClickStateVal,
                    value.clone(),
                );
                commands.entity(oc_card).add_children(&[var_row, val_row]);
                if !state.model.outline.state_vars.is_empty() {
                    let sv_wrap = commands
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
                    for sv in &state.model.outline.state_vars {
                        let active = var == &sv.name;
                        let expr = format!("{} = {}", sv.name, value);
                        let lbl = sv.name.clone();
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
                                    Text({lbl})
                                    TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                    TextColor({colors::TEXT_PRIMARY})
                                    Pickable::IGNORE
                                ]
                            })
                            .id();
                        commands.entity(sv_wrap).add_child(chip);
                    }
                    commands.entity(oc_card).add_child(sv_wrap);
                }
                let qv_wrap = commands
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
                for (lbl, v_expr) in [
                    ("Clear (\"\")", "\"\""),
                    ("true", "true"),
                    ("false", "false"),
                    ("0", "0"),
                    ("1", "1"),
                ] {
                    let active = value.trim() == v_expr;
                    let expr = format!("{var} = {v_expr}");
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
                                Text({lbl})
                                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                TextColor({colors::TEXT_MUTED})
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(qv_wrap).add_child(chip);
                }
                commands.entity(oc_card).add_child(qv_wrap);
            }
            ParsedUiClickAction::Save(slot) | ParsedUiClickAction::Load(slot) => {
                let is_save = matches!(parsed_action, ParsedUiClickAction::Save(_));
                let fn_name = if is_save {
                    "storage.save"
                } else {
                    "storage.load"
                };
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
                    let expr = format!("{fn_name}({s}); ()");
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
        let oc_row =
            spawn_single_field_row(commands, "onClick { ... }", UiFieldKind::OnClick, oc_val);
        commands.entity(oc_card).add_child(oc_row);
    }
    commands.entity(insp_ent).add_child(oc_card);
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
        UiWidgetKind::Slider => (Icon::SlidersHorizontal, Color::srgb(0.45, 0.85, 0.95)),
        UiWidgetKind::Toggle | UiWidgetKind::Checkbox => {
            (Icon::CircleCheck, Color::srgb(0.55, 0.90, 0.65))
        }
        UiWidgetKind::Scroll => (Icon::List, Color::srgb(0.72, 0.78, 0.92)),
        UiWidgetKind::Progress => (Icon::Minus, Color::srgb(0.45, 0.85, 0.95)),
        UiWidgetKind::TextInput => (Icon::Pencil, Color::srgb(0.95, 0.80, 0.45)),
        UiWidgetKind::Spacer => (Icon::Square, colors::TEXT_MUTED),
        UiWidgetKind::IfBranch | UiWidgetKind::ElseBranch => {
            (Icon::GitFork, Color::srgb(0.84, 0.56, 0.98))
        }
        UiWidgetKind::LoopBlock => (Icon::Repeat, Color::srgb(0.40, 0.88, 0.88)),
        UiWidgetKind::Custom => (Icon::Square, colors::TEXT_MUTED),
    }
}

fn mock_preview_text(literal: Option<&str>, raw: Option<&str>) -> String {
    if let Some(lit) = literal
        && !lit.is_empty()
    {
        return lit.to_string();
    }
    let expr = raw.unwrap_or("");
    if expr.contains("dialogue.speaker")
        || expr.contains("nameFirst")
        || expr.contains("fallbackName")
    {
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

const ON_CHANGE_PRESETS: &[(&str, &str)] = &[
    (
        "Master Vol",
        "{ v: Float -> preferences.setMasterVolume(v); () }",
    ),
    ("BGM Vol", "{ v: Float -> audio.setBgmVolume(v); () }"),
    ("SFX Vol", "{ v: Float -> audio.setSfxVolume(v); () }"),
    ("Voice Vol", "{ v: Float -> audio.setVoiceVolume(v); () }"),
    (
        "Auto Delay",
        "{ v: Float -> preferences.setAutoDelay(v); () }",
    ),
    (
        "Fullscreen",
        "{ v: Bool -> preferences.setFullscreen(v); () }",
    ),
    ("Bool", "{ v: Bool -> () }"),
    ("String", "{ v: String -> () }"),
];

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn on_change_presets_pass_engine_ui_type_validation() {
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_ui_onchange_presets_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let ws = crate::model::workspace::scaffold_new_project(&tmp, "PresetTest", (1280, 720))
            .expect("scaffold project");
        let assets = ws.join("project");

        let mut widgets = String::new();
        for (_label, handler) in ON_CHANGE_PRESETS {
            if handler.contains("v: Bool") {
                widgets.push_str(&format!(
                    "        checkbox(false).size(.abs(36, 36)).onChange {handler}\n"
                ));
            } else if handler.contains("v: String") {
                widgets.push_str(&format!(
                    "        textInput(\"\").size(.abs(240, 40)).onChange {handler}\n"
                ));
            } else {
                widgets.push_str(&format!(
                    "        slider(0.5, 0.0, 1.0).size(.abs(240, 32)).onChange {handler}\n"
                ));
            }
        }
        let settings_hks = format!(
            "global fn view(close: Fn() -> Unit) -> UiNode {{\n    canvas {{\n{widgets}    }}.onBack {{ close() }}\n}}\n"
        );
        std::fs::create_dir_all(assets.join("ui")).unwrap();
        std::fs::write(assets.join("ui/settings.hks"), settings_hks).unwrap();
        std::fs::write(
            assets.join("startup.hks"),
            "ui.open(.settings)\n\"Narrator\": \"ok\"\n",
        )
        .unwrap();

        hiraku_engine::validate_configured_story_project(&assets, "settings.hson", "startup.hks")
            .expect("all ON_CHANGE_PRESETS must pass engine validation");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn on_click_presets_and_custom_extra_gallery_pass_engine_validation() {
        // Verify structured parsing roundtrips for new action kinds
        assert_eq!(
            parse_ui_click_action("close(\"extra\")"),
            ParsedUiClickAction::Close("\"extra\"".into())
        );
        assert_eq!(
            parse_ui_click_action("audio.playBgm(\"bgm/theme\"); ()"),
            ParsedUiClickAction::PlayBgm("bgm/theme".into())
        );
        assert_eq!(
            parse_ui_click_action("audio.stopBgm(); ()"),
            ParsedUiClickAction::StopBgm
        );
        assert_eq!(
            parse_ui_click_action("viewing = \"cg/end_1\""),
            ParsedUiClickAction::SetState {
                var: "viewing".into(),
                value: "\"cg/end_1\"".into()
            }
        );

        let tmp = std::env::temp_dir().join(format!(
            "hiraku_ui_extra_gallery_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let ws = crate::model::workspace::scaffold_new_project(&tmp, "ExtraGallery", (1280, 720))
            .expect("scaffold project");
        let assets = ws.join("project");
        std::fs::create_dir_all(assets.join("ui")).unwrap();

        // Custom ui/extra.hks exercising global var viewing, profile.read<Bool>, .visible, .enabled,
        // Set State, Play BGM, Stop BGM, Save, Load, Auto, Skip, Hide UI, Voice, Exit, Close!
        let extra_hks = r#"global var viewing: String = ""

global fn view(close: Fn() -> Unit) -> UiNode {
    canvas {
        column {
            button { text("CG 1") }.size(.abs(200, 60)).visible(profile.read<Bool>("cg_01") ?: false).enabled(profile.read<Bool>("cg_01") ?: false).onClick { viewing = "bg/default" }
            button { text("Close CG") }.size(.abs(200, 60)).visible(viewing != "").onClick { viewing = "" }
            button { text("Play BGM") }.size(.abs(200, 60)).onClick { audio.playBgm("theme"); () }
            button { text("Stop BGM") }.size(.abs(200, 60)).onClick { audio.stopBgm(); () }
            button { text("Save") }.size(.abs(200, 60)).onClick { storage.save("slot_1"); () }
            button { text("Load") }.size(.abs(200, 60)).onClick { storage.load("slot_1"); () }
            button { text("Auto") }.size(.abs(200, 60)).onClick { preferences.setAutoDialogue(!dialogue.autoEnabled); () }
            button { text("Skip") }.size(.abs(200, 60)).onClick { preferences.setFastForward(!dialogue.fastForwardEnabled); () }
            button { text("Hide") }.size(.abs(200, 60)).onClick { story.hideInterface(); () }
            button { text("Voice") }.size(.abs(200, 60)).onClick { audio.playVoice(dialogue.voice); () }
            button { text("Exit") }.size(.abs(200, 60)).onClick { exit(); () }
            button { text("Back") }.size(.abs(200, 60)).onClick { close() }
        }
    }.onBack { close() }
}
"#;
        let title_hks = r#"global fn view(close: Fn(String) -> Unit) -> UiNode {
    canvas {
        column {
            text("CLEARED").visible(profile.read<Bool>("end_true") ?: false)
            button { text("Start") }.size(.abs(200, 60)).onClick { close("newGame") }
            button { text("Extra Direct") }.size(.abs(200, 60)).onClick { ui.open(@root.ui.extra.view) }
            button { text("Extra Via Close") }.size(.abs(200, 60)).onClick { close("extra") }
        }
    }
}
"#;
        std::fs::write(assets.join("ui/extra.hks"), extra_hks).unwrap();
        std::fs::write(assets.join("ui/title.hks"), title_hks).unwrap();
        std::fs::write(
            assets.join("startup.hks"),
            "let action = ui.open(@root.ui.title.view)\nif action == \"extra\" {\n    ui.open(@root.ui.extra.view)\n}\n\"Narrator\": \"ok\"\n",
        )
        .unwrap();

        hiraku_engine::validate_configured_story_project(&assets, "settings.hson", "startup.hks")
            .expect("custom Extra gallery + Title wiring + all onClick presets must pass engine validation");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ui_editor_systems_have_no_query_conflicts() {
        let mut world = World::new();
        let mut sys = IntoSystem::into_system(rebuild_ui_editor_views);
        sys.initialize(&mut world);
    }
}
