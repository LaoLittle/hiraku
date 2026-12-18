//! Center-bottom panel: Interactive Story Flow Node Graph.
//!
//! Architecture adapts `jackdaw_node_graph`:
//! - Clipped viewport + GPU procedural grid background (`GraphGridMaterial`)
//! - Inner pan/zoom transformed world (`UiTransform`) hosting draggable Script & Folder cards
//! - Full-viewport GPU SDF cubic Bezier wires (`ConnectionMaterial`) updated in `PostUpdate`
//!   after `UiSystems::Layout` for zero-lag endpoint tracking.
//! - Conditional branches render as dashed green wires; direct `goto`/`call` as solid grey wires.

use bevy::{
    ecs::system::SystemParam,
    feathers::{
        constants::{fonts, size},
        controls::{ButtonVariant, FeathersToolButton},
    },
    input::mouse::{MouseMotion, MouseScrollUnit, MouseWheel},
    input_focus::InputFocus,
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    reflect::TypePath,
    render::render_resource::AsBindGroup,
    shader::ShaderRef,
    text::{EditableText, FontSourceTemplate},
    ui::{LayoutConfig, UiGlobalTransform, UiSystems},
    ui_widgets::Activate,
    window::{RequestRedraw, SystemCursorIcon},
};
use hiraku_engine::runtime_control::RuntimeControlStatus;

use crate::icons::{self, Icon};
use crate::layout::{Tooltip, WorkbenchWorkspaceTab};
use crate::model::{
    BasicBlockKind, EditorProject, GraphGroupKind, GraphNodeData, GraphNodeKind, GraphScope,
    ScriptDocument, StoryGraph,
    graph::{
        build_folder_subgraph_cached, build_script_cfg_graph, display_script_name,
        nested_story_folder,
    },
};
use crate::theme::{color_to_linear_vec4, colors, command_accent};
use crate::ui::multi_window::{
    DetachPanelButton, DetachPanelIcon, DetachablePanel, MultiWindowManager, PanelWindowQuery,
    on_toggle_detach_panel_clicked,
};
use crate::ui::quick_jump::{
    CreateModalState, RenameModalState, suggest_next_folder_path, suggest_next_script_path,
};
use crate::ui::toolbar::PreviewLaunchRequest;
use crate::ui::viewport::ViewportPlaybackState;

const MIN_ZOOM: f32 = 0.15;
const MAX_ZOOM: f32 = 2.5;
const MINIMAP_W: f32 = 188.0;
const MINIMAP_H: f32 = 118.0;
const MINIMAP_PAD: f32 = 10.0;
const MINIMAP_NODE_W: f32 = 236.0;
const MINIMAP_NODE_H: f32 = 120.0;
const MAX_FOLDER_PREVIEW_SCRIPTS: usize = 6;
const MAX_COLLAPSED_BADGES: usize = 6;

const MAX_WIRE_OCCLUDERS: usize = 8;

/// Horizontal distance in graph world units from a target node card's outer left border
/// to the center of its multi-input merge/reroute junction dot.
const REROUTE_WORLD_OFFSET_X: f32 = 46.0;
const REROUTE_DOT_WORLD_SIZE: f32 = 10.0;
const REROUTE_DOT_WORLD_BORDER: f32 = 2.0;
const REROUTE_DOT_MIN_SCREEN_PX: f32 = 2.6;
const REROUTE_DOT_MAX_SCREEN_PX: f32 = 22.0;
const INPUT_ANCHOR_BORDER_PX: f32 = 1.5;
const HEADER_INPUT_ANCHOR_SIZE_PX: f32 = 9.0;
const FOLDER_ROW_INPUT_ANCHOR_SIZE_PX: f32 = 8.0;
const CARD_PADDING_PX: f32 = 10.0;
const FOLDER_ROW_BORDER_PX: f32 = 1.0;
const FOLDER_ROW_PAD_X_PX: f32 = 8.0;

#[inline]
fn reroute_dot_visual_diameter_px(zoom: f32) -> f32 {
    (REROUTE_DOT_WORLD_SIZE * zoom.max(MIN_ZOOM))
        .clamp(REROUTE_DOT_MIN_SCREEN_PX, REROUTE_DOT_MAX_SCREEN_PX)
}

#[inline]
fn reroute_dot_local_scale(zoom: f32) -> f32 {
    let z = zoom.max(MIN_ZOOM);
    reroute_dot_visual_diameter_px(z) / (REROUTE_DOT_WORLD_SIZE * z)
}

/// World-space X translation from a `GraphInputPortAnchor`'s outer center to its
/// multi-input merge/reroute dot center, placing the dot strictly `REROUTE_WORLD_OFFSET_X`
/// world units to the left of the target card's outer left border across all DPI scale factors.
#[inline]
fn reroute_dot_offset_from_anchor_center_x(is_folder_row: bool, card_border_px: f32) -> f32 {
    let anchor_center_in_card = if is_folder_row {
        card_border_px
            + CARD_PADDING_PX
            + FOLDER_ROW_BORDER_PX
            + FOLDER_ROW_PAD_X_PX
            + FOLDER_ROW_INPUT_ANCHOR_SIZE_PX * 0.5
    } else {
        card_border_px + CARD_PADDING_PX + HEADER_INPUT_ANCHOR_SIZE_PX * 0.5
    };
    -REROUTE_WORLD_OFFSET_X - anchor_center_in_card
}

#[derive(AsBindGroup, Asset, TypePath, Debug, Clone)]
pub struct ConnectionMaterial {
    #[uniform(0)]
    pub p0: Vec2,
    #[uniform(0)]
    pub p1: Vec2,
    #[uniform(0)]
    pub p2: Vec2,
    #[uniform(0)]
    pub p3: Vec2,
    #[uniform(0)]
    pub color: Vec4,
    #[uniform(0)]
    pub width: f32,
    #[uniform(0)]
    pub feather: f32,
    #[uniform(0)]
    pub dash_count: f32,
    #[uniform(0)]
    pub dash_ratio: f32,
    #[uniform(0)]
    pub dash_offset: f32,
    #[uniform(0)]
    pub fade_end: f32,
    #[uniform(0)]
    pub occluder_count: f32,
    #[uniform(0)]
    pub occluder_fade: f32,
    #[uniform(0)]
    pub occluder_extra: Vec4,
    #[uniform(0)]
    pub occluders: [Vec4; MAX_WIRE_OCCLUDERS],
}

impl Default for ConnectionMaterial {
    fn default() -> Self {
        Self {
            p0: Vec2::ZERO,
            p1: Vec2::ZERO,
            p2: Vec2::ZERO,
            p3: Vec2::ZERO,
            color: color_to_linear_vec4(colors::WIRE_DIRECT),
            width: 2.2,
            feather: 1.0,
            dash_count: 0.0,
            dash_ratio: 0.55,
            dash_offset: 0.0,
            fade_end: 0.0,
            occluder_count: 0.0,
            occluder_fade: 36.0,
            occluder_extra: Vec4::new(0.0, 36.0, 0.0, 0.0),
            occluders: [Vec4::ZERO; MAX_WIRE_OCCLUDERS],
        }
    }
}

impl UiMaterial for ConnectionMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://hiraku_editor/shaders/connection.wesl".into()
    }
}

#[derive(AsBindGroup, Asset, TypePath, Debug, Clone)]
pub struct GraphGridMaterial {
    #[uniform(0)]
    pub offset: Vec2,
    #[uniform(0)]
    pub zoom: f32,
    #[uniform(0)]
    pub spacing: f32,
    #[uniform(0)]
    pub bg_color: Vec4,
    #[uniform(0)]
    pub minor_color: Vec4,
    #[uniform(0)]
    pub major_color: Vec4,
}

impl Default for GraphGridMaterial {
    fn default() -> Self {
        Self {
            offset: Vec2::ZERO,
            zoom: 1.0,
            spacing: 24.0,
            bg_color: color_to_linear_vec4(colors::GRAPH_BG),
            minor_color: color_to_linear_vec4(colors::GRAPH_GRID_MINOR),
            major_color: color_to_linear_vec4(colors::GRAPH_GRID_MAJOR),
        }
    }
}

impl UiMaterial for GraphGridMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://hiraku_editor/shaders/graph_grid.wesl".into()
    }
}

#[derive(Clone, Debug)]
pub struct WireDragState {
    pub source_script: String,
    pub source_node_id: String,
    pub source_port_index: usize,
    pub source_line: usize,
    pub is_call: bool,
    pub start_screen_logical: Vec2,
    pub cursor_screen_logical: Vec2,
    pub hovered_target: Option<(String, String)>,
}

#[derive(Resource, Clone, Debug)]
pub struct GraphCanvasView {
    pub offset: Vec2,
    pub zoom: f32,
    pub target_offset: Vec2,
    pub target_zoom: f32,
    pub panning: bool,
    pub dragging_node: Option<String>,
    pub dragging_minimap: bool,
    pub drag_minimap_scale: f32,
    pub minimap_frame_hovered: bool,
    pub last_click: Option<(String, f64)>,
    pub minimap_origin: Vec2,
    pub minimap_scale: f32,
    pub hovered_portal_edge: Option<usize>,
    pub hovered_portal_channel: Option<(String, String)>,
    pub expanded_portal_target: Option<(String, String)>,
    pub wire_drag: Option<WireDragState>,
    pub multi_selected_nodes: std::collections::BTreeSet<String>,
    pub hovered_task_handle: Option<String>,
    pub selected_task_handle: Option<String>,
    pub last_locate_click: Option<f64>,
}

impl Default for GraphCanvasView {
    fn default() -> Self {
        let initial_offset = Vec2::new(24.0, 20.0);
        let initial_zoom = 0.92;
        Self {
            offset: initial_offset,
            zoom: initial_zoom,
            target_offset: initial_offset,
            target_zoom: initial_zoom,
            panning: false,
            dragging_node: None,
            dragging_minimap: false,
            drag_minimap_scale: 0.12,
            minimap_frame_hovered: false,
            last_click: None,
            minimap_origin: Vec2::ZERO,
            minimap_scale: 0.12,
            hovered_portal_edge: None,
            hovered_portal_channel: None,
            expanded_portal_target: None,
            wire_drag: None,
            multi_selected_nodes: std::collections::BTreeSet::new(),
            hovered_task_handle: None,
            selected_task_handle: None,
            last_locate_click: None,
        }
    }
}

#[derive(Component, Default, Clone, Copy)]
pub struct NodeGraphPanelRoot;

#[derive(Component, Default, Clone, Copy)]
pub struct NodeGraphHeader;

#[derive(Component, Default, Clone, Copy)]
pub struct GraphViewport;

#[derive(Component, Default, Clone, Copy)]
pub struct GraphGridSurface;

#[derive(Component, Default, Clone, Copy)]
pub struct GraphWorldLayer;

#[derive(Component, Default, Clone, Copy)]
pub struct GraphGroupLayer;

#[derive(Component, Default, Clone, Copy)]
pub struct GraphWireLayer;

#[derive(Component, Default, Clone, Copy)]
pub struct GraphWirePortalLayer;

#[derive(Component, Clone, Default)]
struct GraphGroupFrameView {
    extra_nesting_levels: usize,
    member_node_ids: Vec<String>,
}

#[derive(Component, Default, Clone, Copy)]
struct GraphGroupBadge;

#[derive(Component, Clone, Copy, Default)]
struct GraphGroupLabel {
    base_size: f32,
}

#[derive(Component, Default, Clone, Copy)]
pub struct GraphBreadcrumbBar;

#[derive(Component, Default, Clone, Copy)]
pub struct GraphMinimapSurface;

#[derive(Component, Default, Clone, Copy)]
struct GraphMinimapViewportFrame;

#[derive(Component, Clone, Default)]
struct MinimapNodeRect {
    node_id: String,
    fallback_pos: Vec2,
}

#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
enum MinimapMaskStrip {
    Top,
    Bottom,
    Left,
    Right,
}

impl Default for MinimapMaskStrip {
    fn default() -> Self {
        Self::Top
    }
}

#[derive(Component, Default, Clone, Copy)]
struct BreadcrumbHomeButton;

#[derive(Component, Clone, Default)]
struct BreadcrumbFolderButton(String);

#[derive(Component, Default, Clone, Copy)]
struct ShowCallWiresIcon;

#[derive(Component, Default, Clone, Copy)]
struct ExpandIfsToggleIcon;

#[derive(Component, Clone, Default)]
struct GraphPortalBadge {
    target_node_id: String,
    target_script: String,
}

#[derive(Component, Clone, Default)]
struct GraphNodeCard {
    node_id: String,
    primary_script: Option<String>,
    member_scripts: Vec<String>,
    folder_name: Option<String>,
    block_line_range: Option<(usize, usize)>,
    is_folder: bool,
    is_selected: bool,
    is_playing: bool,
}

#[derive(Component, Clone, Copy, Default)]
struct GraphNodeAnim {
    current: Vec2,
    target: Vec2,
}

#[derive(Component, Clone, Default)]
struct FolderScriptItem {
    script_path: String,
}

#[derive(Component, Clone, Default)]
struct GraphOutputPortAnchor {
    node_id: String,
    port_index: usize,
}

#[derive(Component, Clone, Default)]
struct GraphInputPortAnchor {
    node_id: String,
    script_path: Option<String>,
}

#[derive(Component, Clone, Default)]
struct GraphPortDragHandle {
    source_script: String,
    source_node_id: String,
    port_index: usize,
    source_line: usize,
    is_call: bool,
    base_border: Color,
}

#[derive(Component, Clone, Default)]
struct GraphPortRowMeta {
    source_script: String,
    source_node_id: String,
    port_index: usize,
    source_line: usize,
    target_script: String,
    target_node_id: String,
    is_call: bool,
    is_unconnected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WireRole {
    Full,
    ExternalExit,
    PortalSourceStub,
    PortalTargetStub,
    RerouteTrunk,
    DragPreview,
    AsyncTaskLink,
}

#[derive(Component, Clone, Default)]
struct BlockTaskChipButton {
    handle: String,
    paired_block_id: String,
    paired_cmd_idx: usize,
}

#[derive(Component, Clone, Default)]
struct BlockCommandPreviewRow {
    script_path: String,
    block_id: String,
    cmd_id: usize,
}

#[derive(Component, Clone)]
struct GraphWireView {
    edge_key: usize,
    role: WireRole,
    source_node_id: String,
    source_port_index: usize,
    target_node_id: String,
    target_script: String,
    conditional: bool,
    is_call: bool,
    was_truncated: bool,
}

#[derive(Component, Clone, Default)]
struct GraphWirePortalPill {
    edge_key: usize,
    is_source_end: bool,
    jump_target_node_id: String,
    target_channel_key: (String, String),
    is_merged_collapsed: bool,
}

#[derive(Component, Clone, Copy, Default)]
struct PortalPillDot {
    edge_key: usize,
}

#[derive(Component, Clone, Default)]
struct PortalPillText {
    edge_key: usize,
    is_source_end: bool,
    is_call: bool,
    partner_label: String,
}

#[derive(Component, Clone, Default)]
struct GraphRerouteDot {
    target_channel_key: (String, String),
    target_node_id: String,
    is_folder_row: bool,
    portal_count: usize,
    single_portal_source_id: Option<String>,
}

const PORTAL_PALETTE: [Color; 8] = [
    Color::srgb(0.36, 0.74, 0.98), // sky
    Color::srgb(0.34, 0.84, 0.62), // emerald
    Color::srgb(0.96, 0.72, 0.30), // amber
    Color::srgb(0.76, 0.56, 0.98), // violet
    Color::srgb(0.96, 0.46, 0.54), // coral
    Color::srgb(0.28, 0.84, 0.86), // cyan
    Color::srgb(0.72, 0.86, 0.34), // lime
    Color::srgb(0.96, 0.56, 0.82), // rose
];

fn truncate_portal_label(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum ContextMenuTarget {
    #[default]
    Canvas,
    ScriptNode {
        path: String,
    },
    BlockNode {
        path: String,
        start_line: usize,
    },
    FolderNode {
        folder: String,
    },
    ConnectNewScript {
        source_script: String,
        source_line: usize,
        is_call: bool,
    },
    PortEdge {
        source_script: String,
        source_line: usize,
        target_script: String,
        target_node_id: String,
        is_call: bool,
        is_unconnected: bool,
    },
}

#[derive(Resource, Default)]
struct GraphContextMenuState {
    open: bool,
    screen_pos: Vec2,
    world_pos: Vec2,
    target: ContextMenuTarget,
    revision: u64,
    last_built_revision: u64,
}

impl GraphContextMenuState {
    fn open_at(&mut self, screen_pos: Vec2, world_pos: Vec2, target: ContextMenuTarget) {
        self.open = true;
        self.screen_pos = screen_pos;
        self.world_pos = world_pos;
        self.target = target;
        self.revision = self.revision.wrapping_add(1);
    }

    fn close(&mut self) {
        if self.open {
            self.open = false;
            self.revision = self.revision.wrapping_add(1);
        }
    }
}

#[derive(Component, Default, Clone, Copy)]
struct GraphContextMenuOverlay;

#[derive(Component, Default, Clone)]
enum GraphContextAction {
    #[default]
    AutoArrange,
    NewScriptHere,
    NewFolderHere,
    FitGraph,
    StepUpScope,
    OpenScript(String),
    InspectScriptCfg(String),
    RunScript(String),
    RunScriptAtLine {
        path: String,
        line: usize,
    },
    JumpToBlockLine {
        path: String,
        line: usize,
    },
    RenameScript(String),
    DeleteScript(String),
    OpenFolder(String),
    NewScriptInFolder(String),
    RenameFolder(String),
    DeleteFolder(String),
    CreateAndBindPort {
        source: String,
        source_line: usize,
    },
    SwitchWireKind {
        source: String,
        source_line: usize,
        target: String,
        from_is_call: bool,
    },
    UnlinkWire {
        source: String,
        source_line: usize,
    },
    DeleteWireStatement {
        source: String,
        source_line: usize,
        target: String,
        is_call: bool,
    },
    JumpToWireSource {
        source: String,
        source_line: usize,
        target: String,
        is_call: bool,
    },
    FocusTargetNode(String),
}

#[derive(Resource, Default)]
struct GraphSyncState {
    last_graph_revision: u64,
    last_selected_node: Option<String>,
    last_selected_cmd: Option<usize>,
    last_active_tab: Option<String>,
    last_runtime_script: Option<String>,
    last_runtime_line: Option<usize>,
    last_rendered_positions: std::collections::BTreeMap<String, Vec2>,
    pending_camera_sync: u8,
    last_card_count: usize,
    last_offset: Vec2,
    last_zoom: f32,
    last_vp_logical: Vec2,
    last_scale_factor: f32,
    last_mm_hovered: bool,
    last_mm_dragging: bool,
}

pub struct StoryGraphPlugin;

impl Plugin for StoryGraphPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((
            UiMaterialPlugin::<ConnectionMaterial>::default(),
            UiMaterialPlugin::<GraphGridMaterial>::default(),
        ))
        .init_resource::<GraphCanvasView>()
        .init_resource::<GraphSyncState>()
        .init_resource::<GraphContextMenuState>()
        .add_systems(
            Update,
            (
                ensure_grid_material,
                rebuild_graph_ui_on_change,
                rebuild_context_menu_on_change,
                sync_graph_selection_and_playing_styles,
                handle_graph_shortcuts,
                handle_graph_pan_zoom_and_node_drag,
                animate_graph_camera_and_nodes,
                apply_canvas_transform_and_grid,
                animate_playing_node_pulse,
            )
                .chain(),
        )
        .add_systems(
            PostUpdate,
            update_wire_endpoints.after(UiSystems::Layout),
        );
    }
}

pub fn node_graph_panel_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            min_height: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(6)),
        }
        NodeGraphPanelRoot
        BackgroundColor({colors::PANEL_BG})
        BorderColor::all(colors::PANEL_BORDER)
        Children [
            // Panel header
            Node {
                width: percent(100),
                height: px(30),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::horizontal(px(10)),
                column_gap: px(8),
                border: UiRect::bottom(px(1)),
            }
            NodeGraphHeader
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(7),
                }
                Pickable::IGNORE
                Children [
                    @{icons::icon(Icon::Workflow, 14.0, colors::GRAPH_NODE_SELECTED_BORDER)}
                    --
                    Text("Graph")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::MEDIUM_FONT,
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
                --
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                }
                Pickable::IGNORE
                Children [
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon_colored(Icon::Crosshair, 13.5, colors::PLAY_GREEN)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Locate")
                    on(on_locate_playing)
                    --
                    @FeathersToolButton {
                        @caption: bsn! {
                            @{icons::button_icon_colored(Icon::GitFork, 13.5, colors::TEXT_MUTED)}
                            ExpandIfsToggleIcon
                        },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Expand / Fold Micro If Blocks")
                    on(on_toggle_expand_ifs)
                    --
                    @FeathersToolButton {
                        @caption: bsn! {
                            @{icons::button_icon_colored(Icon::Cable, 13.5, colors::TEXT_MUTED)}
                            ShowCallWiresIcon
                        },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Show / Hide Call Wires")
                    on(on_toggle_call_wires)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::FilePlus, 13.5)} },
                        @variant: ButtonVariant::Normal,
                    }
                    Tooltip("New Script Node")
                    on(on_new_script_node)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::FolderPlus, 13.5)} },
                        @variant: ButtonVariant::Normal,
                    }
                    Tooltip("New Folder Node")
                    on(on_new_folder_node)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::LayoutGrid, 13.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Auto-Arrange Graph Layout")
                    on(on_auto_layout_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! {
                            @{icons::button_icon(Icon::ExternalLink, 13.0)}
                            DetachPanelIcon(DetachablePanel::NodeGraph)
                        },
                        @variant: ButtonVariant::Plain,
                    }
                    DetachPanelButton(DetachablePanel::NodeGraph)
                    Tooltip("Pop Out to Separate OS Window")
                    on(on_toggle_detach_panel_clicked)
                ]
            ]
            --
            // Interactive clipped canvas viewport
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(0),
                position_type: PositionType::Relative,
                overflow: Overflow::clip(),
            }
            GraphViewport
            BackgroundColor({colors::GRAPH_BG})
            Pickable::default()
            on(on_viewport_press)
            Children [
                // GPU procedural pan/zoom grid surface
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                }
                GraphGridSurface
                Pickable::IGNORE
                --
                // Non-blocking translucent group backdrop layer (e.g. `while` / `for` loop frames)
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                }
                GraphGroupLayer
                Pickable::IGNORE
                --
                // Full-viewport wire layer (sits behind or over cards, non-pickable)
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                }
                GraphWireLayer
                Pickable::IGNORE
                --
                // Transformed graph world holding script & folder cards
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                }
                UiTransform::IDENTITY
                GraphWorldLayer
                --
                // Viewport-space overlay holding interactive portal pills for truncated long wires
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                }
                GraphWirePortalLayer
                Pickable::IGNORE
                --
                // Floating top-center Breadcrumbs bar (shown when drilled into a folder: Home > RouteA)
                Node {
                    position_type: PositionType::Absolute,
                    top: px(10),
                    left: px(10),
                    display: Display::None,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                    padding: UiRect::axes(px(10), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(6)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG.with_alpha(0.94)})
                BorderColor::all(colors::PANEL_BORDER)
                GraphBreadcrumbBar
                --
                // Floating bottom-right interactive Minimap (matching Naninovel / ReactFlow)
                Node {
                    position_type: PositionType::Absolute,
                    right: px(10),
                    bottom: px(10),
                    width: px(MINIMAP_W),
                    height: px(MINIMAP_H),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(6)),
                    overflow: Overflow::clip(),
                }
                BackgroundColor({colors::PANEL_BG.with_alpha(0.92)})
                BorderColor::all(colors::PANEL_BORDER)
                GraphMinimapSurface
                Pickable::default()
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_minimap_surface_press)
                --
                // Floating bottom-left zoom / center / fit / layout cluster (matching Naninovel)
                Node {
                    position_type: PositionType::Absolute,
                    left: px(10),
                    bottom: px(10),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                    padding: UiRect::all(px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(6)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG.with_alpha(0.92)})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::ZoomIn, 13.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Zoom In")
                    on(on_zoom_in)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::RotateCcw, 13.0)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Reset View (1:1)")
                    on(on_zoom_reset)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::ZoomOut, 13.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Zoom Out")
                    on(on_zoom_out)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::Maximize, 13.0)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Fit Graph to View")
                    on(on_fit_graph)
                ]
                --
                // Right-click secondary context menu overlay (canvas / script / folder actions)
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    min_width: px(190),
                    display: Display::None,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(px(5)),
                    row_gap: px(2),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(7)),
                }
                ZIndex(80)
                GraphContextMenuOverlay
                BackgroundColor({Color::srgb(0.105, 0.112, 0.128)})
                BorderColor::all(Color::srgb(0.24, 0.26, 0.31))
                Pickable::default()
                on(on_context_menu_backdrop_press)
            ]
        ]
    }
}

fn ensure_grid_material(
    q_grid: Query<Entity, (With<GraphGridSurface>, Without<MaterialNode<GraphGridMaterial>>)>,
    mut materials: ResMut<Assets<GraphGridMaterial>>,
    mut commands: Commands,
) {
    for entity in &q_grid {
        let handle = materials.add(GraphGridMaterial::default());
        commands.entity(entity).insert(MaterialNode(handle));
    }
}

fn on_new_script_node(
    _: On<Activate>,
    project: Res<EditorProject>,
    mut create_modal: ResMut<CreateModalState>,
) {
    let target_folder = match &project.graph_scope {
        GraphScope::Folder(folder) => Some(folder.clone()),
        GraphScope::Script(path) => nested_story_folder(path),
        GraphScope::Root => None,
    };
    let suggested = suggest_next_script_path(&project, target_folder.as_deref());
    create_modal.open_for_script(suggested, None);
}

fn on_new_folder_node(
    _: On<Activate>,
    project: Res<EditorProject>,
    mut create_modal: ResMut<CreateModalState>,
) {
    let parent_folder = match &project.graph_scope {
        GraphScope::Folder(folder) => Some(folder.clone()),
        _ => None,
    };
    let suggested = suggest_next_folder_path(&project, parent_folder.as_deref());
    create_modal.open_for_folder(suggested, None);
}

fn on_auto_layout_clicked(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.auto_layout_graph();
}

fn on_toggle_call_wires(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.show_call_wires = !project.show_call_wires;
    project.session_dirty = true;
    let state = if project.show_call_wires { "shown" } else { "hidden" };
    project.log_info(format!("Graph call wires {state}"));
    project.bump_graph();
}

fn on_toggle_expand_ifs(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.expand_all_if_blocks = !project.expand_all_if_blocks;
    project.session_dirty = true;
    let state = if project.expand_all_if_blocks {
        "expanded (all ifs)"
    } else {
        "compact (micro ifs folded)"
    };
    project.log_info(format!("Script CFG mode: {state}"));
    project.bump_graph();
}

fn on_zoom_in(
    _: On<Activate>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut view: ResMut<GraphCanvasView>,
) {
    let old_zoom = view.target_zoom;
    let new_zoom = (old_zoom * 1.20).clamp(MIN_ZOOM, MAX_ZOOM);
    zoom_around_anchor(&mut view, &q_vp, None, old_zoom, new_zoom);
}

fn on_zoom_out(
    _: On<Activate>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut view: ResMut<GraphCanvasView>,
) {
    let old_zoom = view.target_zoom;
    let new_zoom = (old_zoom / 1.20).clamp(MIN_ZOOM, MAX_ZOOM);
    zoom_around_anchor(&mut view, &q_vp, None, old_zoom, new_zoom);
}

fn zoom_around_anchor(
    view: &mut GraphCanvasView,
    q_vp: &Query<&ComputedNode, With<GraphViewport>>,
    anchor_override: Option<Vec2>,
    old_zoom: f32,
    new_zoom: f32,
) {
    if (new_zoom - old_zoom).abs() <= f32::EPSILON {
        return;
    }
    let vp_logical = q_vp
        .single()
        .map(|c| c.size() * c.inverse_scale_factor())
        .unwrap_or(Vec2::new(720.0, 340.0));
    let anchor = anchor_override.unwrap_or(vp_logical * 0.5);
    let world_anchor = (anchor - view.target_offset) / old_zoom.max(MIN_ZOOM);
    view.target_zoom = new_zoom;
    view.target_offset = anchor - world_anchor * new_zoom;
}

fn on_zoom_reset(_: On<Activate>, mut view: ResMut<GraphCanvasView>) {
    view.target_zoom = 1.0;
    view.target_offset = Vec2::new(24.0, 20.0);
}

fn on_fit_graph(
    _: On<Activate>,
    project: Res<EditorProject>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut view: ResMut<GraphCanvasView>,
) {
    let graph = active_display_graph(&project);
    if graph.nodes.is_empty() {
        return;
    }
    let mut min_pt = Vec2::splat(f32::MAX);
    let mut max_pt = Vec2::splat(f32::MIN);
    for node in &graph.nodes {
        min_pt = min_pt.min(node.position);
        max_pt = max_pt.max(node.position + Vec2::new(240.0, 160.0));
    }
    let bounds = (max_pt - min_pt).max(Vec2::splat(100.0));
    let vp_size = q_vp
        .single()
        .map(|c| c.size() * c.inverse_scale_factor())
        .unwrap_or(Vec2::new(720.0, 340.0));
    let scale_x = (vp_size.x - 48.0) / bounds.x;
    let scale_y = (vp_size.y - 48.0) / bounds.y;
    view.target_zoom = scale_x.min(scale_y).clamp(MIN_ZOOM, 1.25);
    let center_world = (min_pt + max_pt) * 0.5;
    view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
}

fn on_locate_playing(
    _: On<Activate>,
    time: Res<Time>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let now = time.elapsed_secs_f64();
    let is_double_click = view
        .last_locate_click
        .is_some_and(|prev_t| (now - prev_t) < 0.42);
    view.last_locate_click = if is_double_click { None } else { Some(now) };

    let vp_size = q_vp
        .single()
        .map(|c| c.size() * c.inverse_scale_factor())
        .unwrap_or(Vec2::new(720.0, 340.0));

    let rt_script = runtime_status
        .as_deref()
        .and_then(|s| s.current_script.clone());
    let rt_line = runtime_status.as_deref().and_then(|s| s.current_line);

    if is_double_click {
        let Some(target_script) = rt_script.or_else(|| project.active_tab.clone()) else {
            return;
        };
        let target_line = if runtime_status
            .as_deref()
            .and_then(|s| s.current_script.as_deref())
            == Some(target_script.as_str())
        {
            rt_line
        } else {
            project.selected_command_item().map(|c| c.line)
        };
        project.enter_script_scope(target_script.clone());
        if let Some(line) = target_line {
            project.jump_to_playing_line(&target_script, line);
        }
        let graph = active_display_graph(&project);
        let target_node = target_line
            .and_then(|l| graph.block_for_line(l).and_then(|id| graph.node(id)))
            .or_else(|| graph.nodes.first());
        if let Some(node) = target_node {
            let node_id = node.id.clone();
            let center_world = node.position + Vec2::new(118.0, 64.0);
            view.target_zoom = 1.05;
            view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
            project.select_graph_node(Some(node_id));
            redraw.write(RequestRedraw);
        }
        return;
    }

    // Single-click: same-level smart locate of the currently executing unit:
    // - Script(cur): if playing script differs, switch directly to playing script's Script CFG & focus its playing block.
    // - Folder(cur): if playing script lives in a different folder, switch directly to that folder & focus the script
    //   (or step out to Root if the playing script is a top-level script).
    // - Root: focus the top-level Folder or Script containing the playing script.
    let current_scope = project.graph_scope.clone();
    match current_scope {
        GraphScope::Script(scope_script) => {
            let target_script = if let Some(playing) = rt_script.as_ref()
                && playing != &scope_script
                && project.documents.contains_key(playing)
                && !project.is_ui_script(playing)
            {
                project.enter_script_scope(playing.clone());
                playing.clone()
            } else {
                scope_script
            };
            let is_playing_script = rt_script.as_deref() == Some(target_script.as_str());
            if is_playing_script && let Some(line) = rt_line {
                project.jump_to_playing_line(&target_script, line);
            }
            let graph = active_display_graph(&project);
            let target_node = if is_playing_script
                && let Some(line) = rt_line
                && let Some(block_id) = graph.block_for_line(line)
            {
                graph.node(block_id)
            } else if project.active_tab.as_deref() == Some(target_script.as_str())
                && let Some(sel_line) = project.selected_command_item().map(|c| c.line)
                && let Some(block_id) = graph.block_for_line(sel_line)
            {
                graph.node(block_id)
            } else {
                graph.nodes.first()
            };
            if let Some(node) = target_node {
                let node_id = node.id.clone();
                let center_world = node.position + Vec2::new(118.0, 80.0);
                view.target_zoom = view.target_zoom.clamp(0.85, 1.15);
                view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
                project.select_graph_node(Some(node_id));
                redraw.write(RequestRedraw);
            }
        }
        GraphScope::Folder(cur_folder) => {
            if let Some(playing) = rt_script.as_ref() {
                match nested_story_folder(playing) {
                    Some(playing_folder) if playing_folder != cur_folder => {
                        project.enter_folder_scope(playing_folder);
                    }
                    None => {
                        project.graph_scope = GraphScope::Root;
                        project.log_info("Graph scope: Home");
                        project.session_dirty = true;
                        project.bump_graph();
                    }
                    _ => {}
                }
            }
            let graph = active_display_graph(&project);
            let lookup_script = rt_script.as_deref().or(project.active_tab.as_deref());
            let target_node = lookup_script
                .and_then(|s| graph.node_for_script(s).and_then(|id| graph.node(id)))
                .or_else(|| {
                    project
                        .active_tab
                        .as_deref()
                        .and_then(|s| graph.node_for_script(s).and_then(|id| graph.node(id)))
                });
            if let Some(node) = target_node {
                let node_id = node.id.clone();
                let center_world = node.position + Vec2::new(118.0, 72.0);
                view.target_zoom = view.target_zoom.clamp(0.85, 1.15);
                view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
                project.select_graph_node(Some(node_id));
                redraw.write(RequestRedraw);
            }
        }
        GraphScope::Root => {
            let graph = active_display_graph(&project);
            let lookup_script = rt_script.as_deref().or(project.active_tab.as_deref());
            let target_node = lookup_script
                .and_then(|s| graph.node_for_script(s).and_then(|id| graph.node(id)))
                .or_else(|| {
                    project
                        .active_tab
                        .as_deref()
                        .and_then(|s| graph.node_for_script(s).and_then(|id| graph.node(id)))
                });
            if let Some(node) = target_node {
                let node_id = node.id.clone();
                let center_world = node.position + Vec2::new(118.0, 72.0);
                view.target_zoom = view.target_zoom.clamp(0.85, 1.15);
                view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
                project.select_graph_node(Some(node_id));
                redraw.write(RequestRedraw);
            }
        }
    }
}

fn on_viewport_press(
    press: On<PointerPress>,
    panel_win: PanelWindowQuery,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    mut view: ResMut<GraphCanvasView>,
    mut menu: ResMut<GraphContextMenuState>,
) {
    match press.button {
        PointerButton::Primary | PointerButton::Middle => {
            menu.close();
            view.expanded_portal_target = None;
            view.hovered_portal_channel = None;
            view.multi_selected_nodes.clear();
            view.panning = true;
        }
        PointerButton::Secondary => {
            view.panning = false;
            view.dragging_node = None;
            if let Some((local_pos, world_pos)) = cursor_graph_positions(&panel_win, &q_vp, &view) {
                menu.open_at(local_pos, world_pos, ContextMenuTarget::Canvas);
            }
        }
    }
}

fn on_context_menu_backdrop_press(mut press: On<PointerPress>) {
    // Prevent clicks inside the context menu container from starting canvas pan.
    press.propagate(false);
}

fn cursor_graph_positions(
    panel_win: &PanelWindowQuery,
    q_vp: &Query<(&ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    view: &GraphCanvasView,
) -> Option<(Vec2, Vec2)> {
    let cursor_logical = panel_win.cursor(DetachablePanel::NodeGraph)?;
    let (vp_computed, vp_tf) = q_vp.single().ok()?;
    let inv = vp_computed.inverse_scale_factor();
    let vp_top_left = (vp_tf.to_scale_angle_translation().2 - vp_computed.size() * 0.5) * inv;
    let local_pos = cursor_logical - vp_top_left;
    let world_pos = (local_pos - view.offset) / view.zoom.max(MIN_ZOOM);
    Some((local_pos, world_pos))
}

#[allow(clippy::too_many_arguments)]
fn on_node_card_press(
    mut press: On<PointerPress>,
    cards: Query<(&GraphNodeCard, &GraphNodeAnim)>,
    keys: Res<ButtonInput<KeyCode>>,
    panel_win: PanelWindowQuery,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    time: Res<Time>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
    mut menu: ResMut<GraphContextMenuState>,
) {
    if press.button == PointerButton::Secondary {
        if let Ok((card, _)) = cards.get(press.event_target()) {
            project.select_graph_node(Some(card.node_id.clone()));
            if let Some((local_pos, world_pos)) = cursor_graph_positions(&panel_win, &q_vp, &view) {
                if let Some(folder) = &card.folder_name {
                    menu.open_at(
                        local_pos,
                        world_pos,
                        ContextMenuTarget::FolderNode {
                            folder: folder.clone(),
                        },
                    );
                } else if let Some((start_line, _)) = card.block_line_range
                    && let Some(path) = &card.primary_script
                {
                    menu.open_at(
                        local_pos,
                        world_pos,
                        ContextMenuTarget::BlockNode {
                            path: path.clone(),
                            start_line,
                        },
                    );
                } else if card.block_line_range.is_none()
                    && let Some(path) = &card.primary_script
                {
                    menu.open_at(
                        local_pos,
                        world_pos,
                        ContextMenuTarget::ScriptNode { path: path.clone() },
                    );
                } else {
                    menu.open_at(local_pos, world_pos, ContextMenuTarget::Canvas);
                }
            }
            press.propagate(false);
        }
        return;
    }
    if press.button != PointerButton::Primary {
        return;
    }
    menu.close();
    view.expanded_portal_target = None;
    view.hovered_portal_channel = None;
    if let Ok((card, anim)) = cards.get(press.event_target()) {
        let now = time.elapsed_secs_f64();
        let is_double_click = view
            .last_click
            .as_ref()
            .is_some_and(|(prev_id, prev_t)| prev_id == &card.node_id && (now - *prev_t) < 0.36);

        if is_double_click {
            view.last_click = None;
            view.dragging_node = None;
            view.panning = false;

            if let Some(folder) = &card.folder_name {
                // Level 1 -> Level 2: drill into `Home > Folder`.
                project.enter_folder_scope(folder.clone());
                view.target_offset = Vec2::new(32.0, 58.0);
                view.target_zoom = 0.96;
            } else if let Some((start_line, end_line)) = card.block_line_range {
                // Level 3: double-click a Basic Block to focus camera & jump Command List.
                // If this block is currently executing, jump straight to the active runtime command.
                let vp_size = q_vp
                    .single()
                    .map(|(c, _)| c.size() * c.inverse_scale_factor())
                    .unwrap_or(Vec2::new(720.0, 340.0));
                view.target_zoom = 1.05;
                let center_world = anim.current + Vec2::new(118.0, 64.0);
                view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
                if let Some(script_path) = &card.primary_script {
                    let playing_line = runtime_status.as_deref().and_then(|s| {
                        (s.current_script.as_deref() == Some(script_path.as_str()))
                            .then_some(s.current_line)
                            .flatten()
                            .filter(|&l| card.is_playing || (l >= start_line && l <= end_line))
                    });
                    if let Some(line) = playing_line {
                        project.jump_to_playing_line(script_path, line);
                    } else {
                        project.jump_to_script_line(script_path, start_line);
                    }
                }
            } else if let Some(script_path) = &card.primary_script {
                // Level 1/2 -> Level 3: drill into Script Semantic Basic Block CFG (`Home > ... > Script`).
                project.enter_script_scope(script_path.clone());
                view.target_offset = Vec2::new(32.0, 58.0);
                view.target_zoom = 0.96;
            }
            press.propagate(false);
            return;
        }

        view.last_click = Some((card.node_id.clone(), now));
        view.dragging_node = Some(card.node_id.clone());
        view.panning = false;
        let shift_held = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
        if shift_held {
            if let Some(prev) = project.selected_graph_node.clone() {
                view.multi_selected_nodes.insert(prev);
            }
            if !view.multi_selected_nodes.insert(card.node_id.clone()) {
                view.multi_selected_nodes.remove(&card.node_id);
            }
        } else if !view.multi_selected_nodes.contains(&card.node_id) {
            view.multi_selected_nodes.clear();
        }
        if let Some((start_line, end_line)) = card.block_line_range {
            if let Some(script_path) = &card.primary_script {
                let playing_line = runtime_status.as_deref().and_then(|s| {
                    (s.current_script.as_deref() == Some(script_path.as_str()))
                        .then_some(s.current_line)
                        .flatten()
                        .filter(|&l| card.is_playing || (l >= start_line && l <= end_line))
                });
                if let Some(line) = playing_line {
                    project.jump_to_playing_line(script_path, line);
                } else {
                    project.jump_to_script_line(script_path, start_line);
                }
            }
        } else if let Some(script_path) = &card.primary_script {
            project.open_script(script_path);
        }
        // Apply explicit node selection AFTER open_script / jump_to_script_line so the clicked
        // node in Root, Folder, or Script CFG always stays highlighted.
        project.select_graph_node(Some(card.node_id.clone()));
        press.propagate(false);
    }
}

fn on_node_card_over(
    over: On<PointerOver>,
    mut cards: Query<(&GraphNodeCard, &mut BackgroundColor, &mut BorderColor)>,
) {
    if let Ok((card, mut bg, mut border)) = cards.get_mut(over.event_target()) {
        if !card.is_playing && !card.is_selected {
            *border = BorderColor::all(Color::srgb(0.42, 0.45, 0.50));
        }
        bg.0 = if card.is_folder {
            Color::srgb(0.165, 0.175, 0.192)
        } else {
            Color::srgb(0.18, 0.19, 0.208)
        };
    }
}

fn on_node_card_out(
    out: On<PointerOut>,
    mut cards: Query<(&GraphNodeCard, &mut BackgroundColor, &mut BorderColor)>,
) {
    if let Ok((card, mut bg, mut border)) = cards.get_mut(out.event_target()) {
        let base_border = if card.is_playing {
            colors::GRAPH_NODE_ACTIVE_BORDER
        } else if card.is_selected {
            colors::GRAPH_NODE_SELECTED_BORDER
        } else {
            colors::GRAPH_NODE_BORDER
        };
        *border = BorderColor::all(base_border);
        bg.0 = if card.is_folder {
            colors::GRAPH_FOLDER_BG
        } else {
            colors::GRAPH_NODE_BG
        };
    }
}

fn on_folder_script_press(
    mut press: On<PointerPress>,
    items: Query<&FolderScriptItem>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(item) = items.get(press.event_target()) {
        project.open_script(&item.script_path);
        press.propagate(false);
    }
}

fn on_portal_badge_press(
    mut press: On<PointerPress>,
    badges: Query<&GraphPortalBadge>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(badge) = badges.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let target_script = badge.target_script.clone();
    // Inside Level-3 Script CFG, clicking a cross-script `goto`/`call` portal opens that target script's CFG!
    if matches!(project.graph_scope, GraphScope::Script(_))
        && project.documents.contains_key(&target_script)
        && !project.is_ui_script(&target_script)
    {
        project.enter_script_scope(target_script);
        view.target_offset = Vec2::new(32.0, 58.0);
        view.target_zoom = 0.96;
        return;
    }

    let resolved_node_id = if project.graph.node(&badge.target_node_id).is_some() {
        Some(badge.target_node_id.clone())
    } else {
        project
            .graph
            .node_for_script(&target_script)
            .map(ToString::to_string)
    };

    // If the target node lives at top level, ensure we exit folder/script scope when needed.
    if let Some(target_node_id) = resolved_node_id {
        if project.graph_scope != GraphScope::Root
            && active_display_graph(&project)
                .node(&target_node_id)
                .is_none()
        {
            project.graph_scope = GraphScope::Root;
            project.bump_graph();
        }
        if let Some(node) = project.graph.node(&target_node_id) {
            let vp_size = q_vp
                .single()
                .map(|c| c.size() * c.inverse_scale_factor())
                .unwrap_or(Vec2::new(720.0, 340.0));
            view.target_zoom = 1.0;
            let center_world = node.position + Vec2::new(118.0, 64.0);
            view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
        }
        project.select_graph_node(Some(target_node_id));
    }
    if project.documents.contains_key(&target_script) {
        project.open_script(&target_script);
    }
}

fn on_task_chip_over(
    over: On<PointerOver>,
    q_chips: Query<&BlockTaskChipButton>,
    mut view: ResMut<GraphCanvasView>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if let Ok(chip) = q_chips.get(over.event_target()) {
        if view.hovered_task_handle.as_deref() != Some(chip.handle.as_str()) {
            view.hovered_task_handle = Some(chip.handle.clone());
            redraw.write(RequestRedraw);
        }
    }
}

fn on_task_chip_out(
    out: On<PointerOut>,
    q_chips: Query<&BlockTaskChipButton>,
    mut view: ResMut<GraphCanvasView>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if let Ok(chip) = q_chips.get(out.event_target())
        && view.hovered_task_handle.as_deref() == Some(chip.handle.as_str())
    {
        view.hovered_task_handle = None;
        redraw.write(RequestRedraw);
    }
}

fn on_task_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&BlockTaskChipButton>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = q_chips.get(press.event_target()) {
        project.selected_graph_node = Some(chip.paired_block_id.clone());
        project.select_command(Some(chip.paired_cmd_idx));
        project.pending_scroll_to_command = Some(chip.paired_cmd_idx);
        project.bump();
        press.propagate(false);
    }
}

fn on_wire_portal_over(
    over: On<PointerOver>,
    pills: Query<&GraphWirePortalPill>,
    mut view: ResMut<GraphCanvasView>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if let Ok(pill) = pills.get(over.event_target()) {
        if pill.is_merged_collapsed {
            view.hovered_portal_channel = Some(pill.target_channel_key.clone());
            view.hovered_portal_edge = None;
        } else {
            view.hovered_portal_edge = Some(pill.edge_key);
            view.hovered_portal_channel = None;
        }
        redraw.write(RequestRedraw);
    }
}

fn on_wire_portal_out(
    out: On<PointerOut>,
    pills: Query<&GraphWirePortalPill>,
    mut view: ResMut<GraphCanvasView>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if let Ok(pill) = pills.get(out.event_target()) {
        let mut changed = false;
        if view.hovered_portal_edge == Some(pill.edge_key) {
            view.hovered_portal_edge = None;
            changed = true;
        }
        if view.hovered_portal_channel.as_ref() == Some(&pill.target_channel_key) {
            view.hovered_portal_channel = None;
            changed = true;
        }
        if changed {
            redraw.write(RequestRedraw);
        }
    }
}

fn on_wire_portal_press(
    mut press: On<PointerPress>,
    pills: Query<&GraphWirePortalPill>,
    q_cards: Query<(&GraphNodeCard, &GraphNodeAnim)>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(pill) = pills.get(press.event_target()) else {
        return;
    };
    press.propagate(false);

    // Clicking a collapsed multi-source target pill splits it into individual fanned large pills.
    if pill.is_merged_collapsed {
        view.expanded_portal_target = Some(pill.target_channel_key.clone());
        view.hovered_portal_channel = None;
        view.hovered_portal_edge = None;
        redraw.write(RequestRedraw);
        return;
    }

    view.hovered_portal_edge = None;
    view.hovered_portal_channel = None;
    view.expanded_portal_target = None;
    let target_id = pill.jump_target_node_id.clone();

    let target_pos = q_cards
        .iter()
        .find(|(c, _)| c.node_id == target_id)
        .map(|(_, anim)| anim.target)
        .or_else(|| {
            active_display_graph(&project)
                .node(&target_id)
                .map(|n| n.position)
        });

    if let Some(pos) = target_pos {
        let vp_size = q_vp
            .single()
            .map(|c| c.size() * c.inverse_scale_factor())
            .unwrap_or(Vec2::new(720.0, 340.0));
        view.target_zoom = view.target_zoom.clamp(0.75, 1.10);
        let center_world = pos + Vec2::new(118.0, 64.0);
        view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
    }
    project.select_graph_node(Some(target_id));
    redraw.write(RequestRedraw);
}

fn on_reroute_dot_over(
    mut over: On<PointerOver>,
    dots: Query<&GraphRerouteDot>,
    mut view: ResMut<GraphCanvasView>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok(dot) = dots.get(over.event_target()) else {
        return;
    };
    // Reroute dots sit in empty world space left of the card; do not bubble hover onto the parent card.
    over.propagate(false);
    if dot.portal_count > 0 {
        view.hovered_portal_channel = Some(dot.target_channel_key.clone());
        view.hovered_portal_edge = None;
        redraw.write(RequestRedraw);
    }
}

fn on_reroute_dot_out(
    mut out: On<PointerOut>,
    dots: Query<&GraphRerouteDot>,
    mut view: ResMut<GraphCanvasView>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok(dot) = dots.get(out.event_target()) else {
        return;
    };
    out.propagate(false);
    if view.hovered_portal_channel.as_ref() == Some(&dot.target_channel_key) {
        view.hovered_portal_channel = None;
        redraw.write(RequestRedraw);
    }
}

#[allow(clippy::too_many_arguments)]
fn on_reroute_dot_press(
    mut press: On<PointerPress>,
    dots: Query<&GraphRerouteDot>,
    panel_win: PanelWindowQuery,
    q_cards: Query<(&GraphNodeCard, &GraphNodeAnim)>,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
    mut menu: ResMut<GraphContextMenuState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok(dot) = dots.get(press.event_target()) else {
        return;
    };
    if press.button == PointerButton::Secondary {
        press.propagate(false);
        view.panning = false;
        view.dragging_node = None;
        if let Some((local_pos, world_pos)) = cursor_graph_positions(&panel_win, &q_vp, &view) {
            menu.open_at(local_pos, world_pos, ContextMenuTarget::Canvas);
        }
        return;
    }
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    if dot.portal_count == 0 {
        menu.close();
        view.expanded_portal_target = None;
        view.hovered_portal_channel = None;
        view.multi_selected_nodes.clear();
        view.panning = true;
        return;
    }
    if dot.portal_count >= 2 {
        // Toggle expanded/split large source pills fanning into this Reroute dot.
        if view.expanded_portal_target.as_ref() == Some(&dot.target_channel_key) {
            view.expanded_portal_target = None;
        } else {
            view.expanded_portal_target = Some(dot.target_channel_key.clone());
        }
        view.hovered_portal_channel = None;
        view.hovered_portal_edge = None;
        redraw.write(RequestRedraw);
        return;
    }
    // Single portal attached to a multi-input Reroute dot: jump straight to its source.
    if let Some(target_id) = dot.single_portal_source_id.clone() {
        view.hovered_portal_channel = None;
        view.hovered_portal_edge = None;
        view.expanded_portal_target = None;
        let target_pos = q_cards
            .iter()
            .find(|(c, _)| c.node_id == target_id)
            .map(|(_, anim)| anim.target)
            .or_else(|| {
                active_display_graph(&project)
                    .node(&target_id)
                    .map(|n| n.position)
            });
        if let Some(pos) = target_pos {
            let vp_size = q_vp
                .single()
                .map(|(c, _)| c.size() * c.inverse_scale_factor())
                .unwrap_or(Vec2::new(720.0, 340.0));
            view.target_zoom = view.target_zoom.clamp(0.75, 1.10);
            let center_world = pos + Vec2::new(118.0, 64.0);
            view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
        }
        project.select_graph_node(Some(target_id));
        redraw.write(RequestRedraw);
    }
}

fn on_breadcrumb_home_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    project.graph_scope = GraphScope::Root;
    project.log_info("Graph scope: Home");
    view.target_offset = Vec2::new(24.0, 20.0);
    view.target_zoom = 0.92;
    project.bump_graph();
    press.propagate(false);
}

fn on_breadcrumb_folder_press(
    mut press: On<PointerPress>,
    q_btn: Query<&BreadcrumbFolderButton>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(folder_btn) = q_btn.get(press.event_target()) {
        project.enter_folder_scope(folder_btn.0.clone());
        view.target_offset = Vec2::new(32.0, 58.0);
        view.target_zoom = 0.96;
        press.propagate(false);
    }
}

fn on_minimap_frame_press(
    mut press: On<PointerPress>,
    mut view: ResMut<GraphCanvasView>,
) {
    press.propagate(false);
    if press.button != PointerButton::Primary {
        return;
    }
    view.dragging_minimap = true;
    view.drag_minimap_scale = view.minimap_scale.max(0.0005);
    view.panning = false;
    view.dragging_node = None;
    view.target_offset = view.offset;
}

fn on_minimap_frame_over(_: On<PointerOver>, mut view: ResMut<GraphCanvasView>) {
    view.minimap_frame_hovered = true;
}

fn on_minimap_frame_out(_: On<PointerOut>, mut view: ResMut<GraphCanvasView>) {
    view.minimap_frame_hovered = false;
}

fn on_minimap_surface_press(
    mut press: On<PointerPress>,
    panel_win: PanelWindowQuery,
    q_minimap: Query<(&ComputedNode, &UiGlobalTransform), With<GraphMinimapSurface>>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut view: ResMut<GraphCanvasView>,
) {
    press.propagate(false);
    if press.button != PointerButton::Primary {
        return;
    }
    let Some(cursor_logical) = panel_win.cursor(DetachablePanel::NodeGraph) else {
        return;
    };
    let Ok((mm_computed, mm_tf)) = q_minimap.single() else {
        return;
    };
    let vp_size = q_vp
        .single()
        .map(|c| c.size() * c.inverse_scale_factor())
        .unwrap_or(Vec2::new(720.0, 340.0));

    let (_s, _a, mm_center_phys) = mm_tf.to_scale_angle_translation();
    let mm_top_left_logical =
        (mm_center_phys - mm_computed.size() * 0.5) * mm_computed.inverse_scale_factor();
    let local_pos = cursor_logical - mm_top_left_logical;

    let scale = view.minimap_scale.max(0.0005);
    let world_target = view.minimap_origin + local_pos / scale;
    let zoom = view.zoom.max(MIN_ZOOM);
    let new_offset = vp_size * 0.5 - world_target * zoom;
    view.offset = new_offset;
    view.target_offset = new_offset;
    view.dragging_minimap = true;
    view.drag_minimap_scale = scale;
    view.panning = false;
    view.dragging_node = None;
}

fn handle_graph_shortcuts(
    view_mode: Option<Res<crate::ui::start_screen::AppViewMode>>,
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    editable: Query<(), Or<(With<EditableText>, With<crate::ui::script_editor::CodeEditorSurface>)>>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
    mut menu: ResMut<GraphContextMenuState>,
) {
    if view_mode.as_deref() == Some(&crate::ui::start_screen::AppViewMode::Hub) {
        return;
    }
    if keys.just_pressed(KeyCode::Escape) && view.wire_drag.is_some() {
        view.wire_drag = None;
        return;
    }
    if keys.just_pressed(KeyCode::Escape) && menu.open {
        menu.close();
        return;
    }
    if keys.just_pressed(KeyCode::Escape) && view.expanded_portal_target.is_some() {
        view.expanded_portal_target = None;
        view.hovered_portal_channel = None;
        view.hovered_portal_edge = None;
        return;
    }
    if focus.get().is_some_and(|e| editable.contains(e)) {
        return;
    }
    let no_mod = !keys.any_pressed([
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
        KeyCode::AltLeft,
        KeyCode::AltRight,
    ]);
    if no_mod && keys.just_pressed(KeyCode::KeyF) {
        if let Some(sel_id) = project.selected_graph_node.as_deref() {
            let graph = active_display_graph(&project);
            if let Some(node) = graph.node(sel_id) {
                let vp_size = q_vp
                    .single()
                    .map(|c| c.size() * c.inverse_scale_factor())
                    .unwrap_or(Vec2::new(720.0, 340.0));
                view.target_zoom = view.target_zoom.clamp(0.82, 1.12);
                let center_world = node.position + Vec2::new(118.0, 64.0);
                view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
            }
        }
        return;
    }
    if no_mod && keys.just_pressed(KeyCode::KeyA) {
        let graph = active_display_graph(&project);
        if !graph.nodes.is_empty() {
            let mut min_pt = Vec2::splat(f32::MAX);
            let mut max_pt = Vec2::splat(f32::MIN);
            for node in &graph.nodes {
                min_pt = min_pt.min(node.position);
                max_pt = max_pt.max(node.position + Vec2::new(240.0, 160.0));
            }
            let bounds = (max_pt - min_pt).max(Vec2::splat(100.0));
            let vp_size = q_vp
                .single()
                .map(|c| c.size() * c.inverse_scale_factor())
                .unwrap_or(Vec2::new(720.0, 340.0));
            let scale_x = (vp_size.x - 48.0) / bounds.x;
            let scale_y = (vp_size.y - 48.0) / bounds.y;
            view.target_zoom = scale_x.min(scale_y).clamp(MIN_ZOOM, 1.25);
            let center_world = (min_pt + max_pt) * 0.5;
            view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
        }
        return;
    }
    if keys.just_pressed(KeyCode::Escape) && project.step_up_graph_scope() {
        view.multi_selected_nodes.clear();
        view.target_offset = Vec2::new(24.0, 48.0);
        view.target_zoom = 0.92;
    }
}

fn on_port_drag_over(
    over: On<PointerOver>,
    mut q: Query<(&GraphPortDragHandle, &mut BackgroundColor, &mut BorderColor)>,
) {
    if let Ok((_h, mut bg, mut border)) = q.get_mut(over.event_target()) {
        bg.0 = colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.45);
        *border = BorderColor::all(colors::GRAPH_NODE_SELECTED_BORDER);
    }
}

fn on_port_drag_out(
    out: On<PointerOut>,
    mut q: Query<(&GraphPortDragHandle, &mut BackgroundColor, &mut BorderColor)>,
) {
    if let Ok((h, mut bg, mut border)) = q.get_mut(out.event_target()) {
        bg.0 = colors::GRAPH_BG;
        *border = BorderColor::all(h.base_border);
    }
}

fn on_port_drag_press(
    mut press: On<PointerPress>,
    handles: Query<&GraphPortDragHandle>,
    panel_win: PanelWindowQuery,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    mut view: ResMut<GraphCanvasView>,
    mut menu: ResMut<GraphContextMenuState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(handle) = handles.get(press.event_target()) else {
        return;
    };
    if handle.source_line == 0 {
        return;
    }
    press.propagate(false);
    menu.close();
    view.panning = false;
    view.dragging_node = None;
    view.dragging_minimap = false;

    let local_pos = q_vp
        .single()
        .ok()
        .and_then(|(vp, tf)| {
            let cursor = panel_win.cursor(DetachablePanel::NodeGraph)?;
            let vp_top_left = tf.to_scale_angle_translation().2 - vp.size() * 0.5;
            let inv = vp.inverse_scale_factor();
            let scale = if inv > 0.0 { 1.0 / inv } else { 1.0 };
            Some((cursor * scale - vp_top_left) * inv)
        })
        .unwrap_or(Vec2::ZERO);

    view.wire_drag = Some(WireDragState {
        source_script: handle.source_script.clone(),
        source_node_id: handle.source_node_id.clone(),
        source_port_index: handle.port_index,
        source_line: handle.source_line,
        is_call: handle.is_call,
        start_screen_logical: local_pos,
        cursor_screen_logical: local_pos,
        hovered_target: None,
    });
}

fn on_port_row_press(
    mut press: On<PointerPress>,
    rows: Query<&GraphPortRowMeta>,
    keys: Res<ButtonInput<KeyCode>>,
    panel_win: PanelWindowQuery,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    mut view: ResMut<GraphCanvasView>,
    mut project: ResMut<EditorProject>,
    mut menu: ResMut<GraphContextMenuState>,
) {
    let Ok(meta) = rows.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let alt_held = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    if press.button == PointerButton::Secondary {
        if let Ok((vp, tf)) = q_vp.single()
            && let Some(cursor) = panel_win.cursor(DetachablePanel::NodeGraph)
        {
            let vp_top_left = tf.to_scale_angle_translation().2 - vp.size() * 0.5;
            let inv = vp.inverse_scale_factor();
            let scale = if inv > 0.0 { 1.0 / inv } else { 1.0 };
            let local_pos = (cursor * scale - vp_top_left) * inv;
            let world_pos = (local_pos - view.offset) / view.zoom.max(MIN_ZOOM);
            menu.open_at(
                local_pos,
                world_pos,
                ContextMenuTarget::PortEdge {
                    source_script: meta.source_script.clone(),
                    source_line: meta.source_line,
                    target_script: meta.target_script.clone(),
                    target_node_id: meta.target_node_id.clone(),
                    is_call: meta.is_call,
                    is_unconnected: meta.is_unconnected,
                },
            );
        }
    } else if press.button == PointerButton::Primary {
        menu.close();
        if alt_held && !meta.is_unconnected && meta.source_line > 0 {
            project.set_connection_target_at_line(&meta.source_script, meta.source_line, None);
            return;
        }
        // Pressing an unconnected port row starts dragging immediately AND selects its line.
        if meta.is_unconnected && meta.source_line > 0 {
            project.jump_to_script_line(&meta.source_script, meta.source_line);
            view.panning = false;
            view.dragging_node = None;
            view.dragging_minimap = false;
            let local_pos = q_vp
                .single()
                .ok()
                .and_then(|(vp, tf)| {
                    let cursor = panel_win.cursor(DetachablePanel::NodeGraph)?;
                    let vp_top_left = tf.to_scale_angle_translation().2 - vp.size() * 0.5;
                    let inv = vp.inverse_scale_factor();
                    let scale = if inv > 0.0 { 1.0 / inv } else { 1.0 };
                    Some((cursor * scale - vp_top_left) * inv)
                })
                .unwrap_or(Vec2::ZERO);
            view.wire_drag = Some(WireDragState {
                source_script: meta.source_script.clone(),
                source_node_id: meta.source_node_id.clone(),
                source_port_index: meta.port_index,
                source_line: meta.source_line,
                is_call: meta.is_call,
                start_screen_logical: local_pos,
                cursor_screen_logical: local_pos,
                hovered_target: None,
            });
            return;
        }
        if meta.source_line > 0 {
            project.jump_to_script_line(&meta.source_script, meta.source_line);
        } else if let Some(line) =
            project.find_connection_line(&meta.source_script, &meta.target_script, meta.is_call)
        {
            project.jump_to_script_line(&meta.source_script, line);
        }
    }
}

fn handle_graph_pan_zoom_and_node_drag(
    view_mode: Option<Res<crate::ui::start_screen::AppViewMode>>,
    hover_map: Res<HoverMap>,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    mut motion: MessageReader<MouseMotion>,
    mut wheel: MessageReader<MouseWheel>,
    panel_win: PanelWindowQuery,
    parents: Query<&ChildOf>,
    q_vp: Query<(Entity, &ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    mut view: ResMut<GraphCanvasView>,
    mut project: ResMut<EditorProject>,
    mut sync: ResMut<GraphSyncState>,
    mut menu: ResMut<GraphContextMenuState>,
    mut q_cards: Query<(
        &GraphNodeCard,
        &mut Node,
        &mut GraphNodeAnim,
        &ComputedNode,
        &UiGlobalTransform,
    )>,
) {
    if view_mode.as_deref() == Some(&crate::ui::start_screen::AppViewMode::Hub) {
        motion.clear();
        wheel.clear();
        return;
    }
    let mut mouse_delta = Vec2::ZERO;
    for ev in motion.read() {
        mouse_delta += ev.delta;
    }

    // Handle active drag-to-connect wire authoring before normal pan/node drag.
    if view.wire_drag.is_some() {
        if let Ok((_vp_e, vp_computed, vp_tf)) = q_vp.single() {
            let vp_size = vp_computed.size();
            let vp_top_left = vp_tf.to_scale_angle_translation().2 - vp_size * 0.5;
            let inv = vp_computed.inverse_scale_factor();
            let scale = if inv > 0.0 { 1.0 / inv } else { 1.0 };
            if let Some(cursor_logical) = panel_win.cursor(DetachablePanel::NodeGraph)
            {
                let cursor_phys = cursor_logical * scale;
                let local_logical = (cursor_phys - vp_top_left) * inv;
                let source_node_id = view
                    .wire_drag
                    .as_ref()
                    .map(|d| d.source_node_id.clone())
                    .unwrap_or_default();
                let mut hovered_target: Option<(String, String)> = None;
                for (card, _, _, c_comp, c_tf) in &q_cards {
                    if card.node_id == source_node_id {
                        continue;
                    }
                    let sz = c_comp.size();
                    if sz.x <= 1.0 || sz.y <= 1.0 {
                        continue;
                    }
                    let (c_scale, _, c_center) = c_tf.to_scale_angle_translation();
                    let half = Vec2::new(sz.x * c_scale.x.abs(), sz.y * c_scale.y.abs()) * 0.5
                        + Vec2::splat(10.0 * scale);
                    if (cursor_phys.x - c_center.x).abs() <= half.x
                        && (cursor_phys.y - c_center.y).abs() <= half.y
                    {
                        let target_script = card
                            .primary_script
                            .clone()
                            .or_else(|| card.member_scripts.first().cloned());
                        if let Some(ts) = target_script {
                            hovered_target = Some((card.node_id.clone(), ts));
                            break;
                        }
                    }
                }
                if let Some(drag) = view.wire_drag.as_mut() {
                    drag.cursor_screen_logical = local_logical;
                    drag.hovered_target = hovered_target;
                }
            }
        }

        if !mouse_buttons.pressed(MouseButton::Left) {
            if let Some(drag) = view.wire_drag.take() {
                let world_pos = (drag.cursor_screen_logical - view.offset) / view.zoom.max(MIN_ZOOM);
                if let Some((_, target_script)) = drag.hovered_target {
                    if target_script != drag.source_script && drag.source_line > 0 {
                        project.set_connection_target_at_line(
                            &drag.source_script,
                            drag.source_line,
                            Some(&target_script),
                        );
                    }
                } else if (drag.cursor_screen_logical - drag.start_screen_logical).length() > 28.0
                    && drag.source_line > 0
                {
                    menu.open_at(
                        drag.cursor_screen_logical,
                        world_pos,
                        ContextMenuTarget::ConnectNewScript {
                            source_script: drag.source_script,
                            source_line: drag.source_line,
                            is_call: drag.is_call,
                        },
                    );
                }
            }
        }
        return;
    }

    if !mouse_buttons.pressed(MouseButton::Left) && !mouse_buttons.pressed(MouseButton::Middle) {
        view.panning = false;
        view.dragging_node = None;
        view.dragging_minimap = false;
    } else if !mouse_buttons.pressed(MouseButton::Left) {
        view.dragging_node = None;
        view.dragging_minimap = false;
    }

    // Minimap viewport frame dragging (steady world-space pan using scale locked at press).
    if view.dragging_minimap {
        if mouse_delta != Vec2::ZERO {
            menu.close();
            let zoom = view.zoom.max(MIN_ZOOM);
            let scale = view.drag_minimap_scale.max(0.0005);
            let world_delta = mouse_delta / scale;
            view.offset -= world_delta * zoom;
            view.target_offset = view.offset;
        }
    } else if let Some(node_id) = view.dragging_node.clone() {
        if mouse_delta != Vec2::ZERO {
            menu.close();
            let world_delta = mouse_delta / view.zoom.max(MIN_ZOOM);
            let group_drag = view.multi_selected_nodes.contains(&node_id)
                && view.multi_selected_nodes.len() > 1;
            let mut moved: Vec<(String, Vec2)> = Vec::new();
            for (card, mut style, mut anim, _, _) in &mut q_cards {
                let should_move = if group_drag {
                    view.multi_selected_nodes.contains(&card.node_id)
                } else {
                    card.node_id == node_id
                };
                if should_move {
                    let new_pos = anim.current + world_delta;
                    anim.current = new_pos;
                    anim.target = new_pos;
                    style.left = px(new_pos.x);
                    style.top = px(new_pos.y);
                    moved.push((card.node_id.clone(), new_pos));
                }
            }
            for (moved_id, new_pos) in moved {
                project.set_node_position(moved_id.clone(), new_pos);
                sync.last_rendered_positions.insert(moved_id, new_pos);
                sync.pending_camera_sync = sync.pending_camera_sync.max(1);
            }
        }
    } else if view.panning && mouse_delta != Vec2::ZERO {
        menu.close();
        view.offset += mouse_delta;
        view.target_offset = view.offset;
    }

    // Wheel zoom when cursor hovers inside GraphViewport (smoothly damped toward target).
    let Ok((vp_entity, vp_computed, vp_tf)) = q_vp.single() else {
        return;
    };
    let mut scroll_y = 0.0f32;
    for ev in wheel.read() {
        scroll_y += match ev.unit {
            MouseScrollUnit::Line => ev.y,
            MouseScrollUnit::Pixel => ev.y / 40.0,
        };
    }
    if scroll_y.abs() < f32::EPSILON {
        return;
    }

    let hovered = hover_map.values().any(|map| {
        map.keys().any(|&ent| {
            ent == vp_entity || parents.iter_ancestors(ent).any(|a| a == vp_entity)
        })
    });
    if !hovered {
        return;
    }

    menu.close();
    let old_zoom = view.target_zoom;
    let new_zoom = (old_zoom * (1.0 + scroll_y * 0.12)).clamp(MIN_ZOOM, MAX_ZOOM);
    if (new_zoom - old_zoom).abs() > f32::EPSILON {
        let inv = vp_computed.inverse_scale_factor();
        let vp_logical = vp_computed.size() * inv;
        let anchor = panel_win
            .cursor(DetachablePanel::NodeGraph)
            .map(|cursor| {
                let vp_top_left =
                    (vp_tf.to_scale_angle_translation().2 - vp_computed.size() * 0.5) * inv;
                (cursor - vp_top_left).clamp(Vec2::ZERO, vp_logical)
            })
            .unwrap_or(vp_logical * 0.5);
        let world_anchor = (anchor - view.target_offset) / old_zoom.max(MIN_ZOOM);
        view.target_zoom = new_zoom;
        view.target_offset = anchor - world_anchor * new_zoom;
    }
}

/// Steps coupled camera `(offset, zoom)` damping by `factor`, guaranteeing both components
/// stay linearly coupled and snap together only when screen-space error is sub-pixel everywhere
/// (eliminating the end-of-zoom jump when far away from the origin / entry block).
fn step_coupled_camera_damping(view: &mut GraphCanvasView, factor: f32) -> bool {
    let offset_err = view.offset.distance(view.target_offset);
    let zoom_err = (view.zoom - view.target_zoom).abs();
    let world_dist = (view.offset.length() / view.zoom.max(MIN_ZOOM))
        .max(view.target_offset.length() / view.target_zoom.max(MIN_ZOOM))
        .max(400.0);
    let zoom_pixel_err = zoom_err * world_dist;

    if offset_err > 0.12 || zoom_pixel_err > 0.12 {
        view.offset = view.offset.lerp(view.target_offset, factor);
        view.zoom += (view.target_zoom - view.zoom) * factor;
        true
    } else if view.offset != view.target_offset || view.zoom != view.target_zoom {
        view.offset = view.target_offset;
        view.zoom = view.target_zoom;
        true
    } else {
        false
    }
}

/// Smoothly damps graph camera pan/zoom and auto-layout node card positions at 60/120fps.
fn animate_graph_camera_and_nodes(
    time: Res<Time>,
    mut view: ResMut<GraphCanvasView>,
    mut sync: ResMut<GraphSyncState>,
    mut q_cards: Query<(&GraphNodeCard, &mut Node, &mut GraphNodeAnim)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let dt = time.delta_secs().clamp(0.0, 0.05);
    let factor = 1.0 - (-16.0 * dt).exp();
    let mut animating = step_coupled_camera_damping(&mut view, factor);

    for (card, mut style, mut anim) in &mut q_cards {
        if anim.current.distance(anim.target) > 0.25 {
            anim.current = anim.current.lerp(anim.target, factor);
            style.left = px(anim.current.x);
            style.top = px(anim.current.y);
            sync.last_rendered_positions
                .insert(card.node_id.clone(), anim.current);
            sync.pending_camera_sync = sync.pending_camera_sync.max(1);
            animating = true;
        } else if anim.current != anim.target {
            anim.current = anim.target;
            style.left = px(anim.current.x);
            style.top = px(anim.current.y);
            sync.last_rendered_positions
                .insert(card.node_id.clone(), anim.current);
            sync.pending_camera_sync = sync.pending_camera_sync.max(1);
        }
    }

    if animating || view.hovered_portal_edge.is_some() || view.hovered_portal_channel.is_some() {
        redraw.write(RequestRedraw);
    }
}

#[derive(Clone, Copy, Debug)]
struct MinimapProjection {
    world_origin: Vec2,
    scale: f32,
}

/// Computes the ReactFlow-style dynamic union bounding box projection combining
/// all visible graph nodes AND the active camera viewport rectangle.
///
/// - Zooming out expands `vp_world`, causing the union to expand and nodes to shrink proportionally.
/// - Zooming in clamps the union to the node cluster so nodes stay crisp while the viewport cutout shrinks.
/// - Panning far away expands the union to keep both the node cluster and off-canvas viewport visible.
fn compute_minimap_projection(
    nodes_min: Vec2,
    nodes_max: Vec2,
    vp_world_min: Vec2,
    vp_world_max: Vec2,
) -> MinimapProjection {
    let union_min = nodes_min.min(vp_world_min);
    let union_max = nodes_max.max(vp_world_max);
    let union_size = (union_max - union_min).max(Vec2::splat(120.0));
    let inner_w = (MINIMAP_W - MINIMAP_PAD * 2.0).max(20.0);
    let inner_h = (MINIMAP_H - MINIMAP_PAD * 2.0).max(20.0);
    let scale = (inner_w / union_size.x)
        .min(inner_h / union_size.y)
        .clamp(0.0005, 0.35);
    let union_center = (union_min + union_max) * 0.5;
    let minimap_center = Vec2::new(MINIMAP_W * 0.5, MINIMAP_H * 0.5);
    let world_origin = union_center - minimap_center / scale;
    MinimapProjection {
        world_origin,
        scale,
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn apply_canvas_transform_and_grid(
    theme: Option<Res<crate::theme::ThemeManager>>,
    mut view: ResMut<GraphCanvasView>,
    mut sync: ResMut<GraphSyncState>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut q_world: Query<&mut UiTransform, With<GraphWorldLayer>>,
    mut q_reroutes: Query<&mut UiTransform, (With<GraphRerouteDot>, Without<GraphWorldLayer>)>,
    q_grid: Query<&MaterialNode<GraphGridMaterial>, With<GraphGridSurface>>,
    mut grid_mats: ResMut<Assets<GraphGridMaterial>>,
    mut q_cards_vis: Query<(&GraphNodeCard, &GraphNodeAnim, &ComputedNode, &mut Visibility)>,
    mut q_minimap_nodes: Query<
        (&MinimapNodeRect, &mut Node),
        (Without<GraphMinimapViewportFrame>, Without<MinimapMaskStrip>),
    >,
    mut q_minimap_masks: Query<
        (&MinimapMaskStrip, &mut Node),
        (Without<GraphMinimapViewportFrame>, Without<MinimapNodeRect>),
    >,
    mut q_minimap_vp: Query<
        (
            &mut Node,
            &mut BackgroundColor,
            &mut BorderColor,
            &mut EntityCursor,
        ),
        (
            With<GraphMinimapViewportFrame>,
            Without<MinimapNodeRect>,
            Without<MinimapMaskStrip>,
        ),
    >,
) {
    let (scale_factor, vp_logical) = q_vp
        .single()
        .map(|c| {
            let inv = c.inverse_scale_factor();
            let sf = if inv > 0.0 { 1.0 / inv } else { 1.0 };
            (sf, c.size() * inv)
        })
        .unwrap_or((1.0, Vec2::new(720.0, 340.0)));

    let card_count = q_cards_vis.iter().len();
    let theme_changed = theme.as_ref().is_some_and(|t| t.is_changed());
    let changed = theme_changed
        || sync.pending_camera_sync > 0
        || sync.last_card_count != card_count
        || (sync.last_offset - view.offset).length_squared() > 1e-8
        || (sync.last_zoom - view.zoom).abs() > 1e-7
        || (sync.last_vp_logical - vp_logical).length_squared() > 0.25
        || (sync.last_scale_factor - scale_factor).abs() > 1e-4
        || sync.last_mm_hovered != view.minimap_frame_hovered
        || sync.last_mm_dragging != view.dragging_minimap;

    if !changed {
        return;
    }

    sync.pending_camera_sync = sync.pending_camera_sync.saturating_sub(1);
    sync.last_card_count = card_count;
    sync.last_offset = view.offset;
    sync.last_zoom = view.zoom;
    sync.last_vp_logical = vp_logical;
    sync.last_scale_factor = scale_factor;
    sync.last_mm_hovered = view.minimap_frame_hovered;
    sync.last_mm_dragging = view.dragging_minimap;

    if let Ok(mut tf) = q_world.single_mut() {
        let desired_trans = Val2::px(view.offset.x, view.offset.y);
        let desired_scale = Vec2::splat(view.zoom);
        if tf.translation != desired_trans {
            tf.translation = desired_trans;
        }
        if tf.scale != desired_scale {
            tf.scale = desired_scale;
        }
    }

    let desired_dot_scale = Vec2::splat(reroute_dot_local_scale(view.zoom));
    for mut dot_tf in &mut q_reroutes {
        if dot_tf.scale != desired_dot_scale {
            dot_tf.scale = desired_dot_scale;
        }
    }

    if let Ok(mat_node) = q_grid.single()
        && let Some(mut mat) = grid_mats.get_mut(&mat_node.0)
    {
        if let Some(theme) = theme.as_deref() {
            let desired_minor = color_to_linear_vec4(theme.active.graph_grid_minor);
            let desired_major = color_to_linear_vec4(theme.active.graph_grid_major);
            if mat.minor_color != desired_minor {
                mat.minor_color = desired_minor;
            }
            if mat.major_color != desired_major {
                mat.major_color = desired_major;
            }
        }
        let desired_off = view.offset * scale_factor;
        let desired_spacing = 24.0 * scale_factor;
        if mat.offset.distance_squared(desired_off) > 1e-4
            || (mat.zoom - view.zoom).abs() > 1e-5
            || (mat.spacing - desired_spacing).abs() > 1e-4
        {
            mat.offset = desired_off;
            mat.zoom = view.zoom;
            mat.spacing = desired_spacing;
        }
    }

    // Dynamic union bounding box Minimap update + viewport frustum culling of offscreen cards.
    // Hiding offscreen cards via `Visibility::Hidden` keeps their layout & `UiGlobalTransform`
    // valid for wire endpoint tracking while eliminating ~90% of `prepare_uinodes` / `clip_polygon`
    // CPU & GPU work on large 80+ node graphs.
    let zoom = view.zoom.max(MIN_ZOOM);
    let vp_world_min = -view.offset / zoom;
    let vp_world_sz = vp_logical / zoom;
    let vp_world_max = vp_world_min + vp_world_sz;
    let can_cull = vp_logical.x > 16.0 && vp_logical.y > 16.0;
    let cull_margin = 160.0f32;

    let mut live_positions: std::collections::HashMap<String, Vec2> =
        std::collections::HashMap::new();
    let mut nodes_min = Vec2::splat(f32::MAX);
    let mut nodes_max = Vec2::splat(f32::MIN);
    for (card, anim, computed, mut vis) in &mut q_cards_vis {
        live_positions.insert(card.node_id.clone(), anim.current);
        nodes_min = nodes_min.min(anim.current);
        nodes_max = nodes_max.max(anim.current + Vec2::new(MINIMAP_NODE_W, MINIMAP_NODE_H));

        if can_cull {
            let card_logical = computed.size() * computed.inverse_scale_factor();
            let card_w = if card_logical.x > 10.0 { card_logical.x } else { 244.0 };
            let card_h = if card_logical.y > 10.0 { card_logical.y } else { 240.0 };
            let screen_min = anim.current * view.zoom + view.offset;
            let screen_max = screen_min + Vec2::new(card_w, card_h) * view.zoom;
            let is_dragging = view.dragging_node.as_deref() == Some(card.node_id.as_str());
            let visible = is_dragging
                || (screen_max.x >= -cull_margin
                    && screen_max.y >= -cull_margin
                    && screen_min.x <= vp_logical.x + cull_margin
                    && screen_min.y <= vp_logical.y + cull_margin);
            let desired_vis = if visible {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            };
            if *vis != desired_vis {
                *vis = desired_vis;
            }
        }
    }
    if nodes_min.x > nodes_max.x {
        nodes_min = vp_world_min;
        nodes_max = vp_world_max;
    }

    let proj = compute_minimap_projection(nodes_min, nodes_max, vp_world_min, vp_world_max);
    view.minimap_origin = proj.world_origin;
    view.minimap_scale = proj.scale;

    // 1. Live-reposition & rescale every node silhouette in the Minimap (mutating only if changed).
    for (mm_rect, mut style) in &mut q_minimap_nodes {
        let world_pos = live_positions
            .get(mm_rect.node_id.as_str())
            .copied()
            .unwrap_or(mm_rect.fallback_pos);
        let mm_pos = (world_pos - proj.world_origin) * proj.scale;
        let w = (MINIMAP_NODE_W * proj.scale).max(3.0);
        let h = (MINIMAP_NODE_H * proj.scale).max(2.0);
        let dl = px(mm_pos.x);
        let dt = px(mm_pos.y);
        let dw = px(w);
        let dh = px(h);
        if style.left != dl || style.top != dt || style.width != dw || style.height != dh {
            style.left = dl;
            style.top = dt;
            style.width = dw;
            style.height = dh;
        }
    }

    // 2. Compute exact viewport cutout rectangle inside the Minimap.
    let raw_tl = (vp_world_min - proj.world_origin) * proj.scale;
    let raw_sz = vp_world_sz * proj.scale;
    let rw = raw_sz.x.clamp(12.0, MINIMAP_W);
    let rh = raw_sz.y.clamp(8.0, MINIMAP_H);
    let rx = raw_tl.x.clamp(0.0, (MINIMAP_W - rw).max(0.0));
    let ry = raw_tl.y.clamp(0.0, (MINIMAP_H - rh).max(0.0));

    // 3. Position the 4 inverted dark mask strips around the clear viewport cutout.
    for (&strip, mut style) in &mut q_minimap_masks {
        let (dl, dt, dw, dh) = match strip {
            MinimapMaskStrip::Top => (px(0.0), px(0.0), px(MINIMAP_W), px(ry.max(0.0))),
            MinimapMaskStrip::Bottom => {
                let top = (ry + rh).min(MINIMAP_H);
                (px(0.0), px(top), px(MINIMAP_W), px((MINIMAP_H - top).max(0.0)))
            }
            MinimapMaskStrip::Left => (px(0.0), px(ry), px(rx.max(0.0)), px(rh)),
            MinimapMaskStrip::Right => {
                let left = (rx + rw).min(MINIMAP_W);
                (px(left), px(ry), px((MINIMAP_W - left).max(0.0)), px(rh))
            }
        };
        if style.left != dl || style.top != dt || style.width != dw || style.height != dh {
            style.left = dl;
            style.top = dt;
            style.width = dw;
            style.height = dh;
        }
    }

    // 4. Update the draggable viewport cutout frame sitting cleanly over the clear region.
    if let Ok((mut frame, mut bg, mut border, mut cursor)) = q_minimap_vp.single_mut() {
        let dl = px(rx);
        let dt = px(ry);
        let dw = px(rw);
        let dh = px(rh);
        if frame.left != dl || frame.top != dt || frame.width != dw || frame.height != dh {
            frame.left = dl;
            frame.top = dt;
            frame.width = dw;
            frame.height = dh;
        }

        let (desired_bg, desired_border, desired_cursor) = if view.dragging_minimap {
            (
                Color::srgba(0.95, 0.97, 1.0, 0.10),
                BorderColor::all(Color::srgba(1.0, 1.0, 1.0, 0.85)),
                EntityCursor::System(SystemCursorIcon::Grabbing),
            )
        } else if view.minimap_frame_hovered {
            (
                Color::srgba(0.95, 0.97, 1.0, 0.05),
                BorderColor::all(Color::srgba(0.88, 0.94, 1.0, 0.65)),
                EntityCursor::System(SystemCursorIcon::Grab),
            )
        } else {
            (
                Color::NONE,
                BorderColor::all(Color::srgba(0.78, 0.84, 0.94, 0.35)),
                EntityCursor::System(SystemCursorIcon::Grab),
            )
        };
        if bg.0 != desired_bg {
            bg.0 = desired_bg;
        }
        if *border != desired_border {
            *border = desired_border;
        }
        if *cursor != desired_cursor {
            *cursor = desired_cursor;
        }
    }
}

/// Subtle breathing border pulse on the currently executing Story Graph node
/// and smooth wire dash animation ticking while the window is focused.
fn animate_playing_node_pulse(
    view_mode: Option<Res<crate::ui::start_screen::AppViewMode>>,
    time: Res<Time>,
    panel_win: PanelWindowQuery,
    mut q_cards: Query<(&GraphNodeCard, &Visibility, &mut BorderColor)>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut last_tick: Local<f32>,
) {
    if view_mode.as_deref() == Some(&crate::ui::start_screen::AppViewMode::Hub) {
        return;
    }
    let focused = panel_win
        .window(DetachablePanel::NodeGraph)
        .is_some_and(|w| w.focused)
        || panel_win.primary_window().is_some_and(|w| w.focused);
    if !focused {
        return;
    }
    let now = time.elapsed_secs();
    // Pace idle breathing pulse & flowing wire dash animation to ~30 Hz without pegging GPU.
    if (now - *last_tick) < (1.0 / 30.0) {
        return;
    }
    let pulse = 0.72 + 0.28 * (now * 3.0).sin();
    let mut needs_animation_tick = false;
    for (card, vis, mut border) in &mut q_cards {
        if *vis == Visibility::Hidden {
            continue;
        }
        if card.is_playing {
            needs_animation_tick = true;
            let c = colors::GRAPH_NODE_ACTIVE_BORDER.to_srgba();
            *border = BorderColor::all(Color::srgba(
                (c.red * (0.85 + 0.20 * pulse)).min(1.0),
                (c.green * (0.85 + 0.20 * pulse)).min(1.0),
                (c.blue * (0.85 + 0.20 * pulse)).min(1.0),
                0.78 + 0.22 * pulse,
            ));
        } else if card.is_selected {
            // Selected nodes animate connected wire dashes & traveling highlight pulses.
            needs_animation_tick = true;
        }
    }
    if needs_animation_tick {
        *last_tick = now;
        redraw.write(RequestRedraw);
    }
}

fn active_display_graph(project: &EditorProject) -> StoryGraph {
    let mut graph = match &project.graph_scope {
        GraphScope::Root => project.graph.clone(),
        GraphScope::Folder(folder) => build_folder_subgraph_cached(
            |p| project.documents.get(p).map(|d| d.source.as_str()),
            &project.graph_cache,
            folder,
            &project.startup_script,
            &project.script_may_return,
            project.positions_for_scope(&project.graph_scope),
        ),
        GraphScope::Script(path) => {
            let src = project
                .documents
                .get(path)
                .map(|d| d.source.as_str())
                .unwrap_or("");
            build_script_cfg_graph(
                path,
                src,
                project.expand_all_if_blocks,
                &project.script_may_return,
            )
        }
    };
    if project.graph_scope != GraphScope::Root
        && let Some(saved) = project.positions_for_scope(&project.graph_scope)
    {
        for node in &mut graph.nodes {
            if let Some(&pos) = saved.get(&node.id) {
                node.position = pos;
            }
        }
    }
    graph
}

#[derive(SystemParam)]
struct GraphLayerEntities<'w, 's> {
    world: Query<'w, 's, Entity, With<GraphWorldLayer>>,
    groups: Query<'w, 's, Entity, With<GraphGroupLayer>>,
    wires: Query<'w, 's, Entity, With<GraphWireLayer>>,
    portals: Query<'w, 's, Entity, With<GraphWirePortalLayer>>,
}

fn rebuild_graph_ui_on_change(
    workspace_tab: Option<Res<WorkbenchWorkspaceTab>>,
    multi_window: Option<Res<MultiWindowManager>>,
    project: Res<EditorProject>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    mut sync: ResMut<GraphSyncState>,
    mut view: ResMut<GraphCanvasView>,
    layers: GraphLayerEntities,
    mut q_breadcrumbs: Query<(Entity, &mut Node), With<GraphBreadcrumbBar>>,
    q_minimap: Query<Entity, With<GraphMinimapSurface>>,
    mut q_call_toggle_icon: Query<
        &mut TextColor,
        (With<ShowCallWiresIcon>, Without<ExpandIfsToggleIcon>),
    >,
    mut q_ifs_toggle_icon: Query<
        &mut TextColor,
        (With<ExpandIfsToggleIcon>, Without<ShowCallWiresIcon>),
    >,
    mut wire_materials: ResMut<Assets<ConnectionMaterial>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    let graph_visible = workspace_tab
        .as_deref()
        .copied()
        .unwrap_or(WorkbenchWorkspaceTab::Story)
        == WorkbenchWorkspaceTab::Story
        || multi_window
            .as_deref()
            .is_some_and(|mw| mw.is_detached(DetachablePanel::NodeGraph));
    if !graph_visible {
        return;
    }
    if sync.last_graph_revision == project.graph_revision {
        return;
    }
    let Ok(world_entity) = layers.world.single() else {
        return;
    };
    let Ok(group_layer_entity) = layers.groups.single() else {
        return;
    };
    let Ok(wire_layer_entity) = layers.wires.single() else {
        return;
    };
    let Ok(portal_layer_entity) = layers.portals.single() else {
        return;
    };
    let runtime_script = runtime_status
        .as_deref()
        .and_then(|s| s.current_script.clone());
    let runtime_line = runtime_status.as_deref().and_then(|s| s.current_line);
    let in_script_scope = matches!(project.graph_scope, GraphScope::Script(_));

    sync.last_graph_revision = project.graph_revision;
    sync.last_selected_node = project.selected_graph_node.clone();
    sync.last_selected_cmd = project.selected_command;
    sync.last_active_tab = project.active_tab.clone();
    sync.last_runtime_script = runtime_script.clone();
    sync.last_runtime_line = runtime_line;
    // Run camera/cull sync for 3 frames so it executes both after Commands flush AND after layout.
    sync.pending_camera_sync = 3;
    redraw.write(RequestRedraw);

    if let Ok(mut icon_color) = q_call_toggle_icon.single_mut() {
        icon_color.0 = if project.show_call_wires {
            colors::CALL_CYAN
        } else {
            colors::TEXT_MUTED
        };
    }
    if let Ok(mut icon_color) = q_ifs_toggle_icon.single_mut() {
        icon_color.0 = if project.expand_all_if_blocks {
            colors::PAUSE_AMBER
        } else {
            colors::TEXT_MUTED
        };
    }

    let display_graph = active_display_graph(&project);

    // 0. Update floating 3-level Breadcrumbs bar (`Home > Folder > Script`).
    if let Ok((bc_entity, mut bc_node)) = q_breadcrumbs.single_mut() {
        commands.entity(bc_entity).despawn_children();
        match &project.graph_scope {
            GraphScope::Root => {
                bc_node.display = Display::None;
            }
            GraphScope::Folder(folder) => {
                bc_node.display = Display::Flex;
                let home_btn = spawn_breadcrumb_home(&mut commands);
                let sep = spawn_breadcrumb_sep(&mut commands);
                let folder_lbl = commands
                    .spawn_scene(bsn! {
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(4),
                        }
                        Children [
                            @{icons::icon(Icon::FolderOpen, 11.5, colors::GRAPH_NODE_SELECTED_BORDER)}
                            --
                            Text({folder.clone()})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::GRAPH_NODE_SELECTED_BORDER})
                        ]
                    })
                    .id();
                commands
                    .entity(bc_entity)
                    .add_children(&[home_btn, sep, folder_lbl]);
            }
            GraphScope::Script(path) => {
                bc_node.display = Display::Flex;
                let home_btn = spawn_breadcrumb_home(&mut commands);
                commands.entity(bc_entity).add_child(home_btn);

                if let Some(folder) = nested_story_folder(path) {
                    let sep1 = spawn_breadcrumb_sep(&mut commands);
                    let folder_btn = commands
                        .spawn_scene(bsn! {
                            Node {
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(4),
                                padding: UiRect::axes(px(5), px(2)),
                                border_radius: BorderRadius::all(px(3)),
                            }
                            BackgroundColor({colors::GRAPH_PORT_BG})
                            BreadcrumbFolderButton({folder.clone()})
                            Tooltip("Up to Folder Graph (Esc)")
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_breadcrumb_folder_press)
                            Children [
                                @{icons::icon(Icon::Folder, 11.0, colors::PAUSE_AMBER)}
                                --
                                Text({folder})
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                                    font_size: FontSize::Px(11.0),
                                }
                                TextColor({colors::TEXT_PRIMARY})
                            ]
                        })
                        .id();
                    commands.entity(bc_entity).add_children(&[sep1, folder_btn]);
                }

                let sep2 = spawn_breadcrumb_sep(&mut commands);
                let script_name = display_script_name(path);
                let script_lbl = commands
                    .spawn_scene(bsn! {
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(4),
                        }
                        Children [
                            @{icons::icon(Icon::Layers, 11.5, colors::GRAPH_NODE_SELECTED_BORDER)}
                            --
                            Text({script_name})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::GRAPH_NODE_SELECTED_BORDER})
                        ]
                    })
                    .id();
                commands.entity(bc_entity).add_children(&[sep2, script_lbl]);
            }
        }
    }

    commands.entity(world_entity).despawn_children();
    commands.entity(group_layer_entity).despawn_children();
    commands.entity(wire_layer_entity).despawn_children();
    commands.entity(portal_layer_entity).despawn_children();
    view.hovered_portal_edge = None;
    view.hovered_portal_channel = None;
    view.expanded_portal_target = None;

    // 0. Spawn non-blocking translucent loop/group backdrop frames (outermost first).
    for (g_idx, group) in display_graph.groups.iter().enumerate() {
        let mut max_nested_depth = group.depth;
        for (other_idx, other) in display_graph.groups.iter().enumerate() {
            if other_idx != g_idx
                && other.depth > group.depth
                && other
                    .member_node_ids
                    .iter()
                    .all(|id| group.member_node_ids.contains(id))
            {
                max_nested_depth = max_nested_depth.max(other.depth);
            }
        }
        let extra_nesting_levels = max_nested_depth.saturating_sub(group.depth);
        let accent = match group.kind {
            GraphGroupKind::Loop => colors::CALL_CYAN,
        };
        let fill_alpha = (0.055 + group.depth as f32 * 0.03).min(0.16);
        let border_alpha = (0.36 + group.depth as f32 * 0.12).min(0.72);
        let title_text = group.title.clone();
        let frame = commands
            .spawn_scene(bsn! {
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: px(10),
                    height: px(10),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::FlexStart,
                    padding: UiRect::all(px(6)),
                    border: UiRect::all(px(1.5)),
                    border_radius: BorderRadius::all(px(10)),
                }
                Visibility::Hidden
                BackgroundColor({accent.with_alpha(fill_alpha)})
                BorderColor::all(accent.with_alpha(border_alpha))
                Pickable::IGNORE
                GraphGroupFrameView {
                    extra_nesting_levels: {extra_nesting_levels},
                    member_node_ids: {group.member_node_ids.clone()},
                }
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(5),
                        padding: UiRect::axes(px(7), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
                    }
                    BackgroundColor({Color::srgba(0.09, 0.115, 0.14, 0.86)})
                    BorderColor::all(accent.with_alpha(0.45))
                    GraphGroupBadge
                    Pickable::IGNORE
                    Children [
                        Text({String::from(Icon::Repeat.unicode())})
                        TextFont {
                            font: FontSourceTemplate::Handle(icons::LUCIDE_FONT),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({accent})
                        icons::LucideIconGlyph
                        GraphGroupLabel { base_size: 11.0 }
                        Pickable::IGNORE
                        --
                        Text({title_text})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({accent})
                        GraphGroupLabel { base_size: 10.5 }
                        Pickable::IGNORE
                    ]
                ]
            })
            .id();
        commands.entity(group_layer_entity).add_child(frame);
    }

    let active_cmd_line = if let GraphScope::Script(ref scope_path) = project.graph_scope
        && project.active_tab.as_deref() == Some(scope_path.as_str())
    {
        project.selected_command_item().map(|c| c.line)
    } else {
        None
    };
    let selected_block_from_cmd = active_cmd_line.and_then(|l| display_graph.block_for_line(l));
    let playing_block_from_rt = if let GraphScope::Script(ref scope_path) = project.graph_scope
        && runtime_script.as_deref() == Some(scope_path.as_str())
    {
        runtime_line.and_then(|l| display_graph.block_for_line(l))
    } else {
        None
    };

    // 1. Spawn Script, Folder, or Level-3 Basic Block node cards inside GraphWorldLayer.
    let explicit_sel_in_scope = project
        .selected_graph_node
        .as_deref()
        .is_some_and(|sel| display_graph.node(sel).is_some());
    let scope_doc = match &project.graph_scope {
        GraphScope::Script(path) => project.documents.get(path),
        _ => None,
    };
    let scope_playing_line = match &project.graph_scope {
        GraphScope::Script(path) if runtime_script.as_deref() == Some(path.as_str()) => {
            runtime_line
        }
        _ => None,
    };
    let mut input_anchors: std::collections::BTreeMap<(String, Option<String>), (Entity, bool, f32)> =
        std::collections::BTreeMap::new();
    for node in &display_graph.nodes {
        let is_selected = if in_script_scope {
            if explicit_sel_in_scope {
                project.selected_graph_node.as_deref() == Some(node.id.as_str())
            } else {
                selected_block_from_cmd == Some(node.id.as_str())
            }
        } else {
            project.selected_graph_node.as_deref() == Some(node.id.as_str())
        };
        let is_playing = match &node.kind {
            GraphNodeKind::Script { path } => runtime_script.as_deref() == Some(path.as_str()),
            GraphNodeKind::Folder { scripts, .. } => runtime_script
                .as_deref()
                .is_some_and(|rs| scripts.iter().any(|s| s == rs)),
            GraphNodeKind::Block { .. } => playing_block_from_rt == Some(node.id.as_str()),
        };
        let start_pos = sync
            .last_rendered_positions
            .get(&node.id)
            .copied()
            .unwrap_or(node.position);
        sync.last_rendered_positions
            .insert(node.id.clone(), start_pos);
        let card = spawn_graph_node_card(
            &mut commands,
            node,
            start_pos,
            project.active_tab.as_deref(),
            is_selected,
            is_playing,
            project.show_call_wires || in_script_scope,
            scope_doc,
            project.selected_command,
            scope_playing_line,
            &mut input_anchors,
        );
        commands.entity(world_entity).add_child(card);
    }

    // 2. Spawn GPU cubic Bezier wire nodes inside GraphWireLayer + paired portal stubs/pills.
    let node_titles: std::collections::HashMap<&str, &str> = display_graph
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.title.as_str()))
        .collect();

    let mut incoming_target_counts: std::collections::BTreeMap<(String, String), usize> =
        std::collections::BTreeMap::new();

    for (edge_key, edge) in display_graph.edges.iter().enumerate() {
        if !in_script_scope && edge.is_call && !edge.is_sequence_chain && !project.show_call_wires {
            continue;
        }
        *incoming_target_counts
            .entry((edge.target_node_id.clone(), edge.target_script.clone()))
            .or_default() += 1;
        let highlighted = project.selected_graph_node.as_deref().is_some_and(|sel| {
            sel == edge.source_node_id || sel == edge.target_node_id
        });
        let (color, width, dash_count, dash_ratio) =
            wire_style_params(edge.is_call, edge.conditional, highlighted, 220.0, 1.0, 1.0);
        let mat_handle = wire_materials.add(ConnectionMaterial {
            color,
            width,
            dash_count,
            dash_ratio,
            ..default()
        });
        let wire = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                    ..default()
                },
                Visibility::Hidden,
                MaterialNode(mat_handle),
                Pickable::IGNORE,
                GraphWireView {
                    edge_key,
                    role: WireRole::Full,
                    source_node_id: edge.source_node_id.clone(),
                    source_port_index: edge.source_port_index,
                    target_node_id: edge.target_node_id.clone(),
                    target_script: edge.target_script.clone(),
                    conditional: edge.conditional,
                    is_call: edge.is_call,
                    was_truncated: false,
                },
            ))
            .id();
        commands.entity(wire_layer_entity).add_child(wire);

        // Paired source & target fading stubs used when this wire is auto-truncated.
        for (role, fade_end) in [
            (WireRole::PortalSourceStub, 1.0_f32),
            (WireRole::PortalTargetStub, -1.0_f32),
        ] {
            let stub_mat = wire_materials.add(ConnectionMaterial {
                color,
                width,
                dash_count: 0.0,
                dash_ratio,
                fade_end,
                ..default()
            });
            let stub = commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0),
                        top: px(0),
                        width: percent(100),
                        height: percent(100),
                        ..default()
                    },
                    Visibility::Hidden,
                    MaterialNode(stub_mat),
                    Pickable::IGNORE,
                    GraphWireView {
                        edge_key,
                        role,
                        source_node_id: edge.source_node_id.clone(),
                        source_port_index: edge.source_port_index,
                        target_node_id: edge.target_node_id.clone(),
                        target_script: edge.target_script.clone(),
                        conditional: edge.conditional,
                        is_call: edge.is_call,
                        was_truncated: false,
                    },
                ))
                .id();
            commands.entity(wire_layer_entity).add_child(stub);
        }

        // Paired interactive Portal pills (hidden via Display::None unless this wire is truncated).
        let src_title = node_titles
            .get(edge.source_node_id.as_str())
            .copied()
            .unwrap_or(edge.source_node_id.as_str());
        let dst_title = node_titles
            .get(edge.target_node_id.as_str())
            .copied()
            .unwrap_or(edge.target_node_id.as_str());
        let src_partner_label = truncate_portal_label(dst_title, 11);
        let dst_partner_label = truncate_portal_label(src_title, 11);
        let default_accent = PORTAL_PALETTE[edge_key % PORTAL_PALETTE.len()];

        // Source-end pill: [ ●  1 → target ]
        let src_pill = commands
            .spawn_scene(bsn! {
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    height: px(20),
                    display: Display::None,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(5),
                    padding: UiRect::axes(px(6), px(0)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(10)),
                }
                BackgroundColor({Color::srgba(0.11, 0.125, 0.148, 0.94)})
                BorderColor::all(default_accent.with_alpha(0.68))
                GraphWirePortalPill {
                    edge_key: {edge_key},
                    is_source_end: true,
                    jump_target_node_id: {edge.target_node_id.clone()},
                    target_channel_key: {(edge.target_node_id.clone(), edge.target_script.clone())},
                    is_merged_collapsed: false,
                }
                Tooltip("Jump to Target Node")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_wire_portal_over)
                on(on_wire_portal_out)
                on(on_wire_portal_press)
                Children [
                    Node {
                        width: px(8),
                        height: px(8),
                        flex_shrink: 0.0,
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({default_accent})
                    PortalPillDot { edge_key: {edge_key} }
                    Pickable::IGNORE
                    --
                    Text({format!("→ {src_partner_label}")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_PRIMARY.with_alpha(0.92)})
                    PortalPillText {
                        edge_key: {edge_key},
                        is_source_end: true,
                        is_call: {edge.is_call},
                        partner_label: {src_partner_label},
                    }
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(portal_layer_entity).add_child(src_pill);

        // Target-end pill: [ source ← 1  ● ]
        let dst_pill = commands
            .spawn_scene(bsn! {
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    height: px(20),
                    display: Display::None,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(5),
                    padding: UiRect::axes(px(6), px(0)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(10)),
                }
                BackgroundColor({Color::srgba(0.11, 0.125, 0.148, 0.94)})
                BorderColor::all(default_accent.with_alpha(0.68))
                GraphWirePortalPill {
                    edge_key: {edge_key},
                    is_source_end: false,
                    jump_target_node_id: {edge.source_node_id.clone()},
                    target_channel_key: {(edge.target_node_id.clone(), edge.target_script.clone())},
                    is_merged_collapsed: false,
                }
                Tooltip("Jump to Source Node")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_wire_portal_over)
                on(on_wire_portal_out)
                on(on_wire_portal_press)
                Children [
                    Text({format!("{dst_partner_label} ←")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_PRIMARY.with_alpha(0.92)})
                    PortalPillText {
                        edge_key: {edge_key},
                        is_source_end: false,
                        is_call: {edge.is_call},
                        partner_label: {dst_partner_label},
                    }
                    Pickable::IGNORE
                    --
                    Node {
                        width: px(8),
                        height: px(8),
                        flex_shrink: 0.0,
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({default_accent})
                    PortalPillDot { edge_key: {edge_key} }
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(portal_layer_entity).add_child(dst_pill);
    }

    // 2a. Spawn a Blender-style Reroute Node (circular dot + single trunk wire) for every
    //     target input anchor receiving >= 2 incoming edges.
    //     Parenting `GraphRerouteDot` directly under the target `GraphInputPortAnchor` inside
    //     `GraphWorldLayer` positions it strictly in graph world coordinates (linear zoom scaling
    //     across MIN_ZOOM..=MAX_ZOOM) and lets `UiSystems::Layout` compute its exact `UiGlobalTransform`
    //     on the same frame as `GraphWorldLayer` pan/zoom, card drags, and `ConnectionMaterial` wires.
    let initial_dot_scale = reroute_dot_local_scale(view.zoom);
    for (ch_idx, (channel_key, count)) in incoming_target_counts.into_iter().enumerate() {
        if count < 2 {
            continue;
        }
        let Some(&(anchor_entity, is_folder_row, card_border_px)) = input_anchors
            .get(&(channel_key.0.clone(), Some(channel_key.1.clone())))
            .or_else(|| input_anchors.get(&(channel_key.0.clone(), None)))
        else {
            continue;
        };
        let trunk_mat = wire_materials.add(ConnectionMaterial::default());
        let trunk = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                    ..default()
                },
                Visibility::Hidden,
                MaterialNode(trunk_mat),
                Pickable::IGNORE,
                GraphWireView {
                    edge_key: usize::MAX / 4 + ch_idx,
                    role: WireRole::RerouteTrunk,
                    source_node_id: String::new(),
                    source_port_index: 0,
                    target_node_id: channel_key.0.clone(),
                    target_script: channel_key.1.clone(),
                    conditional: false,
                    is_call: false,
                    was_truncated: false,
                },
            ))
            .id();
        commands.entity(wire_layer_entity).add_child(trunk);

        let target_node_id = channel_key.0.clone();
        let reroute_dot = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    width: px(REROUTE_DOT_WORLD_SIZE),
                    height: px(REROUTE_DOT_WORLD_SIZE),
                    display: Display::Flex,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border: UiRect::all(px(REROUTE_DOT_WORLD_BORDER)),
                    border_radius: BorderRadius::all(px(REROUTE_DOT_WORLD_SIZE * 0.5)),
                    ..default()
                },
                LayoutConfig {
                    use_rounding: false,
                },
                UiTransform {
                    translation: Val2::px(
                        reroute_dot_offset_from_anchor_center_x(is_folder_row, card_border_px),
                        0.0,
                    ),
                    scale: Vec2::splat(initial_dot_scale),
                    ..default()
                },
                BackgroundColor(Color::srgba(0.14, 0.155, 0.18, 0.96)),
                BorderColor::all(colors::WIRE_DIRECT),
                GraphRerouteDot {
                    target_channel_key: channel_key,
                    target_node_id,
                    is_folder_row,
                    portal_count: 0,
                    single_portal_source_id: None,
                },
                EntityCursor::System(SystemCursorIcon::Default),
            ))
            .observe(on_reroute_dot_over)
            .observe(on_reroute_dot_out)
            .observe(on_reroute_dot_press)
            .id();
        commands.entity(anchor_entity).add_child(reroute_dot);
    }

    // 2c. Always spawn one reusable live GPU preview wire for interactive drag-to-connect authoring.
    let preview_mat = wire_materials.add(ConnectionMaterial::default());
    let preview_wire = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                width: percent(100),
                height: percent(100),
                ..default()
            },
            Visibility::Hidden,
            MaterialNode(preview_mat),
            Pickable::IGNORE,
            GraphWireView {
                edge_key: usize::MAX - 1,
                role: WireRole::DragPreview,
                source_node_id: String::new(),
                source_port_index: 0,
                target_node_id: String::new(),
                target_script: String::new(),
                conditional: false,
                is_call: false,
                was_truncated: false,
            },
        ))
        .id();
    commands.entity(wire_layer_entity).add_child(preview_wire);

    // 2a-bis. In Level-3 Script CFG, spawn hover/select-only dashed Bezier overlay wires for
    //         strictly cross-block deferred async task links (`let t = ...` -> `t.await()`).
    view.selected_task_handle = project.selected_command.and_then(|sel_cmd| {
        display_graph
            .cross_block_tasks
            .iter()
            .find(|l| l.producer_cmd_idx == sel_cmd || l.consumer_cmd_idx == sel_cmd)
            .map(|l| l.handle.clone())
    });
    for (link_idx, link) in display_graph.cross_block_tasks.iter().enumerate() {
        let task_mat = wire_materials.add(ConnectionMaterial::default());
        let task_wire = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                    ..default()
                },
                Visibility::Hidden,
                MaterialNode(task_mat),
                Pickable::IGNORE,
                GraphWireView {
                    edge_key: link_idx,
                    role: WireRole::AsyncTaskLink,
                    source_node_id: link.producer_block_id.clone(),
                    source_port_index: link.color_index,
                    target_node_id: link.consumer_block_id.clone(),
                    target_script: link.handle.clone(),
                    conditional: true,
                    is_call: true,
                    was_truncated: false,
                },
            ))
            .id();
        commands.entity(wire_layer_entity).add_child(task_wire);
    }

    // 2b. In Level-3 Script CFG, spawn fading outward exit rays for blocks that jump/call external scripts.
    if in_script_scope {
        let mut exit_key = usize::MAX / 2;
        for node in &display_graph.nodes {
            for port in &node.outgoing_ports {
                if !port.is_entry_target {
                    continue;
                }
                exit_key += 1;
                let highlighted = project.selected_graph_node.as_deref() == Some(node.id.as_str());
                let (color, width, dash_count, dash_ratio) =
                    wire_style_params(port.is_call, port.conditional, highlighted, 140.0, 1.0, 1.0);
                let mat_handle = wire_materials.add(ConnectionMaterial {
                    color,
                    width,
                    dash_count,
                    dash_ratio,
                    fade_end: 1.0,
                    ..default()
                });
                let wire = commands
                    .spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0),
                            top: px(0),
                            width: percent(100),
                            height: percent(100),
                            ..default()
                        },
                        Visibility::Hidden,
                        MaterialNode(mat_handle),
                        Pickable::IGNORE,
                        GraphWireView {
                            edge_key: exit_key,
                            role: WireRole::ExternalExit,
                            source_node_id: node.id.clone(),
                            source_port_index: port.port_index,
                            target_node_id: port.target_node_id.clone(),
                            target_script: port.target_script.clone(),
                            conditional: port.conditional,
                            is_call: port.is_call,
                            was_truncated: false,
                        },
                    ))
                    .id();
                commands.entity(wire_layer_entity).add_child(wire);
            }
        }
    }

    // 3. Rebuild bottom-right interactive Minimap silhouettes + inverted dark mask + viewport frame.
    if let Ok(minimap_entity) = q_minimap.single() {
        view.minimap_frame_hovered = false;
        commands.entity(minimap_entity).despawn_children();
        if !display_graph.nodes.is_empty() {
            for node in &display_graph.nodes {
                let is_selected = if in_script_scope {
                    selected_block_from_cmd == Some(node.id.as_str())
                        || project.selected_graph_node.as_deref() == Some(node.id.as_str())
                } else {
                    project.selected_graph_node.as_deref() == Some(node.id.as_str())
                };
                let is_playing = match &node.kind {
                    GraphNodeKind::Script { path } => runtime_script.as_deref() == Some(path.as_str()),
                    GraphNodeKind::Folder { scripts, .. } => runtime_script
                        .as_deref()
                        .is_some_and(|rs| scripts.iter().any(|s| s == rs)),
                    GraphNodeKind::Block { .. } => playing_block_from_rt == Some(node.id.as_str()),
                };
                let fill = if is_playing {
                    colors::GRAPH_NODE_ACTIVE_BORDER.with_alpha(0.88)
                } else if is_selected {
                    colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.88)
                } else {
                    Color::srgba(0.62, 0.66, 0.74, 0.78)
                };
                let rect = commands
                    .spawn_scene(bsn! {
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0),
                            top: px(0),
                            width: px(16),
                            height: px(10),
                            border_radius: BorderRadius::all(px(2)),
                        }
                        BackgroundColor({fill})
                        MinimapNodeRect {
                            node_id: {node.id.clone()},
                            fallback_pos: {node.position},
                        }
                        Pickable::IGNORE
                    })
                    .id();
                commands.entity(minimap_entity).add_child(rect);
            }

            // Inverted dark mask strips dimming everything outside the active viewport cutout.
            let mask_color = Color::srgba(0.035, 0.04, 0.05, 0.64);
            for strip in [
                MinimapMaskStrip::Top,
                MinimapMaskStrip::Bottom,
                MinimapMaskStrip::Left,
                MinimapMaskStrip::Right,
            ] {
                let mask_ent = commands
                    .spawn_scene(bsn! {
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0),
                            top: px(0),
                            width: px(0),
                            height: px(0),
                        }
                        BackgroundColor({mask_color})
                        strip
                        Pickable::IGNORE
                    })
                    .id();
                commands.entity(minimap_entity).add_child(mask_ent);
            }

            // Draggable viewport cutout frame sitting cleanly over the bright clear region.
            let vp_frame = commands
                .spawn_scene(bsn! {
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(8),
                        top: px(8),
                        width: px(60),
                        height: px(36),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(2)),
                    }
                    BackgroundColor({Color::NONE})
                    BorderColor::all(Color::srgba(0.78, 0.84, 0.94, 0.35))
                    GraphMinimapViewportFrame
                    Pickable::default()
                    EntityCursor::System(SystemCursorIcon::Grab)
                    on(on_minimap_frame_press)
                    on(on_minimap_frame_over)
                    on(on_minimap_frame_out)
                })
                .id();
            commands.entity(minimap_entity).add_child(vp_frame);
        }
    }
}

fn spawn_breadcrumb_home(commands: &mut Commands) -> Entity {
    commands
        .spawn_scene(bsn! {
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                padding: UiRect::axes(px(5), px(3)),
                border_radius: BorderRadius::all(px(3)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            BreadcrumbHomeButton
            Tooltip("Back to Graph Root (Esc)")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_breadcrumb_home_press)
            Children [
                @{icons::icon(Icon::House, 12.5, colors::TEXT_PRIMARY)}
            ]
        })
        .id()
}

fn spawn_breadcrumb_sep(commands: &mut Commands) -> Entity {
    commands
        .spawn_scene(bsn! {
            @{icons::icon(Icon::ChevronRight, 11.5, colors::TEXT_MUTED)}
        })
        .id()
}

/// Fast in-place highlight sync when only selection, active tab, or currently playing script/line changes.
/// Avoids despawning & respawning graph cards and wires on every click, AND provides live
/// Command List <-> Basic Block and Runtime Line -> Basic Block sync in Level-3 Script CFG!
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn sync_graph_selection_and_playing_styles(
    project: Res<EditorProject>,
    view: Res<GraphCanvasView>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    mut sync: ResMut<GraphSyncState>,
    mut q_cards: Query<(&mut GraphNodeCard, &mut Node, &mut BorderColor), Without<GraphRerouteDot>>,
    mut q_reroutes: Query<(&GraphRerouteDot, &mut UiTransform)>,
    mut q_folder_items: Query<
        (&FolderScriptItem, &mut BackgroundColor, &mut BorderColor),
        (Without<GraphNodeCard>, Without<GraphRerouteDot>),
    >,
    mut q_minimap_nodes: Query<
        (&MinimapNodeRect, &mut BackgroundColor),
        (Without<GraphNodeCard>, Without<FolderScriptItem>),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if runtime_status.as_deref().is_some_and(|s| s.seeking) {
        return;
    }
    let runtime_script = runtime_status
        .as_deref()
        .and_then(|s| s.current_script.as_deref());
    let in_script_scope = matches!(project.graph_scope, GraphScope::Script(_));
    let effective_rt_line = if let GraphScope::Script(ref scope_path) = project.graph_scope
        && runtime_script == Some(scope_path.as_str())
    {
        runtime_status.as_deref().and_then(|s| s.current_line)
    } else {
        None
    };

    let node_changed = sync.last_selected_node != project.selected_graph_node;
    let cmd_changed = sync.last_selected_cmd != project.selected_command;
    if !node_changed
        && !cmd_changed
        && !view.is_changed()
        && sync.last_active_tab == project.active_tab
        && sync.last_runtime_script.as_deref() == runtime_script
        && sync.last_runtime_line == effective_rt_line
    {
        return;
    }
    sync.last_selected_node = project.selected_graph_node.clone();
    sync.last_selected_cmd = project.selected_command;
    sync.last_active_tab = project.active_tab.clone();
    sync.last_runtime_script = runtime_script.map(ToString::to_string);
    sync.last_runtime_line = effective_rt_line;

    // In Level-3 Script CFG, resolve the narrowest Basic Block covering the selected command line
    // and the currently executing runtime line (O(blocks), zero re-parsing!).
    let selected_cmd_line = if let GraphScope::Script(ref scope_path) = project.graph_scope
        && project.active_tab.as_deref() == Some(scope_path.as_str())
    {
        project.selected_command_item().map(|c| c.line)
    } else {
        None
    };

    let mut narrowest_sel_block: Option<(usize, String)> = None;
    let mut narrowest_rt_block: Option<(usize, String)> = None;
    let mut explicit_node_exists = false;
    if in_script_scope {
        for (card, _, _) in &q_cards {
            if project.selected_graph_node.as_deref() == Some(card.node_id.as_str()) {
                explicit_node_exists = true;
            }
            if let Some((start_line, end_line)) = card.block_line_range {
                let span_len = end_line.saturating_sub(start_line);
                if let Some(sel_line) = selected_cmd_line
                    && sel_line >= start_line
                    && sel_line <= end_line
                    && narrowest_sel_block
                        .as_ref()
                        .is_none_or(|(best, _)| span_len < *best)
                {
                    narrowest_sel_block = Some((span_len, card.node_id.clone()));
                }
                if let Some(rt_line) = effective_rt_line
                    && rt_line >= start_line
                    && rt_line <= end_line
                    && narrowest_rt_block
                        .as_ref()
                        .is_none_or(|(best, _)| span_len < *best)
                {
                    narrowest_rt_block = Some((span_len, card.node_id.clone()));
                }
            }
        }
    }
    let active_sel_block_id = narrowest_sel_block.map(|(_, id)| id);
    let active_rt_block_id = narrowest_rt_block.map(|(_, id)| id);

    let effective_script_sel_id: Option<&str> = if in_script_scope {
        if node_changed && explicit_node_exists {
            // User explicitly clicked a block card or jumped via a portal.
            project.selected_graph_node.as_deref()
        } else if cmd_changed {
            // User clicked a command row in the Command List -> sync to enclosing Basic Block.
            active_sel_block_id
                .as_deref()
                .or_else(|| explicit_node_exists.then(|| project.selected_graph_node.as_deref()).flatten())
        } else if explicit_node_exists {
            project.selected_graph_node.as_deref()
        } else {
            active_sel_block_id.as_deref()
        }
    } else {
        project.selected_graph_node.as_deref()
    };

    let mut playing_node_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut selected_node_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (mut card, mut style, mut border) in &mut q_cards {
        let is_selected = effective_script_sel_id == Some(card.node_id.as_str())
            || view.multi_selected_nodes.contains(&card.node_id);
        let is_playing = if in_script_scope {
            active_rt_block_id.as_deref() == Some(card.node_id.as_str())
        } else {
            runtime_script.is_some_and(|rs| card.member_scripts.iter().any(|s| s == rs))
        };
        if is_playing {
            playing_node_ids.insert(card.node_id.clone());
        }
        if is_selected {
            selected_node_ids.insert(card.node_id.clone());
        }
        if card.is_selected != is_selected || card.is_playing != is_playing {
            card.is_selected = is_selected;
            card.is_playing = is_playing;
            let desired_border_px = UiRect::all(px(if is_playing || is_selected { 2 } else { 1 }));
            if style.border != desired_border_px {
                style.border = desired_border_px;
            }
            let desired_border_col = BorderColor::all(if is_playing {
                colors::GRAPH_NODE_ACTIVE_BORDER
            } else if is_selected {
                colors::GRAPH_NODE_SELECTED_BORDER
            } else {
                colors::GRAPH_NODE_BORDER
            });
            if *border != desired_border_col {
                *border = desired_border_col;
            }
        }
    }

    for (dot, mut dot_tf) in &mut q_reroutes {
        let card_border_px = if playing_node_ids.contains(&dot.target_node_id)
            || selected_node_ids.contains(&dot.target_node_id)
        {
            2.0
        } else {
            1.0
        };
        let desired_trans = Val2::px(
            reroute_dot_offset_from_anchor_center_x(dot.is_folder_row, card_border_px),
            0.0,
        );
        if dot_tf.translation != desired_trans {
            dot_tf.translation = desired_trans;
        }
    }

    for (item, mut bg, mut border) in &mut q_folder_items {
        let is_active = project.active_tab.as_deref() == Some(item.script_path.as_str());
        let desired_bg = if is_active {
            colors::ROW_SELECTED_BG
        } else {
            colors::GRAPH_PORT_BG
        };
        let desired_border = BorderColor::all(if is_active {
            colors::ROW_SELECTED_BORDER
        } else {
            colors::PANEL_BORDER
        });
        if bg.0 != desired_bg {
            bg.0 = desired_bg;
        }
        if *border != desired_border {
            *border = desired_border;
        }
    }

    for (mm_rect, mut bg) in &mut q_minimap_nodes {
        let is_playing = playing_node_ids.contains(&mm_rect.node_id);
        let is_selected = selected_node_ids.contains(&mm_rect.node_id);
        let desired_fill = if is_playing {
            colors::GRAPH_NODE_ACTIVE_BORDER.with_alpha(0.88)
        } else if is_selected {
            colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.88)
        } else {
            Color::srgba(0.62, 0.66, 0.74, 0.78)
        };
        if bg.0 != desired_fill {
            bg.0 = desired_fill;
        }
    }

    redraw.write(RequestRedraw);
}

/// Computes wire color, physical-pixel stroke width, dash count, and dash fill ratio.
///
/// - Direct `story.goto` -> solid silver-grey curve (`dash_count = 0.0`)
/// - Conditional `story.goto` (`choice`/`option`/`if`/`else`/`when`) -> dashed green curve
/// - `story.call` (subroutine call, direct or conditional) -> dashed cyan curve
/// - Connected to selected node -> highlighted in crisp blue (mirrors Naninovel)
fn wire_style_params(
    is_call: bool,
    conditional: bool,
    highlighted: bool,
    approx_len_px: f32,
    scale_factor: f32,
    zoom: f32,
) -> (Vec4, f32, f32, f32) {
    let logical_width = if highlighted {
        (2.7 * zoom).clamp(1.4, 4.6)
    } else {
        (2.1 * zoom).clamp(1.1, 3.8)
    };
    let base_width = logical_width * scale_factor;
    let dash_scale = (zoom * scale_factor).max(0.35 * scale_factor);
    if is_call {
        let dash_period = (11.0 * dash_scale).max(4.5 * scale_factor);
        let dashes = (approx_len_px / dash_period).clamp(4.0, 80.0);
        let col = if highlighted {
            colors::GRAPH_NODE_SELECTED_BORDER
        } else {
            colors::WIRE_CALL
        };
        (color_to_linear_vec4(col), base_width, dashes, 0.48)
    } else if conditional {
        let dash_period = (14.0 * dash_scale).max(5.5 * scale_factor);
        let dashes = (approx_len_px / dash_period).clamp(4.0, 64.0);
        let col = if highlighted {
            colors::GRAPH_NODE_SELECTED_BORDER
        } else {
            colors::WIRE_CONDITIONAL
        };
        (color_to_linear_vec4(col), base_width, dashes, 0.58)
    } else {
        let col = if highlighted {
            colors::GRAPH_NODE_SELECTED_BORDER
        } else {
            colors::WIRE_DIRECT
        };
        (color_to_linear_vec4(col), base_width, 0.0, 1.0)
    }
}

fn on_block_cmd_preview_press(
    mut press: On<PointerPress>,
    q_row: Query<&BlockCommandPreviewRow>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(row) = q_row.get(press.event_target()) {
        if project.active_tab.as_deref() != Some(row.script_path.as_str()) {
            project.open_script(&row.script_path);
        }
        project.selected_command = Some(row.cmd_id);
        project.pending_scroll_to_command = Some(row.cmd_id);
        project.select_graph_node(Some(row.block_id.clone()));
        press.propagate(false);
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_graph_node_card(
    commands: &mut Commands,
    node: &GraphNodeData,
    start_pos: Vec2,
    active_script: Option<&str>,
    is_selected: bool,
    is_playing: bool,
    show_call_wires: bool,
    script_doc: Option<&ScriptDocument>,
    selected_cmd: Option<usize>,
    playing_line: Option<usize>,
    input_anchors: &mut std::collections::BTreeMap<(String, Option<String>), (Entity, bool, f32)>,
) -> Entity {
    let border_color = if is_playing {
        colors::GRAPH_NODE_ACTIVE_BORDER
    } else if is_selected {
        colors::GRAPH_NODE_SELECTED_BORDER
    } else {
        colors::GRAPH_NODE_BORDER
    };

    let primary_script = match &node.kind {
        GraphNodeKind::Script { path } => Some(path.clone()),
        GraphNodeKind::Folder { scripts, .. } => scripts.first().cloned(),
        GraphNodeKind::Block { script_path, .. } => Some(script_path.clone()),
    };
    let member_scripts = match &node.kind {
        GraphNodeKind::Script { path } => vec![path.clone()],
        GraphNodeKind::Folder { scripts, .. } => scripts.clone(),
        GraphNodeKind::Block { script_path, .. } => vec![script_path.clone()],
    };
    let folder_name = match &node.kind {
        GraphNodeKind::Folder { folder, .. } => Some(folder.clone()),
        GraphNodeKind::Script { .. } | GraphNodeKind::Block { .. } => None,
    };
    let block_line_range = match &node.kind {
        GraphNodeKind::Block {
            start_line,
            end_line,
            ..
        } => Some((*start_line, *end_line)),
        _ => None,
    };
    let is_folder = folder_name.is_some();
    let card_bg = if is_folder {
        colors::GRAPH_FOLDER_BG
    } else {
        colors::GRAPH_NODE_BG
    };
    let title = node.title.clone();
    let (header_icon, header_icon_color) = match &node.kind {
        GraphNodeKind::Folder { .. } => (
            Icon::Folder,
            if is_playing {
                colors::GRAPH_NODE_ACTIVE_BORDER
            } else {
                colors::PAUSE_AMBER
            },
        ),
        GraphNodeKind::Script { .. } => (
            if is_playing { Icon::Play } else { Icon::FileText },
            if is_playing {
                colors::GRAPH_NODE_ACTIVE_BORDER
            } else if is_selected {
                colors::GRAPH_NODE_SELECTED_BORDER
            } else {
                colors::TEXT_MUTED
            },
        ),
        GraphNodeKind::Block { block_kind, .. } => {
            let (ic, col) = match block_kind {
                BasicBlockKind::Sequence => (Icon::List, colors::TEXT_MUTED),
                BasicBlockKind::Branch => (Icon::GitFork, colors::PAUSE_AMBER),
                BasicBlockKind::Choice => (Icon::GitBranch, colors::PLAY_GREEN),
                BasicBlockKind::Loop => (Icon::Repeat, colors::CALL_CYAN),
                BasicBlockKind::Exit => (Icon::LogOut, colors::GRAPH_NODE_SELECTED_BORDER),
            };
            (
                if is_playing { Icon::Play } else { ic },
                if is_playing {
                    colors::GRAPH_NODE_ACTIVE_BORDER
                } else {
                    col
                },
            )
        }
    };
    let desc = match &node.kind {
        GraphNodeKind::Folder { .. } => format!("{} · double-click", node.description),
        GraphNodeKind::Script { .. } => {
            if node.description.is_empty() {
                "double-click for blocks".to_string()
            } else {
                node.description.clone()
            }
        }
        GraphNodeKind::Block { .. } => node.description.clone(),
    };
    let node_id = node.id.clone();
    let card_border_px = if is_playing || is_selected { 2.0 } else { 1.0 };

    let header_anchor = commands
        .spawn((
            Node {
                width: px(HEADER_INPUT_ANCHOR_SIZE_PX),
                height: px(HEADER_INPUT_ANCHOR_SIZE_PX),
                display: Display::Flex,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border: UiRect::all(px(INPUT_ANCHOR_BORDER_PX)),
                border_radius: BorderRadius::all(px(5)),
                flex_shrink: 0.0,
                ..default()
            },
            LayoutConfig {
                use_rounding: false,
            },
            BackgroundColor(colors::GRAPH_BG),
            BorderColor::all(border_color),
            GraphInputPortAnchor {
                node_id: node_id.clone(),
                script_path: None,
            },
        ))
        .id();
    input_anchors.insert((node_id.clone(), None), (header_anchor, false, card_border_px));

    let header_row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                @{icons::icon(header_icon, 13.0, header_icon_color)}
                --
                Text({title})
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                }
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(13.0),
                }
                TextColor({colors::TEXT_PRIMARY})
            ]
        })
        .id();
    commands
        .entity(header_row)
        .insert_children(0, &[header_anchor]);

    let card = commands
        .spawn_scene(bsn! {
            Node {
                position_type: PositionType::Absolute,
                left: px({start_pos.x}),
                top: px({start_pos.y}),
                width: px(236),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(5),
                padding: UiRect::all(px(CARD_PADDING_PX)),
                border: UiRect::all(px(card_border_px)),
                border_radius: BorderRadius::all(px(7)),
            }
            BackgroundColor({card_bg})
            BorderColor::all(border_color)
            GraphNodeCard {
                node_id: {node_id.clone()},
                primary_script: {primary_script},
                member_scripts: {member_scripts},
                folder_name: {folder_name},
                block_line_range: {block_line_range},
                is_folder: {is_folder},
                is_selected: {is_selected},
                is_playing: {is_playing},
            }
            GraphNodeAnim {
                current: {start_pos},
                target: {node.position},
            }
            EntityCursor::System(SystemCursorIcon::Grab)
            on(on_node_card_press)
            on(on_node_card_over)
            on(on_node_card_out)
            Children [
                Text({desc})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        })
        .id();
    commands.entity(card).insert_children(0, &[header_row]);

    // Level-3 Basic Block compact Command List preview (up to 5 interactive mini-rows).
    // When executing inside this block, centers the preview window around the live playing command.
    if let GraphNodeKind::Block {
        script_path,
        start_line,
        end_line,
        preview_lines,
        ..
    } = &node.kind
    {
        let block_cmds: Vec<&crate::model::CommandItem> = script_doc
            .map(|doc| {
                doc.commands
                    .iter()
                    .filter(|c| {
                        c.line >= *start_line
                            && c.line <= *end_line
                            && !doc.task_analysis.folded_consumer_cmds.contains_key(&c.id)
                    })
                    .collect()
            })
            .unwrap_or_default();

        if !block_cmds.is_empty() {
            const MAX_BLOCK_PREVIEW_ROWS: usize = 5;
            let playing_pos = if is_playing {
                playing_line.and_then(|line| {
                    block_cmds
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| c.line <= line)
                        .max_by_key(|(_, c)| c.line)
                        .map(|(pos, _)| pos)
                })
            } else {
                None
            };
            let total = block_cmds.len();
            let (win_start, win_end) = if total <= MAX_BLOCK_PREVIEW_ROWS {
                (0, total)
            } else if let Some(p_pos) = playing_pos {
                let half = MAX_BLOCK_PREVIEW_ROWS / 2;
                let s = p_pos
                    .saturating_sub(half)
                    .min(total - MAX_BLOCK_PREVIEW_ROWS);
                (s, s + MAX_BLOCK_PREVIEW_ROWS)
            } else {
                (0, MAX_BLOCK_PREVIEW_ROWS)
            };
            let hidden_above = win_start;
            let hidden_below = total.saturating_sub(win_end);

            let preview_box = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(2),
                        padding: UiRect::axes(px(5), px(4)),
                        border_radius: BorderRadius::all(px(4)),
                        overflow: Overflow::clip(),
                    }
                    BackgroundColor({colors::GRAPH_BG.with_alpha(0.75)})
                })
                .id();

            if hidden_above > 0 {
                let first_id = block_cmds[0].id;
                let above_lbl = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            padding: UiRect::horizontal(px(4)),
                        }
                        BlockCommandPreviewRow {
                            script_path: {script_path.clone()},
                            block_id: {node.id.clone()},
                            cmd_id: {first_id},
                        }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_block_cmd_preview_press)
                        Children [
                            Text({format!("… +{hidden_above} earlier")})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(9.5),
                            }
                            TextColor({colors::TEXT_MUTED})
                            TextLayout { linebreak: LineBreak::NoWrap }
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(preview_box).add_child(above_lbl);
            }

            for (slice_pos, cmd) in block_cmds[win_start..win_end].iter().enumerate() {
                let abs_pos = win_start + slice_pos;
                let row_is_playing = playing_pos == Some(abs_pos);
                let row_is_selected = selected_cmd == Some(cmd.id);
                let accent = command_accent(cmd.kind);
                let glyph = icons::command_icon(cmd.kind);
                let summary_text = truncate_portal_label(&cmd.summary, 28);
                let row_bg = if row_is_playing {
                    colors::ROW_PLAYING_BG
                } else if row_is_selected {
                    colors::ROW_SELECTED_BG.with_alpha(0.7)
                } else {
                    Color::NONE
                };
                let text_col = if row_is_playing {
                    colors::ROW_PLAYING_BORDER
                } else {
                    colors::TEXT_PRIMARY.with_alpha(0.90)
                };
                let row_ent = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            height: px(18),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(5),
                            padding: UiRect::horizontal(px(4)),
                            border_radius: BorderRadius::all(px(3)),
                            overflow: Overflow::clip(),
                        }
                        BackgroundColor({row_bg})
                        BlockCommandPreviewRow {
                            script_path: {script_path.clone()},
                            block_id: {node.id.clone()},
                            cmd_id: {cmd.id},
                        }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_block_cmd_preview_press)
                        Children [
                            @{icons::icon(glyph, 10.5, accent)}
                            --
                            Text({summary_text})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({text_col})
                            TextLayout { linebreak: LineBreak::NoWrap }
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(preview_box).add_child(row_ent);
            }

            if hidden_below > 0 {
                let next_id = block_cmds[win_end].id;
                let more_lbl = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            padding: UiRect::axes(px(4), px(1)),
                        }
                        BlockCommandPreviewRow {
                            script_path: {script_path.clone()},
                            block_id: {node.id.clone()},
                            cmd_id: {next_id},
                        }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_block_cmd_preview_press)
                        Children [
                            Text({format!("… +{hidden_below} more commands")})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(9.5),
                            }
                            TextColor({colors::TEXT_MUTED})
                            TextLayout { linebreak: LineBreak::NoWrap }
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(preview_box).add_child(more_lbl);
            }
            commands.entity(card).add_child(preview_box);
        } else if !preview_lines.is_empty() {
            let preview_box = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(2),
                        padding: UiRect::axes(px(7), px(5)),
                        border_radius: BorderRadius::all(px(4)),
                        overflow: Overflow::clip(),
                    }
                    BackgroundColor({colors::GRAPH_BG.with_alpha(0.75)})
                    Pickable::IGNORE
                })
                .id();
            for line in preview_lines {
                let lbl = commands
                    .spawn_scene(bsn! {
                        Text({line.clone()})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_PRIMARY.with_alpha(0.88)})
                        TextLayout { linebreak: LineBreak::NoWrap }
                        Pickable::IGNORE
                    })
                    .id();
                commands.entity(preview_box).add_child(lbl);
            }
            commands.entity(card).add_child(preview_box);
        }
    }

    // Level-3 cross-block deferred async task chips (`↗ #1` producer, `⏳ #1` consumer).
    // Hovering a chip reveals the dashed cyan Bezier arc; clicking jumps to the paired block/line.
    if !node.task_chips.is_empty() {
        let chip_row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(4),
                    row_gap: px(3),
                    margin: UiRect::top(px(2)),
                }
            })
            .id();
        for chip in &node.task_chips {
            let color = crate::model::task_color(chip.color_index);
            let label = if chip.is_producer {
                format!("\u{2197} {} {}", chip.tag, chip.handle)
            } else {
                format!("\u{23F3} {} {}", chip.tag, chip.handle)
            };
            let tip = if chip.is_producer {
                "Deferred async task start — hover to trace arc, click to jump to await"
            } else {
                "Deferred async await — hover to trace arc, click to jump to task start"
            };
            let pill = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(1)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({color.with_alpha(0.18)})
                    BorderColor::all(color.with_alpha(0.65))
                    BlockTaskChipButton {
                        handle: {chip.handle.clone()},
                        paired_block_id: {chip.paired_block_id.clone()},
                        paired_cmd_idx: {chip.paired_cmd_idx},
                    }
                    Tooltip(tip)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_task_chip_over)
                    on(on_task_chip_out)
                    on(on_task_chip_press)
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({color})
                        TextLayout { linebreak: LineBreak::NoWrap }
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(chip_row).add_child(pill);
        }
        commands.entity(card).add_child(chip_row);
    }

    // Folder scripts preview (capped to MAX_FOLDER_PREVIEW_SCRIPTS so 60-script chapters stay
    // compact & non-overlapping; double-click card to drill into the full folder subgraph).
    if let GraphNodeKind::Folder { scripts, .. } = &node.kind {
        let mut ordered: Vec<&String> = Vec::with_capacity(scripts.len());
        // Prioritize active script and `entry.hks` at the top of the preview.
        if let Some(act) = active_script
            && let Some(s) = scripts.iter().find(|p| p.as_str() == act)
        {
            ordered.push(s);
        }
        if let Some(entry) = scripts.iter().find(|p| {
            std::path::Path::new(p)
                .file_stem()
                .and_then(|st| st.to_str())
                .is_some_and(|st| st.eq_ignore_ascii_case("entry"))
        }) && !ordered.contains(&entry)
        {
            ordered.push(entry);
        }
        for s in scripts {
            if !ordered.contains(&s) {
                ordered.push(s);
            }
        }
        let preview_count = ordered.len().min(MAX_FOLDER_PREVIEW_SCRIPTS);
        for script_path in &ordered[..preview_count] {
            let is_active = active_script == Some(script_path.as_str());
            let label = display_script_name(script_path);
            let row_anchor = commands
                .spawn((
                    Node {
                        width: px(FOLDER_ROW_INPUT_ANCHOR_SIZE_PX),
                        height: px(FOLDER_ROW_INPUT_ANCHOR_SIZE_PX),
                        display: Display::Flex,
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border: UiRect::all(px(INPUT_ANCHOR_BORDER_PX)),
                        border_radius: BorderRadius::all(px(4)),
                        flex_shrink: 0.0,
                        ..default()
                    },
                    LayoutConfig {
                        use_rounding: false,
                    },
                    BackgroundColor(colors::GRAPH_BG),
                    BorderColor::all(colors::PLAY_GREEN),
                    GraphInputPortAnchor {
                        node_id: node_id.clone(),
                        script_path: Some((*script_path).clone()),
                    },
                ))
                .id();
            input_anchors.insert(
                (node_id.clone(), Some((*script_path).clone())),
                (row_anchor, true, card_border_px),
            );
            let row_label_box = commands
                .spawn_scene(bsn! {
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                    }
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                })
                .id();
            commands
                .entity(row_label_box)
                .insert_children(0, &[row_anchor]);
            let script_row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::axes(px(FOLDER_ROW_PAD_X_PX), px(4)),
                        border: UiRect::all(px(FOLDER_ROW_BORDER_PX)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({if is_active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                    BorderColor::all(if is_active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                    FolderScriptItem {
                        script_path: {(*script_path).clone()},
                    }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_folder_script_press)
                })
                .id();
            commands.entity(script_row).add_child(row_label_box);
            commands.entity(card).add_child(script_row);
        }
        let remaining = scripts.len().saturating_sub(preview_count);
        if remaining > 0 {
            let more_row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::Center,
                        padding: UiRect::axes(px(6), px(3)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::GRAPH_BG.with_alpha(0.65)})
                    Pickable::IGNORE
                    Children [
                        Text({format!("+{remaining} more scripts (double-click)")})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                    ]
                })
                .id();
            commands.entity(card).add_child(more_row);
        }
    }

    // Outgoing transition port rows (matching Naninovel's conditional branch rows).
    // Collapsed portal/call badges are capped to MAX_COLLAPSED_BADGES so hub scripts don't balloon.
    let mut rendered_collapsed_badges = 0usize;
    let mut hidden_collapsed_badges = 0usize;
    for port in &node.outgoing_ports {
        let cond_text = port.condition_summary.clone().unwrap_or_default();
        let has_cond = !cond_text.is_empty();
        let via_text = if port.via_calls.is_empty() {
            String::new()
        } else {
            format!("via: {}", port.via_calls.join(", "))
        };
        let has_via = !via_text.is_empty();

        // Render entry/portal hubs AND collapsed `story.call` ports as clickable compact badges.
        // Unconnected ports & sequential call-chain hops ALWAYS keep their live draggable output port dot.
        if !port.is_unconnected
            && (port.is_entry_target || (port.is_call && !port.is_sequence_chain && !show_call_wires))
        {
            if rendered_collapsed_badges >= MAX_COLLAPSED_BADGES {
                hidden_collapsed_badges += 1;
                continue;
            }
            rendered_collapsed_badges += 1;
            let badge_text = if port.is_call {
                format!("call {}", port.target_label)
            } else {
                format!("goto {}", port.target_label)
            };
            let badge_glyph = if port.is_call {
                Icon::CornerUpRight
            } else {
                Icon::ExternalLink
            };
            let badge_accent = if port.is_call {
                colors::CALL_CYAN
            } else if port.conditional {
                colors::PLAY_GREEN
            } else {
                colors::TEXT_MUTED
            };
            let badge_border = if port.is_call {
                colors::CALL_CYAN.with_alpha(0.35)
            } else if port.conditional {
                colors::PLAY_GREEN.with_alpha(0.35)
            } else {
                colors::PANEL_BORDER
            };
            let badge_row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        column_gap: px(6),
                        padding: UiRect::axes(px(7), px(4)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(badge_border)
                    GraphPortalBadge {
                        target_node_id: {port.target_node_id.clone()},
                        target_script: {port.target_script.clone()},
                    }
                    Tooltip("Jump to Target Script")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_portal_badge_press)
                    Children [
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            align_items: AlignItems::End,
                            row_gap: px(2),
                        }
                        Pickable::IGNORE
                        Children [
                            Node {
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(4),
                            }
                            Pickable::IGNORE
                            Children [
                                @{icons::icon(badge_glyph, 11.0, badge_accent)}
                                --
                                Text({badge_text})
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                                    font_size: FontSize::Px(11.0),
                                }
                                TextColor({badge_accent})
                                Pickable::IGNORE
                            ]
                            --
                            Text({cond_text})
                            Node {
                                display: {if has_cond { Display::Flex } else { Display::None }},
                            }
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({colors::TEXT_COMMENT})
                            Pickable::IGNORE
                            --
                            Text({via_text})
                            Node {
                                display: {if has_via { Display::Flex } else { Display::None }},
                            }
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(9.5),
                            }
                            TextColor({colors::CALL_CYAN.with_alpha(0.8)})
                            Pickable::IGNORE
                        ]
                    ]
                })
                .id();
            // In Level-3 Script CFG blocks, attach a live right-side output dot so a fading exit wire
            // radiates outward from this external script portal.
            if matches!(node.kind, GraphNodeKind::Block { .. }) {
                let exit_dot = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: px(9),
                            height: px(9),
                            flex_shrink: 0.0,
                            border: UiRect::all(px(1.5)),
                            border_radius: BorderRadius::all(px(5)),
                        }
                        BackgroundColor({colors::GRAPH_BG})
                        BorderColor::all(badge_accent)
                        GraphOutputPortAnchor {
                            node_id: {node_id.clone()},
                            port_index: {port.port_index},
                        }
                        Pickable::IGNORE
                    })
                    .id();
                commands.entity(badge_row).add_child(exit_dot);
            }
            commands.entity(card).add_child(badge_row);
            continue;
        }

        let dot_color = if port.is_unconnected {
            if port.is_call {
                colors::CALL_CYAN
            } else {
                colors::PAUSE_AMBER
            }
        } else if port.is_call {
            colors::CALL_CYAN
        } else if port.conditional {
            colors::PLAY_GREEN
        } else {
            colors::TEXT_MUTED
        };
        let target_text = if port.is_unconnected {
            if port.is_call {
                "call (drag to connect)".to_string()
            } else {
                "-> (drag to connect)".to_string()
            }
        } else if port.is_sequence_chain {
            format!("-> {}", port.target_label)
        } else if port.is_call {
            format!("call {}", port.target_label)
        } else {
            format!("-> {}", port.target_label)
        };
        let label_color = if port.is_unconnected {
            dot_color
        } else {
            colors::TEXT_PRIMARY
        };
        let row_bg = if port.is_unconnected {
            dot_color.with_alpha(0.08)
        } else {
            colors::GRAPH_PORT_BG
        };
        let row_tooltip = if port.is_unconnected {
            "Drag to target node to connect | Right-click: Port menu"
        } else {
            "Drag dot: Reconnect | Click: Jump to line | Right-click: Wire menu | Alt+Click: Unlink"
        };
        let is_unconnected = port.is_unconnected;
        let port_index = port.port_index;
        let source_line = port.source_line;
        let is_call = port.is_call;
        let row_border_px = if is_unconnected { 1.0 } else { 0.0 };
        let row_border_color = if is_unconnected {
            dot_color.with_alpha(0.45)
        } else {
            Color::NONE
        };
        let row_cursor = if is_unconnected {
            SystemCursorIcon::Crosshair
        } else {
            SystemCursorIcon::Pointer
        };
        let dot_size = if is_unconnected { 11.0 } else { 10.0 };
        let dot_radius = dot_size * 0.5;

        let port_row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(6),
                    padding: UiRect::axes(px(7), px(4)),
                    border: UiRect::all(px(row_border_px)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({row_bg})
                BorderColor::all(row_border_color)
                GraphPortRowMeta {
                    source_script: {port.source_script.clone()},
                    source_node_id: {node_id.clone()},
                    port_index: {port_index},
                    source_line: {source_line},
                    target_script: {port.target_script.clone()},
                    target_node_id: {port.target_node_id.clone()},
                    is_call: {is_call},
                    is_unconnected: {is_unconnected},
                }
                Tooltip({row_tooltip})
                EntityCursor::System({row_cursor})
                on(on_port_row_press)
                Children [
                    Node {
                        flex_grow: 1.0,
                        min_width: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::End,
                        row_gap: px(2),
                    }
                    Pickable::IGNORE
                    Children [
                        Text({target_text})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({label_color})
                        Pickable::IGNORE
                        --
                        Text({cond_text})
                        Node {
                            display: {if has_cond { Display::Flex } else { Display::None }},
                        }
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                        --
                        Text({via_text})
                        Node {
                            display: {if has_via { Display::Flex } else { Display::None }},
                        }
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({colors::CALL_CYAN.with_alpha(0.8)})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        width: px(dot_size),
                        height: px(dot_size),
                        flex_shrink: 0.0,
                        border: UiRect::all(px(1.8)),
                        border_radius: BorderRadius::all(px(dot_radius)),
                    }
                    BackgroundColor({colors::GRAPH_BG})
                    BorderColor::all(dot_color)
                    GraphOutputPortAnchor {
                        node_id: {node_id.clone()},
                        port_index: {port_index},
                    }
                    GraphPortDragHandle {
                        source_script: {port.source_script.clone()},
                        source_node_id: {node_id.clone()},
                        port_index: {port_index},
                        source_line: {source_line},
                        is_call: {is_call},
                        base_border: {dot_color},
                    }
                    Tooltip("Drag to connect / reconnect this Goto/Call port")
                    EntityCursor::System(SystemCursorIcon::Crosshair)
                    on(on_port_drag_press)
                    on(on_port_drag_over)
                    on(on_port_drag_out)
                ]
            })
            .id();

        commands.entity(card).add_child(port_row);
    }

    if hidden_collapsed_badges > 0 {
        let overflow_badge = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::End,
                    padding: UiRect::axes(px(7), px(3)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_BG.with_alpha(0.65)})
                Pickable::IGNORE
                Children [
                    Text({format!("+{hidden_collapsed_badges} more calls / portals")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(card).add_child(overflow_badge);
    }

    card
}

struct TruncatedEdgeMeta {
    src_center: Vec2,
    dst_center: Vec2,
    src_card_rect: Option<(Vec2, Vec2)>,
    dst_card_rect: Option<(Vec2, Vec2)>,
    target_channel_key: (String, String),
    full_curve: (Vec2, Vec2, Vec2, Vec2),
    src_stub: (Vec2, Vec2, Vec2, Vec2),
    dst_stub: (Vec2, Vec2, Vec2, Vec2),
    is_call: bool,
    conditional: bool,
    show_target_end: bool,
    channel_count: usize,
    channel_expanded: bool,
    merged_all_call: bool,
    merged_all_cond: bool,
    portal_num: usize,
    accent: Color,
}

fn eval_cubic(p0: Vec2, p1: Vec2, p2: Vec2, p3: Vec2, t: f32) -> Vec2 {
    let u = 1.0 - t;
    let uu = u * u;
    let tt = t * t;
    p0 * (uu * u) + p1 * (3.0 * uu * t) + p2 * (3.0 * u * tt) + p3 * (tt * t)
}

fn eval_cubic_curvature(p0: Vec2, p1: Vec2, p2: Vec2, p3: Vec2, t: f32) -> f32 {
    let u = 1.0 - t;
    let d1 = (p1 - p0) * (3.0 * u * u)
        + (p2 - p1) * (6.0 * u * t)
        + (p3 - p2) * (3.0 * t * t);
    let d2 = (p2 - p1 * 2.0 + p0) * (6.0 * u) + (p3 - p2 * 2.0 + p1) * (6.0 * t);
    let speed = d1.length();
    if speed < 1e-4 {
        return 0.0;
    }
    (d1.x * d2.y - d1.y * d2.x).abs() / (speed * speed * speed)
}

fn split_cubic_prefix(
    p0: Vec2,
    p1: Vec2,
    p2: Vec2,
    p3: Vec2,
    t: f32,
) -> (Vec2, Vec2, Vec2, Vec2) {
    let q0 = p0.lerp(p1, t);
    let q1 = p1.lerp(p2, t);
    let q2 = p2.lerp(p3, t);
    let r0 = q0.lerp(q1, t);
    let r1 = q1.lerp(q2, t);
    let s = r0.lerp(r1, t);
    (p0, q0, r0, s)
}

fn split_cubic_suffix(
    p0: Vec2,
    p1: Vec2,
    p2: Vec2,
    p3: Vec2,
    t: f32,
) -> (Vec2, Vec2, Vec2, Vec2) {
    let q0 = p0.lerp(p1, t);
    let q1 = p1.lerp(p2, t);
    let q2 = p2.lerp(p3, t);
    let r0 = q0.lerp(q1, t);
    let r1 = q1.lerp(q2, t);
    let s = r0.lerp(r1, t);
    (s, r1, q2, p3)
}

fn cubic_approx_len(p0: Vec2, p1: Vec2, p2: Vec2, p3: Vec2) -> f32 {
    let chord = p0.distance(p3);
    let poly = p0.distance(p1) + p1.distance(p2) + p2.distance(p3);
    (chord + poly) * 0.5
}

fn compute_normal_wire_dx(src: Vec2, dst: Vec2, world_scale: f32) -> f32 {
    ((dst.x - src.x).abs() * 0.5).clamp(56.0 * world_scale, 220.0 * world_scale)
}

/// Computes the full connecting cubic Bezier `(p0, p1, p2, p3)` between `src` and `dst`,
/// scaled by `world_scale = zoom * scale_factor` so curve shape & curvature are strictly zoom-invariant.
fn compute_full_wire_bezier(
    src: Vec2,
    dst: Vec2,
    world_scale: f32,
    target_fan_y: f32,
) -> (Vec2, Vec2, Vec2, Vec2) {
    let delta = dst - src;
    if delta.x >= 0.0 {
        // Scale horizontal launch by both horizontal and vertical span so near-vertical
        // long wires clearly protrude past the card's ~18px internal port margin.
        let eff_span = delta.x.max(delta.y.abs() * 0.42);
        let dx = (eff_span * 0.38).clamp(110.0 * world_scale, 260.0 * world_scale);
        let max_dy = dx * 0.32;
        let dy_hint = (delta.y * 0.14).clamp(-max_dy, max_dy);
        let p1 = src + Vec2::new(dx, dy_hint);
        let p2 = dst + Vec2::new(-dx, -dy_hint + target_fan_y);
        (src, p1, p2, dst)
    } else {
        let eff_span = delta.x.abs().max(delta.y.abs() * 0.55);
        let dx = (eff_span * 0.36).clamp(185.0 * world_scale, 720.0 * world_scale);
        let dir_y = if delta.y.abs() > 14.0 * world_scale {
            delta.y.signum()
        } else {
            1.0
        };
        let max_dy = (dx * 0.34).min(130.0 * world_scale);
        let dy = (delta.y.abs() * 0.25).clamp(32.0 * world_scale, max_dy);
        let p1 = src + Vec2::new(dx, dir_y * dy);
        let p2 = dst + Vec2::new(-dx, -dir_y * dy + target_fan_y);
        (src, p1, p2, dst)
    }
}

/// Curvature-guided prefix cutoff: on low-curvature forward curves stops at `base_len`;
/// on high-curvature turning curves (such as row-wrap U-turns), extends past the curvature
/// peak until the curve straightens out into the hidden middle so its exit direction is clear.
fn find_prefix_stub_t(
    p0: Vec2,
    p1: Vec2,
    p2: Vec2,
    p3: Vec2,
    base_len: f32,
    world_scale: f32,
) -> f32 {
    const STEPS: usize = 64;
    const MAX_T: f32 = 0.28;
    let is_backward = p3.x < p0.x;
    let max_elbow_len = base_len * 2.15;
    let min_x_clear = 46.0 * world_scale;
    let high_kappa_thresh = 0.0035 / world_scale.max(0.05);

    let mut prev = p0;
    let mut prev_t = 0.0_f32;
    let mut accum = 0.0_f32;
    let mut max_out_x = 0.0_f32;
    let mut peak_kappa = 0.0_f32;
    let mut best_linear_t: Option<f32> = None;

    for i in 1..=STEPS {
        let t = MAX_T * (i as f32 / STEPS as f32);
        let pt = eval_cubic(p0, p1, p2, p3, t);
        max_out_x = max_out_x.max(pt.x - p0.x);
        // Never allow a backward-turning source stub to curl back across its own card's right edge.
        if i > 1 && pt.x < prev.x && pt.x < p0.x + 24.0 * world_scale {
            return prev_t.max(0.02);
        }
        let seg = prev.distance(pt);
        let next_accum = accum + seg;
        let kappa = eval_cubic_curvature(p0, p1, p2, p3, t);

        if best_linear_t.is_none()
            && next_accum >= base_len
            && max_out_x >= min_x_clear
            && seg > 1e-4
        {
            let frac = ((base_len - accum) / seg).clamp(0.0, 1.0);
            best_linear_t = Some(prev_t + (t - prev_t) * frac);
        }

        if kappa > peak_kappa {
            peak_kappa = kappa;
        } else if is_backward
            && peak_kappa >= high_kappa_thresh
            && kappa <= peak_kappa * 0.36
            && next_accum >= base_len * 0.85
            && max_out_x >= min_x_clear
        {
            return t;
        }

        if !is_backward && let Some(lt) = best_linear_t {
            return lt;
        }
        if next_accum >= max_elbow_len {
            let frac = ((max_elbow_len - accum) / seg.max(1e-4)).clamp(0.0, 1.0);
            return prev_t + (t - prev_t) * frac;
        }

        accum = next_accum;
        prev = pt;
        prev_t = t;
    }
    best_linear_t.unwrap_or(MAX_T)
}

/// Curvature-guided suffix cutoff (symmetric to `find_prefix_stub_t`), preserving the full
/// entry elbow on backward/wrap curves so the incoming flow direction is immediately visible.
fn find_suffix_stub_t(
    p0: Vec2,
    p1: Vec2,
    p2: Vec2,
    p3: Vec2,
    base_len: f32,
    world_scale: f32,
) -> f32 {
    const STEPS: usize = 64;
    const MIN_T: f32 = 0.72;
    let is_backward = p3.x < p0.x;
    let max_elbow_len = base_len * 2.15;
    let min_x_clear = 46.0 * world_scale;
    let high_kappa_thresh = 0.0035 / world_scale.max(0.05);

    let mut prev = p3;
    let mut prev_t = 1.0_f32;
    let mut accum = 0.0_f32;
    let mut max_out_x = 0.0_f32;
    let mut peak_kappa = 0.0_f32;
    let mut best_linear_t: Option<f32> = None;

    for i in 1..=STEPS {
        let t = 1.0 - (1.0 - MIN_T) * (i as f32 / STEPS as f32);
        let pt = eval_cubic(p0, p1, p2, p3, t);
        max_out_x = max_out_x.max(p3.x - pt.x);
        // Never allow a backward-turning target stub to curl back across its own card's left edge.
        if i > 1 && pt.x > prev.x && pt.x > p3.x - 24.0 * world_scale {
            return prev_t.min(0.98);
        }
        let seg = prev.distance(pt);
        let next_accum = accum + seg;
        let kappa = eval_cubic_curvature(p0, p1, p2, p3, t);

        if best_linear_t.is_none()
            && next_accum >= base_len
            && max_out_x >= min_x_clear
            && seg > 1e-4
        {
            let frac = ((base_len - accum) / seg).clamp(0.0, 1.0);
            best_linear_t = Some(prev_t - (prev_t - t) * frac);
        }

        if kappa > peak_kappa {
            peak_kappa = kappa;
        } else if is_backward
            && peak_kappa >= high_kappa_thresh
            && kappa <= peak_kappa * 0.36
            && next_accum >= base_len * 0.85
            && max_out_x >= min_x_clear
        {
            return t;
        }

        if !is_backward && let Some(lt) = best_linear_t {
            return lt;
        }
        if next_accum >= max_elbow_len {
            let frac = ((max_elbow_len - accum) / seg.max(1e-4)).clamp(0.0, 1.0);
            return prev_t - (prev_t - t) * frac;
        }

        accum = next_accum;
        prev = pt;
        prev_t = t;
    }
    best_linear_t.unwrap_or(MIN_T)
}

#[derive(Clone, Copy)]
struct CardOccluderPhys<'a> {
    node_id: &'a str,
    center: Vec2,
    inflated_half: Vec2,
}

#[allow(clippy::too_many_arguments)]
fn apply_wire_bezier(
    p0_phys: Vec2,
    p1_phys: Vec2,
    p2_phys: Vec2,
    p3_phys: Vec2,
    color: Vec4,
    width: f32,
    dash_count: f32,
    dash_ratio: f32,
    dash_offset: f32,
    fade_end: f32,
    exclude_src_id: &str,
    exclude_dst_id: &str,
    card_occluders: &[CardOccluderPhys<'_>],
    occluder_fade_phys: f32,
    occluder_corner_cap_phys: f32,
    occluder_min_alpha: f32,
    vp_top_left: Vec2,
    vp_size: Vec2,
    inv: f32,
    scale_factor: f32,
    pad_phys: f32,
    mat_handle: &Handle<ConnectionMaterial>,
    style: &mut Node,
    vis: &mut Visibility,
    wire_computed: &ComputedNode,
    wire_tf: &UiGlobalTransform,
    materials: &mut Assets<ConnectionMaterial>,
) {
    let p0_vp = p0_phys - vp_top_left;
    let p1_vp = p1_phys - vp_top_left;
    let p2_vp = p2_phys - vp_top_left;
    let p3_vp = p3_phys - vp_top_left;

    let bb_min = p0_vp.min(p1_vp).min(p2_vp).min(p3_vp) - Vec2::splat(pad_phys);
    let bb_max = p0_vp.max(p1_vp).max(p2_vp).max(p3_vp) + Vec2::splat(pad_phys);

    if bb_max.x < 0.0 || bb_max.y < 0.0 || bb_min.x > vp_size.x || bb_min.y > vp_size.y {
        if *vis != Visibility::Hidden {
            *vis = Visibility::Hidden;
        }
        return;
    }
    if *vis != Visibility::Inherited {
        *vis = Visibility::Inherited;
    }

    let q_min = bb_min.clamp(Vec2::ZERO, vp_size);
    let q_max = bb_max.clamp(Vec2::ZERO, vp_size);
    let desired_left = px((q_min.x * inv).floor());
    let desired_top = px((q_min.y * inv).floor());
    let desired_w = px(((q_max.x - q_min.x) * inv).ceil().max(2.0));
    let desired_h = px(((q_max.y - q_min.y) * inv).ceil().max(2.0));
    if style.left != desired_left
        || style.top != desired_top
        || style.width != desired_w
        || style.height != desired_h
    {
        style.left = desired_left;
        style.top = desired_top;
        style.width = desired_w;
        style.height = desired_h;
    }

    let quad_top_left = if wire_computed.size().x > 0.0 && wire_computed.size().y > 0.0 {
        wire_tf.to_scale_angle_translation().2 - wire_computed.size() * 0.5
    } else {
        vp_top_left + q_min
    };
    let p0 = p0_phys - quad_top_left;
    let p1 = p1_phys - quad_top_left;
    let p2 = p2_phys - quad_top_left;
    let p3 = p3_phys - quad_top_left;
    let feather = 1.0 * scale_factor;

    // Collect up to 8 unrelated node cards whose inflated capsule + fade envelope intersects this wire's bbox.
    let bb_min_phys = vp_top_left + q_min;
    let bb_max_phys = vp_top_left + q_max;
    let wire_mid_phys = eval_cubic(p0_phys, p1_phys, p2_phys, p3_phys, 0.5);
    let mut hits: Vec<(f32, Vec4)> = Vec::new();
    for occ in card_occluders {
        if occ.node_id == exclude_src_id || occ.node_id == exclude_dst_id {
            continue;
        }
        let reach = occ.inflated_half + Vec2::splat(occluder_fade_phys);
        if occ.center.x + reach.x < bb_min_phys.x
            || occ.center.x - reach.x > bb_max_phys.x
            || occ.center.y + reach.y < bb_min_phys.y
            || occ.center.y - reach.y > bb_max_phys.y
        {
            continue;
        }
        let local_center = occ.center - quad_top_left;
        let dist2 = occ.center.distance_squared(wire_mid_phys);
        hits.push((
            dist2,
            Vec4::new(
                local_center.x,
                local_center.y,
                occ.inflated_half.x,
                occ.inflated_half.y,
            ),
        ));
    }
    if hits.len() > MAX_WIRE_OCCLUDERS {
        hits.sort_by(|a, b| a.0.total_cmp(&b.0));
        hits.truncate(MAX_WIRE_OCCLUDERS);
    }
    let occluder_count = hits.len() as f32;
    let mut occluders = [Vec4::ZERO; MAX_WIRE_OCCLUDERS];
    for (slot, (_, v)) in occluders.iter_mut().zip(hits.into_iter()) {
        *slot = v;
    }
    let occluder_extra = Vec4::new(occluder_min_alpha, occluder_corner_cap_phys, 0.0, 0.0);

    if let Some(existing) = materials.get(mat_handle) {
        let same_occs = (existing.occluder_count - occluder_count).abs() < 0.01
            && (existing.occluder_fade - occluder_fade_phys).abs() < 0.05
            && existing.occluder_extra.distance_squared(occluder_extra) < 0.01
            && existing
                .occluders
                .iter()
                .zip(occluders.iter())
                .take(occluder_count as usize)
                .all(|(a, b)| a.distance_squared(*b) < 0.04);
        let same = same_occs
            && existing.p0.distance_squared(p0) < 0.01
            && existing.p1.distance_squared(p1) < 0.01
            && existing.p2.distance_squared(p2) < 0.01
            && existing.p3.distance_squared(p3) < 0.01
            && existing.color.distance_squared(color) < 1e-5
            && (existing.width - width).abs() < 0.01
            && (existing.dash_count - dash_count).abs() < 0.01
            && (existing.dash_ratio - dash_ratio).abs() < 0.01
            && (existing.dash_offset - dash_offset).abs() < 0.005
            && (existing.fade_end - fade_end).abs() < 0.01;
        if same {
            return;
        }
    }

    if let Some(mut mat) = materials.get_mut(mat_handle) {
        mat.p0 = p0;
        mat.p1 = p1;
        mat.p2 = p2;
        mat.p3 = p3;
        mat.color = color;
        mat.width = width;
        mat.feather = feather;
        mat.dash_count = dash_count;
        mat.dash_ratio = dash_ratio;
        mat.dash_offset = dash_offset;
        mat.fade_end = fade_end;
        mat.occluder_count = occluder_count;
        mat.occluder_fade = occluder_fade_phys;
        mat.occluder_extra = occluder_extra;
        mat.occluders = occluders;
    }
}

struct RerouteNodeMeta {
    reroute_pos: Vec2,
    dst_center: Vec2,
    all_call: bool,
    all_cond: bool,
    any_selected: bool,
    any_playing: bool,
    portal_count: usize,
    portal_num: usize,
    portal_accent: Color,
    single_portal_source_id: Option<String>,
}

#[derive(SystemParam)]
#[allow(clippy::type_complexity)]
struct WireOverlayQueries<'w, 's> {
    pills: Query<
        'w,
        's,
        (
            &'static mut GraphWirePortalPill,
            &'static mut Node,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
            &'static ComputedNode,
        ),
        (
            Without<GraphViewport>,
            Without<GraphWireView>,
            Without<PortalPillDot>,
            Without<GraphGroupFrameView>,
            Without<GraphGroupBadge>,
            Without<GraphNodeCard>,
            Without<GraphRerouteDot>,
        ),
    >,
    pill_dots: Query<
        'w,
        's,
        (&'static PortalPillDot, &'static mut Node, &'static mut BackgroundColor),
        (
            Without<GraphWirePortalPill>,
            Without<GraphWireView>,
            Without<GraphGroupFrameView>,
            Without<GraphGroupBadge>,
            Without<GraphNodeCard>,
            Without<GraphRerouteDot>,
        ),
    >,
    pill_texts: Query<
        'w,
        's,
        (&'static PortalPillText, &'static mut Text, &'static mut TextFont),
        Without<GraphGroupLabel>,
    >,
    reroutes: Query<
        'w,
        's,
        (
            &'static mut GraphRerouteDot,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
            &'static mut EntityCursor,
            &'static UiGlobalTransform,
        ),
        (
            Without<GraphViewport>,
            Without<GraphWireView>,
            Without<GraphWirePortalPill>,
            Without<PortalPillDot>,
            Without<GraphGroupFrameView>,
            Without<GraphGroupBadge>,
            Without<GraphNodeCard>,
        ),
    >,
    group_badges: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<GraphGroupBadge>,
            Without<GraphViewport>,
            Without<GraphWireView>,
            Without<GraphWirePortalPill>,
            Without<PortalPillDot>,
            Without<GraphGroupFrameView>,
            Without<GraphNodeCard>,
            Without<GraphRerouteDot>,
        ),
    >,
    group_labels: Query<
        'w,
        's,
        (&'static GraphGroupLabel, &'static mut TextFont),
        Without<PortalPillText>,
    >,
}

/// Runs in `PostUpdate` right after `UiSystems::Layout` so every Bezier wire, Reroute dot,
/// and portal badge matches the exact physical-pixel centers of its port dots on the same frame.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_wire_endpoints(
    view: Res<GraphCanvasView>,
    time: Res<Time>,
    mut materials: ResMut<Assets<ConnectionMaterial>>,
    mut q_wires: Query<
        (
            &mut GraphWireView,
            &MaterialNode<ConnectionMaterial>,
            &mut Node,
            &mut Visibility,
            &ComputedNode,
            &UiGlobalTransform,
        ),
        (
            Without<GraphViewport>,
            Without<GraphWirePortalPill>,
            Without<PortalPillDot>,
            Without<GraphGroupFrameView>,
            Without<GraphGroupBadge>,
            Without<GraphNodeCard>,
            Without<GraphRerouteDot>,
        ),
    >,
    mut overlays: WireOverlayQueries,
    mut q_group_frames: Query<
        (&GraphGroupFrameView, &mut Node, &mut Visibility),
        (
            Without<GraphViewport>,
            Without<GraphWireView>,
            Without<GraphWirePortalPill>,
            Without<PortalPillDot>,
            Without<GraphGroupBadge>,
            Without<GraphNodeCard>,
            Without<GraphRerouteDot>,
        ),
    >,
    q_cards: Query<
        (&GraphNodeCard, &ComputedNode, &UiGlobalTransform),
        (
            Without<GraphViewport>,
            Without<GraphWireView>,
            Without<GraphWirePortalPill>,
            Without<PortalPillDot>,
            Without<GraphGroupFrameView>,
            Without<GraphGroupBadge>,
            Without<GraphRerouteDot>,
        ),
    >,
    q_outputs: Query<(&GraphOutputPortAnchor, &UiGlobalTransform)>,
    q_inputs: Query<(&GraphInputPortAnchor, &UiGlobalTransform)>,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok((vp_computed, vp_tf)) = q_vp.single() else {
        return;
    };
    let (_s, _a, vp_center) = vp_tf.to_scale_angle_translation();
    let vp_size = vp_computed.size();
    if vp_size.x <= 1.0 || vp_size.y <= 1.0 {
        return;
    }
    let vp_top_left = vp_center - vp_size * 0.5;
    let inv = vp_computed.inverse_scale_factor();
    let scale_factor = if inv > 0.0 { 1.0 / inv } else { 1.0 };
    let elapsed = time.elapsed_secs();

    // Index live card selection, playing state, physical AABBs, and inflated capsule occluders.
    let zoom = view.zoom.max(MIN_ZOOM);
    let occ_pad_x = 12.0 * zoom * scale_factor;
    let occ_pad_y = 14.0 * zoom * scale_factor;
    let occ_fade_phys = 40.0 * zoom * scale_factor;
    let occ_corner_cap_phys = 3.2 * occ_pad_x;

    let mut selected_ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut playing_ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut card_rects: std::collections::HashMap<&str, (Vec2, Vec2)> =
        std::collections::HashMap::new();
    let mut card_occluders: Vec<CardOccluderPhys<'_>> = Vec::new();
    for (card, computed, tf) in &q_cards {
        if card.is_selected {
            selected_ids.insert(card.node_id.as_str());
        }
        if card.is_playing {
            playing_ids.insert(card.node_id.as_str());
        }
        let sz = computed.size();
        if sz.x > 1.0 && sz.y > 1.0 {
            let (scale, _a, center) = tf.to_scale_angle_translation();
            let half = Vec2::new(sz.x * scale.x.abs(), sz.y * scale.y.abs()) * 0.5;
            card_rects.insert(card.node_id.as_str(), (center - half, center + half));
            card_occluders.push(CardOccluderPhys {
                node_id: card.node_id.as_str(),
                center,
                inflated_half: half + Vec2::new(occ_pad_x, occ_pad_y),
            });
        }
    }

    // Update non-blocking translucent loop/group backdrop frames around their member cards,
    // scaling frame chrome and title badges smoothly with canvas zoom.
    let group_ui_scale = zoom.clamp(0.42, 1.85);
    let desired_frame_pad = UiRect::all(px((6.0 * group_ui_scale).round().max(2.0)));
    let desired_frame_border = UiRect::all(px((1.5 * group_ui_scale).clamp(1.0, 2.5)));
    let desired_frame_radius = BorderRadius::all(px((10.0 * group_ui_scale).round().max(4.0)));
    for (frame, mut style, mut vis) in &mut q_group_frames {
        let mut min_p = Vec2::splat(f32::INFINITY);
        let mut max_p = Vec2::splat(f32::NEG_INFINITY);
        let mut found = false;
        for id in &frame.member_node_ids {
            if let Some(&(tl, br)) = card_rects.get(id.as_str()) {
                min_p = min_p.min(tl);
                max_p = max_p.max(br);
                found = true;
            }
        }
        if !found {
            if *vis != Visibility::Hidden {
                *vis = Visibility::Hidden;
            }
            continue;
        }
        let nest = frame.extra_nesting_levels as f32;
        let pad_side = (18.0 + nest * 12.0) * zoom * scale_factor;
        let pad_bottom = (16.0 + nest * 12.0) * zoom * scale_factor;
        let pad_top = (36.0 + nest * 24.0) * zoom * scale_factor;
        let f_min = (min_p - Vec2::new(pad_side, pad_top)) - vp_top_left;
        let f_max = (max_p + Vec2::new(pad_side, pad_bottom)) - vp_top_left;

        if f_max.x < 0.0 || f_max.y < 0.0 || f_min.x > vp_size.x || f_min.y > vp_size.y {
            if *vis != Visibility::Hidden {
                *vis = Visibility::Hidden;
            }
            continue;
        }
        if *vis != Visibility::Inherited {
            *vis = Visibility::Inherited;
        }
        let desired_left = px((f_min.x * inv).floor());
        let desired_top = px((f_min.y * inv).floor());
        let desired_w = px(((f_max.x - f_min.x) * inv).ceil().max(40.0 * group_ui_scale));
        let desired_h = px(((f_max.y - f_min.y) * inv).ceil().max(40.0 * group_ui_scale));
        if style.left != desired_left
            || style.top != desired_top
            || style.width != desired_w
            || style.height != desired_h
            || style.padding != desired_frame_pad
            || style.border != desired_frame_border
            || style.border_radius != desired_frame_radius
        {
            style.left = desired_left;
            style.top = desired_top;
            style.width = desired_w;
            style.height = desired_h;
            style.padding = desired_frame_pad;
            style.border = desired_frame_border;
            style.border_radius = desired_frame_radius;
        }
    }
    let desired_badge_pad = UiRect::axes(
        px((7.0 * group_ui_scale).round().max(3.0)),
        px((2.0 * group_ui_scale).round().max(1.0)),
    );
    let desired_badge_gap = px((5.0 * group_ui_scale).round().max(2.0));
    let desired_badge_radius = BorderRadius::all(px((5.0 * group_ui_scale).round().max(2.0)));
    for mut badge_style in &mut overlays.group_badges {
        if badge_style.padding != desired_badge_pad
            || badge_style.column_gap != desired_badge_gap
            || badge_style.border_radius != desired_badge_radius
        {
            badge_style.padding = desired_badge_pad;
            badge_style.column_gap = desired_badge_gap;
            badge_style.border_radius = desired_badge_radius;
        }
    }
    for (label, mut font) in &mut overlays.group_labels {
        let target_px = (label.base_size * group_ui_scale).clamp(6.0, 20.0);
        let desired_fs = FontSize::Px((target_px * 2.0).round() * 0.5);
        if font.font_size != desired_fs {
            font.font_size = desired_fs;
        }
    }

    // Index port anchors once per frame in O(N + P) so wire tracking stays O(W).
    let mut outputs_map: std::collections::HashMap<(&str, usize), Vec2> =
        std::collections::HashMap::new();
    for (anchor, tf) in &q_outputs {
        outputs_map.insert(
            (anchor.node_id.as_str(), anchor.port_index),
            tf.to_scale_angle_translation().2,
        );
    }
    let mut inputs_map: std::collections::HashMap<(&str, Option<&str>), Vec2> =
        std::collections::HashMap::new();
    for (anchor, tf) in &q_inputs {
        inputs_map.insert(
            (anchor.node_id.as_str(), anchor.script_path.as_deref()),
            tf.to_scale_angle_translation().2,
        );
    }

    let world_scale = (view.zoom.max(MIN_ZOOM) * scale_factor).max(0.01);
    let stub_len_phys = 80.0 * world_scale;
    let active_motion = view.panning
        || view.dragging_minimap
        || view.dragging_node.is_some()
        || view.offset != view.target_offset
        || view.zoom != view.target_zoom;
    let pad_phys = (if active_motion { 120.0 } else { 24.0 }) * scale_factor;
    let reroute_offset_phys = REROUTE_WORLD_OFFSET_X * world_scale;

    // Pass 0: Locate all Blender-style Reroute dots (one per multi-input target anchor),
    // reading each world-space `GraphRerouteDot`'s exact same-frame `UiGlobalTransform` center.
    let mut reroute_dot_centers: std::collections::HashMap<(String, String), Vec2> =
        std::collections::HashMap::new();
    for (dot, _, _, _, dot_tf) in &overlays.reroutes {
        reroute_dot_centers.insert(
            dot.target_channel_key.clone(),
            dot_tf.to_scale_angle_translation().2,
        );
    }
    let mut reroute_map: std::collections::BTreeMap<(String, String), RerouteNodeMeta> =
        std::collections::BTreeMap::new();
    for (wire, _, _, _, _, _) in &q_wires {
        if wire.role != WireRole::RerouteTrunk {
            continue;
        }
        let Some(dst_center) = inputs_map
            .get(&(wire.target_node_id.as_str(), Some(wire.target_script.as_str())))
            .or_else(|| inputs_map.get(&(wire.target_node_id.as_str(), None)))
            .copied()
        else {
            continue;
        };
        let key = (wire.target_node_id.clone(), wire.target_script.clone());
        let reroute_pos = reroute_dot_centers.get(&key).copied().unwrap_or_else(|| {
            let card_left_phys = card_rects
                .get(wire.target_node_id.as_str())
                .map(|(tl, _)| tl.x)
                .unwrap_or(dst_center.x - 16.0 * world_scale);
            Vec2::new(card_left_phys - reroute_offset_phys, dst_center.y)
        });
        let dst_sel = selected_ids.contains(wire.target_node_id.as_str());
        let dst_play = playing_ids.contains(wire.target_node_id.as_str());
        reroute_map.insert(
            key,
            RerouteNodeMeta {
                reroute_pos,
                dst_center,
                all_call: true,
                all_cond: true,
                any_selected: dst_sel,
                any_playing: dst_play,
                portal_count: 0,
                portal_num: 0,
                portal_accent: PORTAL_PALETTE[0],
                single_portal_source_id: None,
            },
        );
    }

    // Pass 1: Classify which full edges are truncated into paired portals (with hysteresis),
    // routing all multi-input edges directly into their target's Reroute dot.
    let mut truncated_map: std::collections::BTreeMap<usize, TruncatedEdgeMeta> =
        std::collections::BTreeMap::new();
    for (mut wire, _, _, _, _, _) in &mut q_wires {
        if wire.role != WireRole::Full {
            continue;
        }
        let Some(&src_center) =
            outputs_map.get(&(wire.source_node_id.as_str(), wire.source_port_index))
        else {
            continue;
        };
        let Some(raw_dst_center) = inputs_map
            .get(&(wire.target_node_id.as_str(), Some(wire.target_script.as_str())))
            .or_else(|| inputs_map.get(&(wire.target_node_id.as_str(), None)))
            .copied()
        else {
            continue;
        };

        let ch_key = (wire.target_node_id.clone(), wire.target_script.clone());
        let effective_dst = if let Some(rr) = reroute_map.get_mut(&ch_key) {
            rr.all_call &= wire.is_call;
            rr.all_cond &= wire.conditional && !wire.is_call;
            if selected_ids.contains(wire.source_node_id.as_str()) {
                rr.any_selected = true;
            }
            if playing_ids.contains(wire.source_node_id.as_str()) {
                rr.any_playing = true;
            }
            rr.reroute_pos
        } else {
            raw_dst_center
        };

        let world_delta = (effective_dst - src_center) / world_scale;
        let world_dist = world_delta.length();
        let is_truncated = if wire.was_truncated {
            world_delta.x < -140.0 || world_dist > 920.0
        } else {
            world_delta.x < -220.0 || world_dist > 1050.0
        };
        wire.was_truncated = is_truncated;
        if is_truncated {
            let full_curve =
                compute_full_wire_bezier(src_center, effective_dst, world_scale, 0.0);
            let t_src = find_prefix_stub_t(
                full_curve.0,
                full_curve.1,
                full_curve.2,
                full_curve.3,
                stub_len_phys,
                world_scale,
            );
            let t_dst = find_suffix_stub_t(
                full_curve.0,
                full_curve.1,
                full_curve.2,
                full_curve.3,
                stub_len_phys,
                world_scale,
            );
            let src_stub = split_cubic_prefix(
                full_curve.0,
                full_curve.1,
                full_curve.2,
                full_curve.3,
                t_src,
            );
            let dst_stub = split_cubic_suffix(
                full_curve.0,
                full_curve.1,
                full_curve.2,
                full_curve.3,
                t_dst,
            );
            if let Some(rr) = reroute_map.get_mut(&ch_key) {
                rr.portal_count += 1;
                if rr.portal_count == 1 {
                    rr.single_portal_source_id = Some(wire.source_node_id.clone());
                } else {
                    rr.single_portal_source_id = None;
                }
            }
            truncated_map.insert(
                wire.edge_key,
                TruncatedEdgeMeta {
                    src_center,
                    dst_center: effective_dst,
                    src_card_rect: card_rects.get(wire.source_node_id.as_str()).copied(),
                    dst_card_rect: card_rects.get(wire.target_node_id.as_str()).copied(),
                    target_channel_key: ch_key,
                    full_curve,
                    src_stub,
                    dst_stub,
                    is_call: wire.is_call,
                    conditional: wire.conditional,
                    show_target_end: true,
                    channel_count: 1,
                    channel_expanded: false,
                    merged_all_call: wire.is_call,
                    merged_all_cond: wire.conditional,
                    portal_num: 0,
                    accent: PORTAL_PALETTE[0],
                },
            );
        }
    }

    // Group truncated edges by target channel `(target_node_id, target_script)`:
    // - If a target has a Blender-style Reroute dot (`>= 2` incoming edges), the Reroute dot
    //   itself displays the channel number `(1)` when collapsed, and clicking it splits out all
    //   incoming portals as fanned large pills curving straight into the Reroute dot!
    let mut target_channels: std::collections::BTreeMap<(String, String), Vec<usize>> =
        std::collections::BTreeMap::new();
    for (&edge_key, meta) in &truncated_map {
        target_channels
            .entry(meta.target_channel_key.clone())
            .or_default()
            .push(edge_key);
    }
    for (ch_idx, (ch_key, keys)) in target_channels.iter_mut().enumerate() {
        let channel_num = ch_idx + 1;
        let base_accent = PORTAL_PALETTE[ch_idx % PORTAL_PALETTE.len()];
        let count = keys.len();
        keys.sort_by(|a, b| {
            let ya = truncated_map.get(a).map_or(0.0, |m| m.src_center.y);
            let yb = truncated_map.get(b).map_or(0.0, |m| m.src_center.y);
            ya.total_cmp(&yb).then_with(|| a.cmp(b))
        });

        let has_reroute = reroute_map.contains_key(ch_key);
        let is_expanded = count > 1 && view.expanded_portal_target.as_ref() == Some(ch_key);
        let all_call = keys
            .iter()
            .all(|k| truncated_map.get(k).is_some_and(|m| m.is_call));
        let all_cond = keys
            .iter()
            .all(|k| truncated_map.get(k).is_some_and(|m| m.conditional && !m.is_call));

        if let Some(rr) = reroute_map.get_mut(ch_key) {
            rr.portal_num = channel_num;
            rr.portal_accent = base_accent;
        }

        for (slot, &edge_key) in keys.iter().enumerate() {
            let Some(meta) = truncated_map.get_mut(&edge_key) else {
                continue;
            };
            meta.portal_num = channel_num;
            meta.channel_count = count;
            meta.channel_expanded = is_expanded;
            meta.merged_all_call = all_call;
            meta.merged_all_cond = all_cond;

            if has_reroute {
                if !is_expanded {
                    // Collapsed Reroute hub: render the small Blender Reroute dot `●` + trunk wire
                    // into the card, AND extend a fading incoming stub + compact pill to its left
                    // (matching normal portal wires).
                    meta.accent = base_accent;
                    meta.show_target_end = slot == 0;
                    if slot == 0 && count > 1 {
                        let reach_x = 54.0 * world_scale;
                        let stub_start = Vec2::new(meta.dst_center.x - reach_x, meta.dst_center.y);
                        let handle_x = reach_x * 0.45;
                        meta.dst_stub = (
                            stub_start,
                            stub_start + Vec2::new(handle_x, 0.0),
                            meta.dst_center - Vec2::new(handle_x, 0.0),
                            meta.dst_center,
                        );
                    }
                } else {
                    // Expanded/split: fan individual large source pills cleanly into the Reroute dot!
                    meta.accent = PORTAL_PALETTE[(ch_idx + slot) % PORTAL_PALETTE.len()];
                    meta.show_target_end = true;
                    let fan_pill_scale = zoom.clamp(0.48, 1.70);
                    let fan_pill_h = (20.0 * fan_pill_scale).round().clamp(11.0, 34.0);
                    let slot_pitch_phys = (fan_pill_h + (8.0 * fan_pill_scale).clamp(4.0, 12.0)) * scale_factor;
                    let fan_y = (slot as f32 - (count as f32 - 1.0) * 0.5) * slot_pitch_phys;
                    let reach_x = (64.0 * zoom.max(0.55)) * scale_factor;
                    let stub_start =
                        Vec2::new(meta.dst_center.x - reach_x, meta.dst_center.y + fan_y);
                    let handle_x = reach_x * 0.52;
                    meta.dst_stub = (
                        stub_start,
                        stub_start + Vec2::new(handle_x, 0.0),
                        meta.dst_center - Vec2::new(handle_x, 0.0),
                        meta.dst_center,
                    );
                }
            } else {
                // Single-input target (no Reroute dot).
                meta.accent = base_accent;
                meta.show_target_end = true;
            }
        }
    }

    // Pass 2: Update all GPU Bezier wires (full wires, hover previews, fading portal stubs, external rays, drag preview).
    let mut async_arc_active = false;
    let mut drag_preview_active = false;
    for (wire, mat_node, mut style, mut vis, wire_computed, wire_tf) in &mut q_wires {
        match wire.role {
            WireRole::DragPreview => {
                let Some(drag) = &view.wire_drag else {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                };
                let src_center = outputs_map
                    .get(&(drag.source_node_id.as_str(), drag.source_port_index))
                    .copied()
                    .unwrap_or_else(|| vp_top_left + drag.start_screen_logical * scale_factor);
                let dst_center = drag
                    .hovered_target
                    .as_ref()
                    .and_then(|(tid, tscript)| {
                        inputs_map
                            .get(&(tid.as_str(), Some(tscript.as_str())))
                            .or_else(|| inputs_map.get(&(tid.as_str(), None)))
                            .copied()
                    })
                    .unwrap_or_else(|| vp_top_left + drag.cursor_screen_logical * scale_factor);
                let (p0, p1, p2, p3) =
                    compute_full_wire_bezier(src_center, dst_center, world_scale, 0.0);
                let preview_color = if drag.is_call {
                    colors::WIRE_CALL
                } else if drag.hovered_target.is_some() {
                    colors::PLAY_GREEN
                } else {
                    colors::GRAPH_NODE_SELECTED_BORDER
                };
                let span_len = (dst_center - src_center).length().max(40.0);
                let width = (2.8 * zoom).clamp(1.8, 4.4) * scale_factor;
                let dash_count = (span_len / (16.0 * scale_factor)).clamp(3.0, 28.0);
                apply_wire_bezier(
                    p0,
                    p1,
                    p2,
                    p3,
                    color_to_linear_vec4(preview_color),
                    width,
                    dash_count,
                    if drag.is_call { 0.45 } else { 0.72 },
                    elapsed * 2.2,
                    0.0,
                    "",
                    "",
                    &[],
                    occ_fade_phys,
                    occ_corner_cap_phys,
                    0.0,
                    vp_top_left,
                    vp_size,
                    inv,
                    scale_factor,
                    pad_phys,
                    &mat_node.0,
                    &mut style,
                    &mut vis,
                    wire_computed,
                    wire_tf,
                    &mut materials,
                );
                drag_preview_active = true;
            }
            WireRole::ExternalExit => {
                let Some(&src_center) =
                    outputs_map.get(&(wire.source_node_id.as_str(), wire.source_port_index))
                else {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                };
                let ray_len = 140.0 * world_scale;
                let dst_center = src_center + Vec2::new(ray_len, 0.0);
                let dx = ray_len * 0.42;
                let highlighted = selected_ids.contains(wire.source_node_id.as_str());
                let connected_to_playing = playing_ids.contains(wire.source_node_id.as_str());
                let (color, width, dash_count, dash_ratio) = wire_style_params(
                    wire.is_call,
                    wire.conditional,
                    highlighted,
                    ray_len,
                    scale_factor,
                    zoom,
                );
                let dash_offset = if highlighted || connected_to_playing {
                    elapsed * 1.45
                } else {
                    0.0
                };
                apply_wire_bezier(
                    src_center,
                    src_center + Vec2::new(dx, 0.0),
                    dst_center - Vec2::new(dx, 0.0),
                    dst_center,
                    color,
                    width,
                    dash_count,
                    dash_ratio,
                    dash_offset,
                    1.0,
                    wire.source_node_id.as_str(),
                    wire.target_node_id.as_str(),
                    &card_occluders,
                    occ_fade_phys,
                    occ_corner_cap_phys,
                    0.0,
                    vp_top_left,
                    vp_size,
                    inv,
                    scale_factor,
                    pad_phys,
                    &mat_node.0,
                    &mut style,
                    &mut vis,
                    wire_computed,
                    wire_tf,
                    &mut materials,
                );
            }
            WireRole::Full => {
                if let Some(meta) = truncated_map.get(&wire.edge_key) {
                    let edge_hovered = view.hovered_portal_edge == Some(wire.edge_key)
                        || view.hovered_portal_channel.as_ref() == Some(&meta.target_channel_key);
                    if edge_hovered {
                        let (p0, p1, p2, p3) = meta.full_curve;
                        let approx_len = cubic_approx_len(p0, p1, p2, p3);
                        let (mut color, width, dash_count, dash_ratio) = wire_style_params(
                            wire.is_call,
                            wire.conditional,
                            true,
                            approx_len,
                            scale_factor,
                            zoom,
                        );
                        // Reveal the full curve cleanly with subtle transparency over occluded nodes.
                        color.w *= 0.84;
                        apply_wire_bezier(
                            p0,
                            p1,
                            p2,
                            p3,
                            color,
                            width,
                            dash_count,
                            dash_ratio,
                            elapsed * 1.85,
                            0.0,
                            wire.source_node_id.as_str(),
                            wire.target_node_id.as_str(),
                            &card_occluders,
                            occ_fade_phys,
                            occ_corner_cap_phys,
                            0.14,
                            vp_top_left,
                            vp_size,
                            inv,
                            scale_factor,
                            pad_phys,
                            &mat_node.0,
                            &mut style,
                            &mut vis,
                            wire_computed,
                            wire_tf,
                            &mut materials,
                        );
                    } else if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                }

                let Some(&src_center) =
                    outputs_map.get(&(wire.source_node_id.as_str(), wire.source_port_index))
                else {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                };
                let Some(raw_dst_center) = inputs_map
                    .get(&(wire.target_node_id.as_str(), Some(wire.target_script.as_str())))
                    .or_else(|| inputs_map.get(&(wire.target_node_id.as_str(), None)))
                    .copied()
                else {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                };
                // Route normal fan-in wires smoothly into the target's Blender Reroute dot when present.
                let ch_key = (wire.target_node_id.clone(), wire.target_script.clone());
                let dst_center = reroute_map
                    .get(&ch_key)
                    .map_or(raw_dst_center, |rr| rr.reroute_pos);
                let dx = compute_normal_wire_dx(src_center, dst_center, world_scale);
                let p1 = src_center + Vec2::new(dx, 0.0);
                let p2 = dst_center - Vec2::new(dx, 0.0);
                let approx_len = cubic_approx_len(src_center, p1, p2, dst_center);
                let highlighted = selected_ids.contains(wire.source_node_id.as_str())
                    || selected_ids.contains(wire.target_node_id.as_str());
                let connected_to_playing = playing_ids.contains(wire.source_node_id.as_str())
                    || playing_ids.contains(wire.target_node_id.as_str());
                let (color, width, dash_count, dash_ratio) = wire_style_params(
                    wire.is_call,
                    wire.conditional,
                    highlighted,
                    approx_len,
                    scale_factor,
                    zoom,
                );
                let dash_offset = if highlighted || connected_to_playing {
                    elapsed * 1.45
                } else {
                    0.0
                };
                apply_wire_bezier(
                    src_center,
                    p1,
                    p2,
                    dst_center,
                    color,
                    width,
                    dash_count,
                    dash_ratio,
                    dash_offset,
                    0.0,
                    wire.source_node_id.as_str(),
                    wire.target_node_id.as_str(),
                    &card_occluders,
                    occ_fade_phys,
                    occ_corner_cap_phys,
                    0.0,
                    vp_top_left,
                    vp_size,
                    inv,
                    scale_factor,
                    pad_phys,
                    &mat_node.0,
                    &mut style,
                    &mut vis,
                    wire_computed,
                    wire_tf,
                    &mut materials,
                );
            }
            WireRole::PortalSourceStub | WireRole::PortalTargetStub => {
                let Some(meta) = truncated_map.get(&wire.edge_key) else {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                };
                if wire.role == WireRole::PortalTargetStub && !meta.show_target_end {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                }
                // Hide redundant stubs while the full wire is revealed on hover to prevent double-blending.
                let is_hovered = view.hovered_portal_edge == Some(wire.edge_key)
                    || view.hovered_portal_channel.as_ref() == Some(&meta.target_channel_key);
                if is_hovered {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                }
                let highlighted = selected_ids.contains(wire.source_node_id.as_str())
                    || selected_ids.contains(wire.target_node_id.as_str());
                let connected_to_playing = playing_ids.contains(wire.source_node_id.as_str())
                    || playing_ids.contains(wire.target_node_id.as_str());
                let ((p0, p1, p2, p3), fade_end, stub_is_call, stub_cond) =
                    if wire.role == WireRole::PortalSourceStub {
                        (meta.src_stub, 1.0_f32, wire.is_call, wire.conditional)
                    } else if meta.channel_count > 1 && !meta.channel_expanded {
                        (
                            meta.dst_stub,
                            -1.0_f32,
                            meta.merged_all_call,
                            meta.merged_all_cond,
                        )
                    } else {
                        (meta.dst_stub, -1.0_f32, wire.is_call, wire.conditional)
                    };
                let approx_len = cubic_approx_len(p0, p1, p2, p3);
                // Preserve exact `goto` (solid) / `conditional` (dashed green) / `call` (dashed cyan) semantics!
                let (color, width, dash_count, dash_ratio) = wire_style_params(
                    stub_is_call,
                    stub_cond,
                    highlighted,
                    approx_len,
                    scale_factor,
                    zoom,
                );
                let dash_offset = if is_hovered || highlighted || connected_to_playing {
                    elapsed * 1.65
                } else {
                    0.0
                };
                apply_wire_bezier(
                    p0,
                    p1,
                    p2,
                    p3,
                    color,
                    width,
                    dash_count,
                    dash_ratio,
                    dash_offset,
                    fade_end,
                    wire.source_node_id.as_str(),
                    wire.target_node_id.as_str(),
                    &card_occluders,
                    occ_fade_phys,
                    occ_corner_cap_phys,
                    0.0,
                    vp_top_left,
                    vp_size,
                    inv,
                    scale_factor,
                    pad_phys,
                    &mat_node.0,
                    &mut style,
                    &mut vis,
                    wire_computed,
                    wire_tf,
                    &mut materials,
                );
            }
            WireRole::AsyncTaskLink => {
                let is_active = view.hovered_task_handle.as_deref()
                    == Some(wire.target_script.as_str())
                    || view.selected_task_handle.as_deref()
                        == Some(wire.target_script.as_str());
                if !is_active {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                }
                let (Some(&(src_min, src_max)), Some(&(dst_min, dst_max))) = (
                    card_rects.get(wire.source_node_id.as_str()),
                    card_rects.get(wire.target_node_id.as_str()),
                ) else {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                };
                async_arc_active = true;
                let p0 = Vec2::new((src_min.x + src_max.x) * 0.5, src_min.y);
                let p3 = Vec2::new((dst_min.x + dst_max.x) * 0.5, dst_min.y);
                let dist = p0.distance(p3);
                let lift = (dist * 0.24).clamp(40.0, 150.0) * scale_factor;
                let top_y = p0.y.min(p3.y) - lift;
                let p1 = Vec2::new(p0.x.lerp(p3.x, 0.28), top_y);
                let p2 = Vec2::new(p0.x.lerp(p3.x, 0.72), top_y);
                let approx_len = cubic_approx_len(p0, p1, p2, p3);
                let base_color =
                    crate::theme::color_to_linear_vec4(crate::model::task_color(wire.source_port_index));
                let dash_count = (approx_len / (16.0 * scale_factor)).clamp(5.0, 48.0);
                let width = (2.4 * zoom.clamp(0.55, 1.45)) * scale_factor;
                apply_wire_bezier(
                    p0,
                    p1,
                    p2,
                    p3,
                    base_color,
                    width,
                    dash_count,
                    0.55,
                    elapsed * 1.65,
                    0.0,
                    wire.source_node_id.as_str(),
                    wire.target_node_id.as_str(),
                    &card_occluders,
                    0.0,
                    occ_corner_cap_phys,
                    0.0,
                    vp_top_left,
                    vp_size,
                    inv,
                    scale_factor,
                    pad_phys,
                    &mat_node.0,
                    &mut style,
                    &mut vis,
                    wire_computed,
                    wire_tf,
                    &mut materials,
                );
            }
            WireRole::RerouteTrunk => {
                let ch_key = (wire.target_node_id.clone(), wire.target_script.clone());
                let Some(rr) = reroute_map.get(&ch_key) else {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                };
                let ch_hovered = view.hovered_portal_channel.as_ref() == Some(&ch_key)
                    || view.hovered_portal_edge.is_some_and(|ek| {
                        truncated_map
                            .get(&ek)
                            .is_some_and(|m| m.target_channel_key == ch_key)
                    });
                let highlighted = rr.any_selected || ch_hovered;
                let trunk_len = rr.reroute_pos.distance(rr.dst_center);
                let (color, width, dash_count, dash_ratio) = wire_style_params(
                    rr.all_call,
                    rr.all_cond,
                    highlighted,
                    trunk_len,
                    scale_factor,
                    zoom,
                );
                let dash_offset = if highlighted || rr.any_playing {
                    elapsed * 1.45
                } else {
                    0.0
                };
                let p0 = rr.reroute_pos;
                let p3 = rr.dst_center;
                let p1 = p0.lerp(p3, 0.33);
                let p2 = p0.lerp(p3, 0.67);
                apply_wire_bezier(
                    p0,
                    p1,
                    p2,
                    p3,
                    color,
                    width,
                    dash_count,
                    dash_ratio,
                    dash_offset,
                    0.0,
                    wire.target_node_id.as_str(),
                    wire.target_node_id.as_str(),
                    &card_occluders,
                    occ_fade_phys,
                    occ_corner_cap_phys,
                    0.0,
                    vp_top_left,
                    vp_size,
                    inv,
                    scale_factor,
                    pad_phys,
                    &mat_node.0,
                    &mut style,
                    &mut vis,
                    wire_computed,
                    wire_tf,
                    &mut materials,
                );
            }
        }
    }

    // Pass 3: Position & style paired interactive Portal pills right at the curved stub tips.
    let hovered_edge_channel: Option<(String, String)> = view
        .hovered_portal_edge
        .and_then(|ek| truncated_map.get(&ek))
        .map(|m| m.target_channel_key.clone());

    let mut need_redraw = drag_preview_active || async_arc_active;
    let margin_phys = 180.0 * scale_factor;
    let pill_scale = zoom.clamp(0.48, 1.70);
    let pill_h = (20.0 * pill_scale).round().clamp(11.0, 34.0);
    let half_h = pill_h * 0.5;
    let pill_pad_x = (6.0 * pill_scale).round().clamp(3.0, 11.0);
    let pill_gap = (5.0 * pill_scale).round().clamp(2.5, 9.0);
    let pill_border_w = (1.0 * pill_scale).clamp(0.8, 1.8);
    let desired_pill_h = px(pill_h);
    let desired_pill_pad = UiRect::axes(px(pill_pad_x), px(0.0));
    let desired_pill_gap = px(pill_gap);
    let desired_pill_border = UiRect::all(px(pill_border_w));
    let desired_pill_radius = BorderRadius::all(px(half_h));
    for (mut pill, mut style, mut bg, mut border, pill_computed) in &mut overlays.pills {
        let Some(meta) = truncated_map.get(&pill.edge_key) else {
            pill.is_merged_collapsed = false;
            if style.display != Display::None {
                style.display = Display::None;
            }
            continue;
        };
        if !pill.is_source_end && !meta.show_target_end {
            pill.is_merged_collapsed = false;
            if style.display != Display::None {
                style.display = Display::None;
            }
            continue;
        }
        pill.is_merged_collapsed =
            !pill.is_source_end && meta.channel_count > 1 && !meta.channel_expanded;

        let tip = if pill.is_source_end {
            meta.src_stub.3
        } else {
            meta.dst_stub.0
        };
        let tip_vp = tip - vp_top_left;
        if tip_vp.x < -margin_phys
            || tip_vp.y < -margin_phys
            || tip_vp.x > vp_size.x + margin_phys
            || tip_vp.y > vp_size.y + margin_phys
        {
            if style.display != Display::None {
                style.display = Display::None;
            }
            continue;
        }

        let just_shown = style.display == Display::None;
        if just_shown {
            style.display = Display::Flex;
            need_redraw = true;
        }
        let tip_logical = tip_vp * inv;
        let pill_w = if pill_computed.size().x > 1.0 {
            pill_computed.size().x * inv
        } else {
            need_redraw = true;
            64.0 * pill_scale
        };
        // Merged/expanded target pills attach flush to the left end of their horizontal fanned stub;
        // single curved stubs extend cleanly along their tangent with elbow clearance.
        let nudge_amt = 16.0 * pill_scale;
        let (extend_right, vertical_nudge) = if !pill.is_source_end && meta.channel_count > 1 {
            (false, 0.0)
        } else if pill.is_source_end {
            let turned_back = (meta.src_stub.3.x - meta.src_stub.2.x) < 0.0;
            let dy_dir = (meta.src_stub.3.y - meta.src_center.y).signum();
            let nudge = if turned_back {
                if dy_dir == 0.0 { nudge_amt } else { dy_dir * nudge_amt }
            } else {
                0.0
            };
            (!turned_back, nudge)
        } else {
            let turned_back = (meta.dst_stub.1.x - meta.dst_stub.0.x) < 0.0;
            let dy_dir = (meta.dst_stub.0.y - meta.dst_center.y).signum();
            let nudge = if turned_back {
                if dy_dir == 0.0 { -nudge_amt } else { dy_dir * nudge_amt }
            } else {
                0.0
            };
            (turned_back, nudge)
        };
        let attach_overlap = (2.0 * pill_scale).round().max(1.0);
        let mut pill_left = if extend_right {
            (tip_logical.x - attach_overlap).round()
        } else {
            (tip_logical.x - pill_w + attach_overlap).round()
        };
        let pill_top = (tip_logical.y - half_h + vertical_nudge).round();
        // Keep the pill strictly outside its own node card (and left of its Reroute dot if present).
        let card_clearance = (8.0 * pill_scale).round().max(4.0);
        let rr_visual_radius = reroute_dot_visual_diameter_px(zoom) * 0.5;
        let rr_clearance = (rr_visual_radius + (6.0 * pill_scale).max(3.0)).round();
        if pill.is_source_end {
            if let Some((tl, br)) = meta.src_card_rect {
                let card_top = (tl.y - vp_top_left.y) * inv;
                let card_bot = (br.y - vp_top_left.y) * inv;
                let card_right = (br.x - vp_top_left.x) * inv;
                if pill_top + pill_h > card_top - 4.0 && pill_top < card_bot + 4.0 {
                    pill_left = pill_left.max((card_right + card_clearance).round());
                }
            }
        } else if let Some(rr) = reroute_map.get(&meta.target_channel_key) {
            let rr_x = (rr.reroute_pos.x - vp_top_left.x) * inv;
            let rr_y = (rr.reroute_pos.y - vp_top_left.y) * inv;
            if pill_top + pill_h > rr_y - 12.0 * pill_scale && pill_top < rr_y + 12.0 * pill_scale {
                pill_left = pill_left.min((rr_x - pill_w - rr_clearance).round());
            }
        } else if let Some((tl, br)) = meta.dst_card_rect {
            let card_top = (tl.y - vp_top_left.y) * inv;
            let card_bot = (br.y - vp_top_left.y) * inv;
            let card_left = (tl.x - vp_top_left.x) * inv;
            if pill_top + pill_h > card_top - 4.0 && pill_top < card_bot + 4.0 {
                pill_left = pill_left.min((card_left - pill_w - card_clearance).round());
            }
        }
        let desired_left = px(pill_left);
        let desired_top = px(pill_top);
        if style.left != desired_left
            || style.top != desired_top
            || style.height != desired_pill_h
            || style.padding != desired_pill_pad
            || style.column_gap != desired_pill_gap
            || style.border != desired_pill_border
            || style.border_radius != desired_pill_radius
        {
            style.left = desired_left;
            style.top = desired_top;
            style.height = desired_pill_h;
            style.padding = desired_pill_pad;
            style.column_gap = desired_pill_gap;
            style.border = desired_pill_border;
            style.border_radius = desired_pill_radius;
        }

        let is_hovered = view.hovered_portal_edge == Some(pill.edge_key)
            || view.hovered_portal_channel.as_ref() == Some(&meta.target_channel_key)
            || (pill.is_merged_collapsed
                && hovered_edge_channel.as_ref() == Some(&meta.target_channel_key));
        let desired_bg = if is_hovered {
            meta.accent.with_alpha(0.24)
        } else if !pill.is_source_end && meta.channel_expanded {
            meta.accent.with_alpha(0.14)
        } else {
            Color::srgba(0.11, 0.125, 0.148, 0.94)
        };
        let desired_border = if is_hovered || (!pill.is_source_end && meta.channel_expanded) {
            meta.accent
        } else {
            meta.accent.with_alpha(0.68)
        };
        if bg.0 != desired_bg {
            bg.0 = desired_bg;
        }
        if border.top != desired_border {
            *border = BorderColor::all(desired_border);
        }
    }

    let dot_sz = (8.0 * pill_scale).round().clamp(4.0, 14.0);
    let desired_dot_w = px(dot_sz);
    let desired_dot_radius = BorderRadius::all(px(dot_sz * 0.5));
    for (dot, mut dot_style, mut bg) in &mut overlays.pill_dots {
        let Some(meta) = truncated_map.get(&dot.edge_key) else {
            continue;
        };
        if bg.0 != meta.accent {
            bg.0 = meta.accent;
        }
        if dot_style.width != desired_dot_w
            || dot_style.height != desired_dot_w
            || dot_style.border_radius != desired_dot_radius
        {
            dot_style.width = desired_dot_w;
            dot_style.height = desired_dot_w;
            dot_style.border_radius = desired_dot_radius;
        }
    }

    let compact_labels = view.zoom < 0.58;
    let pill_font_px = (((10.0 * pill_scale).clamp(6.5, 17.0)) * 2.0).round() * 0.5;
    let desired_pill_fs = FontSize::Px(pill_font_px);
    for (pt, mut text, mut font) in &mut overlays.pill_texts {
        let Some(meta) = truncated_map.get(&pt.edge_key) else {
            continue;
        };
        if font.font_size != desired_pill_fs {
            font.font_size = desired_pill_fs;
            need_redraw = true;
        }
        let flow = "→";
        let desired = if !pt.is_source_end && meta.channel_count > 1 && !meta.channel_expanded {
            if compact_labels {
                format!("{flow} {} ×{}", meta.portal_num, meta.channel_count)
            } else {
                format!("×{} {flow} {}", meta.channel_count, meta.portal_num)
            }
        } else if !pt.is_source_end && meta.channel_expanded {
            // Split target pills always show full source labels for easy identification.
            format!("{} {flow} {}", pt.partner_label, meta.portal_num)
        } else if compact_labels {
            if pt.is_source_end {
                format!("{} {flow}", meta.portal_num)
            } else {
                format!("{flow} {}", meta.portal_num)
            }
        } else if pt.is_source_end {
            format!("{} {flow} {}", meta.portal_num, pt.partner_label)
        } else {
            format!("{} {flow} {}", pt.partner_label, meta.portal_num)
        };
        if text.0 != desired {
            text.0 = desired;
            need_redraw = true;
        }
    }

    // Pass 4: Style world-space Blender Reroute dots without mutating `Node` after `UiSystems::Layout`
    // (layout & `UiGlobalTransform` are driven in world space inside `GraphWorldLayer` before layout!).
    for (mut dot, mut bg, mut border, mut cursor, _) in &mut overlays.reroutes {
        let Some(rr) = reroute_map.get(&dot.target_channel_key) else {
            continue;
        };
        dot.portal_count = rr.portal_count;
        dot.single_portal_source_id = rr.single_portal_source_id.clone();

        let is_portal_hub = rr.portal_count > 0;
        let desired_cursor = if is_portal_hub {
            EntityCursor::System(SystemCursorIcon::Pointer)
        } else {
            EntityCursor::System(SystemCursorIcon::Default)
        };
        if *cursor != desired_cursor {
            *cursor = desired_cursor;
        }
        let is_expanded = is_portal_hub
            && rr.portal_count >= 2
            && view.expanded_portal_target.as_ref() == Some(&dot.target_channel_key);
        let is_hovered = is_portal_hub
            && (view.hovered_portal_channel.as_ref() == Some(&dot.target_channel_key)
                || hovered_edge_channel.as_ref() == Some(&dot.target_channel_key));

        let desired_bg = if is_portal_hub && (is_hovered || is_expanded) {
            rr.portal_accent.with_alpha(0.55)
        } else if rr.any_selected {
            colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.35)
        } else {
            Color::srgba(0.14, 0.155, 0.18, 0.96)
        };
        let desired_border = if is_portal_hub {
            if is_hovered || is_expanded {
                rr.portal_accent
            } else {
                rr.portal_accent.with_alpha(0.86)
            }
        } else if rr.any_selected {
            colors::GRAPH_NODE_SELECTED_BORDER
        } else if rr.all_call {
            colors::WIRE_CALL
        } else if rr.all_cond {
            colors::WIRE_CONDITIONAL
        } else {
            colors::WIRE_DIRECT
        };
        if bg.0 != desired_bg {
            bg.0 = desired_bg;
        }
        if border.top != desired_border {
            *border = BorderColor::all(desired_border);
        }
    }

    if need_redraw {
        redraw.write(RequestRedraw);
    }
}

fn rebuild_context_menu_on_change(
    project: Res<EditorProject>,
    mut menu: ResMut<GraphContextMenuState>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut q_overlay: Query<(Entity, &mut Node), With<GraphContextMenuOverlay>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if menu.last_built_revision == menu.revision {
        return;
    }
    let Ok((overlay_ent, mut style)) = q_overlay.single_mut() else {
        return;
    };
    menu.last_built_revision = menu.revision;
    redraw.write(RequestRedraw);

    commands.entity(overlay_ent).despawn_children();
    if !menu.open {
        style.display = Display::None;
        return;
    }

    let vp_logical = q_vp
        .single()
        .map(|c| c.size() * c.inverse_scale_factor())
        .unwrap_or(Vec2::new(720.0, 340.0));

    enum MenuItemSpec {
        Action {
            icon: Icon,
            label: String,
            action: GraphContextAction,
            danger: bool,
        },
        Divider,
    }

    let mut items: Vec<MenuItemSpec> = Vec::new();
    match &menu.target {
        ContextMenuTarget::Canvas => match &project.graph_scope {
            GraphScope::Root => {
                items.push(MenuItemSpec::Action {
                    icon: Icon::FilePlus,
                    label: "New Script".to_string(),
                    action: GraphContextAction::NewScriptHere,
                    danger: false,
                });
                items.push(MenuItemSpec::Action {
                    icon: Icon::FolderPlus,
                    label: "New Folder".to_string(),
                    action: GraphContextAction::NewFolderHere,
                    danger: false,
                });
                items.push(MenuItemSpec::Divider);
                items.push(MenuItemSpec::Action {
                    icon: Icon::LayoutGrid,
                    label: "Auto-Arrange Layout".to_string(),
                    action: GraphContextAction::AutoArrange,
                    danger: false,
                });
                items.push(MenuItemSpec::Action {
                    icon: Icon::Maximize,
                    label: "Fit Graph to View".to_string(),
                    action: GraphContextAction::FitGraph,
                    danger: false,
                });
            }
            GraphScope::Folder(_folder) => {
                items.push(MenuItemSpec::Action {
                    icon: Icon::FilePlus,
                    label: "New Script".to_string(),
                    action: GraphContextAction::NewScriptHere,
                    danger: false,
                });
                items.push(MenuItemSpec::Action {
                    icon: Icon::FolderPlus,
                    label: "New Subfolder".to_string(),
                    action: GraphContextAction::NewFolderHere,
                    danger: false,
                });
                items.push(MenuItemSpec::Divider);
                items.push(MenuItemSpec::Action {
                    icon: Icon::LayoutGrid,
                    label: "Auto-Arrange Layout".to_string(),
                    action: GraphContextAction::AutoArrange,
                    danger: false,
                });
                items.push(MenuItemSpec::Action {
                    icon: Icon::Maximize,
                    label: "Fit Graph to View".to_string(),
                    action: GraphContextAction::FitGraph,
                    danger: false,
                });
                items.push(MenuItemSpec::Action {
                    icon: Icon::ArrowLeft,
                    label: "Back to Home".to_string(),
                    action: GraphContextAction::StepUpScope,
                    danger: false,
                });
            }
            GraphScope::Script(_) => {
                items.push(MenuItemSpec::Action {
                    icon: Icon::LayoutGrid,
                    label: "Auto-Arrange Blocks".to_string(),
                    action: GraphContextAction::AutoArrange,
                    danger: false,
                });
                items.push(MenuItemSpec::Action {
                    icon: Icon::Maximize,
                    label: "Fit Graph to View".to_string(),
                    action: GraphContextAction::FitGraph,
                    danger: false,
                });
                items.push(MenuItemSpec::Action {
                    icon: Icon::ArrowLeft,
                    label: "Up to Parent Graph".to_string(),
                    action: GraphContextAction::StepUpScope,
                    danger: false,
                });
            }
        },
        ContextMenuTarget::ScriptNode { path } => {
            items.push(MenuItemSpec::Action {
                icon: Icon::FileText,
                label: "Open Script".to_string(),
                action: GraphContextAction::OpenScript(path.clone()),
                danger: false,
            });
            items.push(MenuItemSpec::Action {
                icon: Icon::Layers,
                label: "Inspect Script CFG".to_string(),
                action: GraphContextAction::InspectScriptCfg(path.clone()),
                danger: false,
            });
            items.push(MenuItemSpec::Action {
                icon: Icon::FilePlay,
                label: "Run Script".to_string(),
                action: GraphContextAction::RunScript(path.clone()),
                danger: false,
            });
            if path != &project.startup_script {
                items.push(MenuItemSpec::Action {
                    icon: Icon::Pencil,
                    label: "Rename Script".to_string(),
                    action: GraphContextAction::RenameScript(path.clone()),
                    danger: false,
                });
                items.push(MenuItemSpec::Divider);
                items.push(MenuItemSpec::Action {
                    icon: Icon::Trash2,
                    label: "Delete Script".to_string(),
                    action: GraphContextAction::DeleteScript(path.clone()),
                    danger: true,
                });
            }
        }
        ContextMenuTarget::BlockNode { path, start_line } => {
            items.push(MenuItemSpec::Action {
                icon: Icon::Play,
                label: format!("Play from Block (L{start_line})"),
                action: GraphContextAction::RunScriptAtLine {
                    path: path.clone(),
                    line: *start_line,
                },
                danger: false,
            });
            items.push(MenuItemSpec::Action {
                icon: Icon::Crosshair,
                label: format!("Jump Command List to L{start_line}"),
                action: GraphContextAction::JumpToBlockLine {
                    path: path.clone(),
                    line: *start_line,
                },
                danger: false,
            });
        }
        ContextMenuTarget::FolderNode { folder } => {
            items.push(MenuItemSpec::Action {
                icon: Icon::FolderOpen,
                label: format!("Open {folder}"),
                action: GraphContextAction::OpenFolder(folder.clone()),
                danger: false,
            });
            items.push(MenuItemSpec::Action {
                icon: Icon::FilePlus,
                label: "New Script in Folder".to_string(),
                action: GraphContextAction::NewScriptInFolder(folder.clone()),
                danger: false,
            });
            items.push(MenuItemSpec::Action {
                icon: Icon::Pencil,
                label: "Rename Folder".to_string(),
                action: GraphContextAction::RenameFolder(folder.clone()),
                danger: false,
            });
            items.push(MenuItemSpec::Divider);
            items.push(MenuItemSpec::Action {
                icon: Icon::Trash2,
                label: "Delete Folder Scripts".to_string(),
                action: GraphContextAction::DeleteFolder(folder.clone()),
                danger: true,
            });
        }
        ContextMenuTarget::ConnectNewScript {
            source_script,
            source_line,
            is_call,
        } => {
            items.push(MenuItemSpec::Action {
                icon: if *is_call {
                    Icon::CornerDownRight
                } else {
                    Icon::FilePlus
                },
                label: if *is_call {
                    "New Script & Connect (Call)".to_string()
                } else {
                    "New Script & Connect (Goto)".to_string()
                },
                action: GraphContextAction::CreateAndBindPort {
                    source: source_script.clone(),
                    source_line: *source_line,
                },
                danger: false,
            });
        }
        ContextMenuTarget::PortEdge {
            source_script,
            source_line,
            target_script,
            target_node_id,
            is_call,
            is_unconnected,
        } => {
            items.push(MenuItemSpec::Action {
                icon: Icon::Repeat,
                label: if *is_call {
                    "Switch to Goto".to_string()
                } else {
                    "Switch to Call".to_string()
                },
                action: GraphContextAction::SwitchWireKind {
                    source: source_script.clone(),
                    source_line: *source_line,
                    target: target_script.clone(),
                    from_is_call: *is_call,
                },
                danger: false,
            });
            items.push(MenuItemSpec::Action {
                icon: Icon::FileCode,
                label: "Jump to Source Line".to_string(),
                action: GraphContextAction::JumpToWireSource {
                    source: source_script.clone(),
                    source_line: *source_line,
                    target: target_script.clone(),
                    is_call: *is_call,
                },
                danger: false,
            });
            if !*is_unconnected && !target_node_id.is_empty() {
                items.push(MenuItemSpec::Action {
                    icon: Icon::Crosshair,
                    label: "Focus Target Node".to_string(),
                    action: GraphContextAction::FocusTargetNode(target_node_id.clone()),
                    danger: false,
                });
                items.push(MenuItemSpec::Divider);
                items.push(MenuItemSpec::Action {
                    icon: Icon::Unlink,
                    label: "Unlink Target (Keep Command)".to_string(),
                    action: GraphContextAction::UnlinkWire {
                        source: source_script.clone(),
                        source_line: *source_line,
                    },
                    danger: false,
                });
            } else {
                items.push(MenuItemSpec::Divider);
            }
            items.push(MenuItemSpec::Action {
                icon: Icon::Trash2,
                label: "Delete Statement".to_string(),
                action: GraphContextAction::DeleteWireStatement {
                    source: source_script.clone(),
                    source_line: *source_line,
                    target: target_script.clone(),
                    is_call: *is_call,
                },
                danger: true,
            });
        }
    }

    let approx_h = items
        .iter()
        .map(|it| match it {
            MenuItemSpec::Action { .. } => 30.0,
            MenuItemSpec::Divider => 9.0,
        })
        .sum::<f32>()
        + 12.0;
    let clamped_x = menu.screen_pos.x.clamp(6.0, (vp_logical.x - 204.0).max(6.0));
    let clamped_y = menu.screen_pos.y.clamp(6.0, (vp_logical.y - approx_h - 6.0).max(6.0));
    style.left = px(clamped_x);
    style.top = px(clamped_y);
    style.display = Display::Flex;

    for item in items {
        let child = match item {
            MenuItemSpec::Divider => commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        height: px(1),
                        margin: UiRect::vertical(px(3)),
                    }
                    BackgroundColor({colors::PANEL_BORDER})
                    Pickable::IGNORE
                })
                .id(),
            MenuItemSpec::Action {
                icon,
                label,
                action,
                danger,
            } => {
                let fg = if danger {
                    colors::ERROR_RED
                } else {
                    colors::TEXT_PRIMARY
                };
                let icon_color = if danger {
                    colors::ERROR_RED
                } else {
                    colors::TEXT_MUTED
                };
                commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            height: px(28),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            padding: UiRect::horizontal(px(8)),
                            column_gap: px(8),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({Color::NONE})
                        action
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_context_action_press)
                        on(on_context_action_over)
                        on(on_context_action_out)
                        Children [
                            @{icons::icon(icon, 13.0, icon_color)}
                            --
                            Text({label})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(12.0),
                            }
                            TextColor({fg})
                            Pickable::IGNORE
                        ]
                    })
                    .id()
            }
        };
        commands.entity(overlay_ent).add_child(child);
    }
}

fn on_context_action_over(
    over: On<PointerOver>,
    mut q: Query<&mut BackgroundColor, With<GraphContextAction>>,
) {
    if let Ok(mut bg) = q.get_mut(over.event_target()) {
        bg.0 = colors::ROW_HOVER;
    }
}

fn on_context_action_out(
    out: On<PointerOut>,
    mut q: Query<&mut BackgroundColor, With<GraphContextAction>>,
) {
    if let Ok(mut bg) = q.get_mut(out.event_target()) {
        bg.0 = Color::NONE;
    }
}

#[allow(clippy::too_many_arguments)]
fn on_context_action_press(
    mut press: On<PointerPress>,
    actions: Query<&GraphContextAction>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
    mut menu: ResMut<GraphContextMenuState>,
    mut rename_modal: ResMut<RenameModalState>,
    mut create_modal: ResMut<CreateModalState>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut preview_req: MessageWriter<PreviewLaunchRequest>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(action) = actions.get(press.event_target()).cloned() else {
        return;
    };
    press.propagate(false);
    let world_pos = menu.world_pos;
    menu.close();

    match action {
        GraphContextAction::NewScriptHere => {
            let folder = match &project.graph_scope {
                GraphScope::Folder(f) => Some(f.clone()),
                _ => None,
            };
            let suggested = suggest_next_script_path(&project, folder.as_deref());
            create_modal.open_for_script(suggested, Some(world_pos));
        }
        GraphContextAction::NewFolderHere => {
            let parent_folder = match &project.graph_scope {
                GraphScope::Folder(f) => Some(f.clone()),
                _ => None,
            };
            let suggested = suggest_next_folder_path(&project, parent_folder.as_deref());
            create_modal.open_for_folder(suggested, Some(world_pos));
        }
        GraphContextAction::AutoArrange => {
            project.auto_layout_graph();
        }
        GraphContextAction::FitGraph => {
            let graph = active_display_graph(&project);
            if !graph.nodes.is_empty() {
                let mut min_pt = Vec2::splat(f32::MAX);
                let mut max_pt = Vec2::splat(f32::MIN);
                for node in &graph.nodes {
                    min_pt = min_pt.min(node.position);
                    max_pt = max_pt.max(node.position + Vec2::new(240.0, 160.0));
                }
                let bounds = (max_pt - min_pt).max(Vec2::splat(100.0));
                let vp_size = q_vp
                    .single()
                    .map(|c| c.size() * c.inverse_scale_factor())
                    .unwrap_or(Vec2::new(720.0, 340.0));
                let scale_x = (vp_size.x - 48.0) / bounds.x;
                let scale_y = (vp_size.y - 48.0) / bounds.y;
                view.target_zoom = scale_x.min(scale_y).clamp(MIN_ZOOM, 1.25);
                let center_world = (min_pt + max_pt) * 0.5;
                view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
            }
        }
        GraphContextAction::StepUpScope => {
            if project.step_up_graph_scope() {
                view.target_offset = Vec2::new(24.0, 48.0);
                view.target_zoom = 0.92;
            }
        }
        GraphContextAction::OpenScript(path) => {
            project.open_script(&path);
        }
        GraphContextAction::InspectScriptCfg(path) => {
            project.enter_script_scope(path);
            view.target_offset = Vec2::new(32.0, 58.0);
            view.target_zoom = 0.96;
        }
        GraphContextAction::RunScript(path) => {
            playback.paused = false;
            preview_req.write(PreviewLaunchRequest {
                script_path: Some(path),
                target_line: None,
            });
        }
        GraphContextAction::RunScriptAtLine { path, line } => {
            playback.paused = false;
            project.jump_to_script_line(&path, line);
            preview_req.write(PreviewLaunchRequest {
                script_path: Some(path),
                target_line: Some(line),
            });
        }
        GraphContextAction::JumpToBlockLine { path, line } => {
            project.jump_to_script_line(&path, line);
        }
        GraphContextAction::RenameScript(path) => {
            rename_modal.open_for_script(path);
        }
        GraphContextAction::DeleteScript(path) => {
            project.delete_script(&path);
        }
        GraphContextAction::OpenFolder(folder) => {
            project.enter_folder_scope(folder);
            view.target_offset = Vec2::new(32.0, 58.0);
            view.target_zoom = 0.96;
        }
        GraphContextAction::NewScriptInFolder(folder) => {
            let suggested = suggest_next_script_path(&project, Some(&folder));
            create_modal.open_for_script(suggested, None);
        }
        GraphContextAction::RenameFolder(folder) => {
            rename_modal.open_for_folder(folder);
        }
        GraphContextAction::DeleteFolder(folder) => {
            project.delete_folder(&folder);
        }
        GraphContextAction::CreateAndBindPort {
            source,
            source_line,
        } => {
            let folder = match &project.graph_scope {
                GraphScope::Folder(f) => Some(f.clone()),
                _ => None,
            };
            let created = project.create_new_script_at(folder.as_deref(), Some(world_pos));
            project.set_connection_target_at_line(&source, source_line, Some(&created));
        }
        GraphContextAction::SwitchWireKind {
            source,
            source_line,
            target,
            from_is_call,
        } => {
            if source_line > 0 {
                project.switch_connection_kind_at_line(&source, source_line);
            } else {
                project.switch_script_connection_kind(&source, &target, from_is_call);
            }
        }
        GraphContextAction::UnlinkWire {
            source,
            source_line,
        } => {
            if source_line > 0 {
                project.set_connection_target_at_line(&source, source_line, None);
            }
        }
        GraphContextAction::DeleteWireStatement {
            source,
            source_line,
            target,
            is_call,
        } => {
            if source_line > 0 {
                project.delete_connection_at_line(&source, source_line);
            } else {
                project.disconnect_scripts(&source, &target, is_call);
            }
        }
        GraphContextAction::JumpToWireSource {
            source,
            source_line,
            target,
            is_call,
        } => {
            if source_line > 0 {
                project.jump_to_script_line(&source, source_line);
            } else if let Some(line) = project.find_connection_line(&source, &target, is_call) {
                project.jump_to_script_line(&source, line);
            }
        }
        GraphContextAction::FocusTargetNode(target_node_id) => {
            let graph = active_display_graph(&project);
            if let Some(node) = graph.node(&target_node_id) {
                project.select_graph_node(Some(target_node_id));
                let vp_size = q_vp
                    .single()
                    .map(|c| c.size() * c.inverse_scale_factor())
                    .unwrap_or(Vec2::new(720.0, 340.0));
                view.target_zoom = view.target_zoom.clamp(0.75, 1.10);
                let center_world = node.position + Vec2::new(118.0, 64.0);
                view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimap_projection_shrinks_nodes_on_zoom_out_and_tracks_far_pan() {
        let nodes_min = Vec2::new(0.0, 0.0);
        let nodes_max = Vec2::new(800.0, 400.0);

        // Zoomed-in viewport inside nodes -> union stays clamped to nodes.
        let p_in = compute_minimap_projection(
            nodes_min,
            nodes_max,
            Vec2::new(100.0, 50.0),
            Vec2::new(400.0, 200.0),
        );

        // Zoomed-out viewport much larger than nodes -> scale shrinks proportionally!
        let p_out = compute_minimap_projection(
            nodes_min,
            nodes_max,
            Vec2::new(-2000.0, -1000.0),
            Vec2::new(2800.0, 1400.0),
        );
        assert!(
            p_out.scale < p_in.scale * 0.3,
            "zooming out should shrink minimap scale: in={} out={}",
            p_in.scale,
            p_out.scale
        );
        // Both viewport and nodes remain within minimap bounds on zoom-out.
        let vp_tl_mm = (Vec2::new(-2000.0, -1000.0) - p_out.world_origin) * p_out.scale;
        let vp_br_mm = (Vec2::new(2800.0, 1400.0) - p_out.world_origin) * p_out.scale;
        assert!(vp_tl_mm.x >= 0.0 && vp_tl_mm.y >= 0.0);
        assert!(vp_br_mm.x <= MINIMAP_W + 0.5 && vp_br_mm.y <= MINIMAP_H + 0.5);

        // Far pan outside nodes -> union includes both nodes and off-canvas viewport.
        let p_pan = compute_minimap_projection(
            nodes_min,
            nodes_max,
            Vec2::new(1600.0, 900.0),
            Vec2::new(2200.0, 1200.0),
        );
        assert!(p_pan.scale < p_in.scale);
        let node_tl_mm = (nodes_min - p_pan.world_origin) * p_pan.scale;
        let pan_br_mm = (Vec2::new(2200.0, 1200.0) - p_pan.world_origin) * p_pan.scale;
        assert!(node_tl_mm.x >= 0.0 && node_tl_mm.y >= 0.0);
        assert!(pan_br_mm.x <= MINIMAP_W + 0.5 && pan_br_mm.y <= MINIMAP_H + 0.5);
    }

    #[test]
    fn coupled_zoom_animation_has_zero_anchor_drift_far_from_origin() {
        let anchor = Vec2::new(360.0, 200.0);
        let world_anchor = Vec2::new(24_000.0, 15_000.0);
        let z0 = 0.85_f32;
        let z1 = 1.15_f32;

        let mut view = GraphCanvasView {
            offset: anchor - world_anchor * z0,
            zoom: z0,
            target_offset: anchor - world_anchor * z1,
            target_zoom: z1,
            ..default()
        };

        let factor = 1.0 - (-16.0_f32 * (1.0 / 60.0)).exp();
        let mut steps = 0usize;
        let mut max_drift = 0.0_f32;
        let mut max_step_jump = 0.0_f32;
        let mut prev_screen = world_anchor * view.zoom + view.offset;

        while step_coupled_camera_damping(&mut view, factor) {
            let screen_now = world_anchor * view.zoom + view.offset;
            max_drift = max_drift.max(screen_now.distance(anchor));
            max_step_jump = max_step_jump.max(screen_now.distance(prev_screen));
            prev_screen = screen_now;
            steps += 1;
            assert!(steps < 300, "camera damping must converge cleanly");
        }

        assert_eq!(view.offset, view.target_offset);
        assert_eq!(view.zoom, view.target_zoom);
        assert!(
            max_drift < 0.05,
            "anchor drifted by {max_drift}px during far-from-origin zoom"
        );
        assert!(
            max_step_jump < 0.05,
            "anchor jumped by {max_step_jump}px on final zoom snap"
        );
    }

    #[test]
    fn portal_stubs_follow_exact_full_bezier_direction_with_continuity() {
        // 1. Row-wrap downward backward edge: curvature-guided stub rounds the C-elbow and
        //    turns back left into the corridor so its exit direction is unmistakable without hover.
        let src = Vec2::new(2320.0, 90.0);
        let dst = Vec2::new(44.0, 286.0);
        let (p0, p1, p2, p3) = compute_full_wire_bezier(src, dst, 1.0, 0.0);
        let t_src = find_prefix_stub_t(p0, p1, p2, p3, 62.0, 1.0);
        let t_dst = find_suffix_stub_t(p0, p1, p2, p3, 62.0, 1.0);
        let s_stub = split_cubic_prefix(p0, p1, p2, p3, t_src);
        let d_stub = split_cubic_suffix(p0, p1, p2, p3, t_dst);

        assert!(s_stub.3.distance(eval_cubic(p0, p1, p2, p3, t_src)) < 1e-3);
        assert!(d_stub.0.distance(eval_cubic(p0, p1, p2, p3, t_dst)) < 1e-3);
        assert!(
            s_stub.3.x < s_stub.2.x,
            "row-wrap source stub should round past the curvature peak and point leftward"
        );
        assert!(s_stub.3.y > src.y + 12.0, "source stub drops downward toward row 2");
        assert!(
            d_stub.1.x < d_stub.0.x,
            "row-wrap target stub should arrive from the right corridor and round into left port"
        );
        assert!(d_stub.0.y < dst.y - 12.0, "target stub descends from row 1 above");

        // 2. Upward long forward edge: source bends upward, target rises from below-left.
        let src_u = Vec2::new(280.0, 420.0);
        let dst_u = Vec2::new(1500.0, 120.0);
        let (q0, q1, q2, q3) = compute_full_wire_bezier(src_u, dst_u, 1.0, 0.0);
        let tu_src = find_prefix_stub_t(q0, q1, q2, q3, 62.0, 1.0);
        let tu_dst = find_suffix_stub_t(q0, q1, q2, q3, 62.0, 1.0);
        let su = split_cubic_prefix(q0, q1, q2, q3, tu_src);
        let du = split_cubic_suffix(q0, q1, q2, q3, tu_dst);

        assert!(su.3.y < src_u.y - 3.0, "upward forward stub should bend upward");
        assert!(du.0.y > dst_u.y + 3.0, "upward target stub should arrive from below");
        assert!(
            cubic_approx_len(su.0, su.1, su.2, su.3) >= 58.0,
            "forward source stub must keep full visible length"
        );
        assert!(
            cubic_approx_len(du.0, du.1, du.2, du.3) >= 58.0,
            "forward target stub must keep full visible length"
        );

        // 3. Far-apart horizontal & near-vertical edges must always protrude well past the ~18px card border.
        for delta in [
            Vec2::new(1200.0, 0.0),
            Vec2::new(2600.0, -250.0),
            Vec2::new(40.0, 1400.0),
            Vec2::new(-90.0, 1130.0),
            Vec2::new(-382.0, -1570.0),
            Vec2::new(20.0, -1400.0),
        ] {
            let a = Vec2::new(2000.0, 2000.0);
            let b = a + delta;
            let (f0, f1, f2, f3) = compute_full_wire_bezier(a, b, 1.0, 0.0);
            let ts = find_prefix_stub_t(f0, f1, f2, f3, 80.0, 1.0);
            let td = find_suffix_stub_t(f0, f1, f2, f3, 80.0, 1.0);
            let ps = split_cubic_prefix(f0, f1, f2, f3, ts);
            let pd = split_cubic_suffix(f0, f1, f2, f3, td);
            let max_src_protrude = (0..=16)
                .map(|k| eval_cubic(ps.0, ps.1, ps.2, ps.3, k as f32 / 16.0).x - a.x)
                .fold(0.0_f32, f32::max);
            let max_dst_protrude = (0..=16)
                .map(|k| b.x - eval_cubic(pd.0, pd.1, pd.2, pd.3, k as f32 / 16.0).x)
                .fold(0.0_f32, f32::max);
            assert!(
                max_src_protrude >= 42.0,
                "source stub did not protrude past card border for delta={delta:?}: protrude={max_src_protrude}"
            );
            assert!(
                max_dst_protrude >= 42.0,
                "target stub did not protrude past card border for delta={delta:?}: protrude={max_dst_protrude}"
            );
        }
    }

    #[test]
    fn wire_bezier_handles_and_stub_cutoffs_are_strictly_zoom_invariant() {
        let src_w = Vec2::new(280.0, 320.0);
        let dst_w = Vec2::new(384.0, 90.0);
        let dx_ref = compute_normal_wire_dx(src_w, dst_w, 1.0);
        for z in [0.25_f32, 0.5, 1.0, 1.8, 2.5] {
            let ws = z * 2.0; // e.g. HiDPI 2x
            let dx_z = compute_normal_wire_dx(src_w * ws, dst_w * ws, ws);
            assert!(
                (dx_z / ws - dx_ref).abs() < 1e-4,
                "normal wire handle drifted at zoom={z}: {} vs {}",
                dx_z / ws,
                dx_ref
            );
        }

        // Also check row-wrap portal curve & curvature stub cutoffs across zoom levels.
        let r_src = Vec2::new(2320.0, 90.0);
        let r_dst = Vec2::new(44.0, 286.0);
        let (p0_ref, p1_ref, p2_ref, p3_ref) = compute_full_wire_bezier(r_src, r_dst, 1.0, 0.0);
        let t_src_ref = find_prefix_stub_t(p0_ref, p1_ref, p2_ref, p3_ref, 62.0, 1.0);
        let t_dst_ref = find_suffix_stub_t(p0_ref, p1_ref, p2_ref, p3_ref, 62.0, 1.0);
        for z in [0.25_f32, 0.45, 1.0, 2.2] {
            let ws = z * 2.0;
            let (p0, p1, p2, p3) = compute_full_wire_bezier(r_src * ws, r_dst * ws, ws, 0.0);
            assert!(((p1 - p0) / ws - (p1_ref - p0_ref)).length() < 1e-3);
            assert!(((p2 - p3) / ws - (p2_ref - p3_ref)).length() < 1e-3);
            let ts = find_prefix_stub_t(p0, p1, p2, p3, 62.0 * ws, ws);
            let td = find_suffix_stub_t(p0, p1, p2, p3, 62.0 * ws, ws);
            assert!((ts - t_src_ref).abs() < 1e-4, "t_src drifted at zoom={z}: {ts} vs {t_src_ref}");
            assert!((td - t_dst_ref).abs() < 1e-4, "t_dst drifted at zoom={z}: {td} vs {t_dst_ref}");
        }

        // Verify wire stroke thickness scales dynamically with zoom and respects lower/upper bounds.
        let (_, w_min, _, _) = wire_style_params(false, false, false, 200.0, 1.0, 0.15);
        let (_, w_mid, _, _) = wire_style_params(false, false, false, 200.0, 1.0, 1.0);
        let (_, w_max, _, _) = wire_style_params(false, false, false, 200.0, 1.0, 2.5);
        assert!((w_min - 1.1).abs() < 1e-4);
        assert!((w_mid - 2.1).abs() < 1e-4);
        assert!((w_max - 3.8).abs() < 1e-4);
        assert!(w_min < w_mid && w_mid < w_max);
    }

    fn setup_headless_reroute_graph_app(scale_factor: f32) -> App {
        use crate::model::GraphEdge;
        use crate::model::graph::GraphPortData;
        use bevy::camera::{ComputedCameraValues, RenderTargetInfo};
        use bevy::window::PrimaryWindow;

        let mut project = EditorProject::load_embedded_demo();
        project.graph_scope = GraphScope::Root;
        project.selected_graph_node = None;
        project.graph = StoryGraph {
            nodes: vec![
                GraphNodeData {
                    id: "script:branch_a.hks".to_string(),
                    title: "branch_a".to_string(),
                    description: "first branch".to_string(),
                    kind: GraphNodeKind::Script {
                        path: "scripts/branch_a.hks".to_string(),
                    },
                    position: Vec2::new(60.0, 40.0),
                    outgoing_ports: vec![GraphPortData {
                        port_index: 0,
                        source_script: "scripts/branch_a.hks".to_string(),
                        source_line: 1,
                        target_script: "scripts/converge.hks".to_string(),
                        target_node_id: "script:converge.hks".to_string(),
                        target_label: "converge".to_string(),
                        condition_summary: None,
                        via_calls: Vec::new(),
                        is_call: false,
                        is_unconnected: false,
                        is_sequence_chain: false,
                        conditional: false,
                        is_entry_target: false,
                    }],
                    task_chips: Vec::new(),
                },
                GraphNodeData {
                    id: "script:branch_b.hks".to_string(),
                    title: "branch_b".to_string(),
                    description: "second branch".to_string(),
                    kind: GraphNodeKind::Script {
                        path: "scripts/branch_b.hks".to_string(),
                    },
                    position: Vec2::new(60.0, 220.0),
                    outgoing_ports: vec![GraphPortData {
                        port_index: 0,
                        source_script: "scripts/branch_b.hks".to_string(),
                        source_line: 1,
                        target_script: "scripts/converge.hks".to_string(),
                        target_node_id: "script:converge.hks".to_string(),
                        target_label: "converge".to_string(),
                        condition_summary: None,
                        via_calls: Vec::new(),
                        is_call: false,
                        is_unconnected: false,
                        is_sequence_chain: false,
                        conditional: true,
                        is_entry_target: false,
                    }],
                    task_chips: Vec::new(),
                },
                GraphNodeData {
                    id: "script:converge.hks".to_string(),
                    title: "converge".to_string(),
                    description: "merged target".to_string(),
                    kind: GraphNodeKind::Script {
                        path: "scripts/converge.hks".to_string(),
                    },
                    position: Vec2::new(460.0, 120.0),
                    outgoing_ports: Vec::new(),
                    task_chips: Vec::new(),
                },
            ],
            edges: vec![
                GraphEdge {
                    id: 0,
                    source_node_id: "script:branch_a.hks".to_string(),
                    source_port_index: 0,
                    target_node_id: "script:converge.hks".to_string(),
                    target_script: "scripts/converge.hks".to_string(),
                    conditional: false,
                    is_call: false,
                    is_sequence_chain: false,
                },
                GraphEdge {
                    id: 1,
                    source_node_id: "script:branch_b.hks".to_string(),
                    source_port_index: 0,
                    target_node_id: "script:converge.hks".to_string(),
                    target_script: "scripts/converge.hks".to_string(),
                    conditional: true,
                    is_call: false,
                    is_sequence_chain: false,
                },
            ],
            groups: Vec::new(),
            cross_block_tasks: Vec::new(),
            ..default()
        };
        project.graph_revision = project.graph_revision.wrapping_add(1).max(1);

        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::time::TimePlugin,
            bevy::asset::AssetPlugin::default(),
            ImagePlugin::default(),
            bevy::scene::ScenePlugin,
            bevy::text::TextPlugin,
            bevy::picking::PickingPlugin,
            bevy::picking::InteractionPlugin,
            bevy::ui::UiPlugin,
            bevy::input::InputPlugin,
        ))
        .init_asset::<TextureAtlasLayout>()
        .init_asset::<ConnectionMaterial>()
        .init_asset::<GraphGridMaterial>()
        .init_resource::<InputFocus>()
        .init_resource::<MultiWindowManager>()
        .insert_resource(WorkbenchWorkspaceTab::Story)
        .insert_resource(project)
        .insert_resource(GraphCanvasView {
            offset: Vec2::new(120.0, 80.0),
            zoom: 1.0,
            target_offset: Vec2::new(120.0, 80.0),
            target_zoom: 1.0,
            ..default()
        })
        .init_resource::<GraphSyncState>()
        .init_resource::<GraphContextMenuState>()
        .add_message::<RequestRedraw>()
        .add_systems(
            Update,
            (
                ensure_grid_material,
                rebuild_graph_ui_on_change,
                rebuild_context_menu_on_change,
                sync_graph_selection_and_playing_styles,
                handle_graph_shortcuts,
                handle_graph_pan_zoom_and_node_drag,
                animate_graph_camera_and_nodes,
                apply_canvas_transform_and_grid,
            )
                .chain(),
        )
        .add_systems(PostUpdate, update_wire_endpoints.after(UiSystems::Layout));

        let phys_w = (1600.0 * scale_factor).round() as u32;
        let phys_h = (960.0 * scale_factor).round() as u32;
        let mut primary_win = Window::default();
        primary_win
            .resolution
            .set_physical_resolution(phys_w, phys_h);
        primary_win.resolution.set_scale_factor(scale_factor);
        app.world_mut().spawn((primary_win, PrimaryWindow));

        let cam_ent = app
            .world_mut()
            .spawn((
                Camera2d,
                Camera {
                    computed: ComputedCameraValues {
                        target_info: Some(RenderTargetInfo {
                            physical_size: UVec2::new(phys_w, phys_h),
                            scale_factor,
                        }),
                        ..default()
                    },
                    ..default()
                },
            ))
            .id();

        let vp = app
            .world_mut()
            .spawn((
                Node {
                    width: px(1600),
                    height: px(960),
                    position_type: PositionType::Relative,
                    overflow: Overflow::clip(),
                    ..default()
                },
                GraphViewport,
                UiTargetCamera(cam_ent),
            ))
            .id();

        let grid = app
            .world_mut()
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                    ..default()
                },
                GraphGridSurface,
            ))
            .id();
        let groups = app
            .world_mut()
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                    ..default()
                },
                GraphGroupLayer,
            ))
            .id();
        let wires = app
            .world_mut()
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                    ..default()
                },
                GraphWireLayer,
            ))
            .id();
        let world_layer = app
            .world_mut()
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    ..default()
                },
                UiTransform::IDENTITY,
                GraphWorldLayer,
            ))
            .id();
        let portals = app
            .world_mut()
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                    ..default()
                },
                GraphWirePortalLayer,
            ))
            .id();
        let breadcrumbs = app
            .world_mut()
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    display: Display::None,
                    ..default()
                },
                GraphBreadcrumbBar,
            ))
            .id();
        let minimap = app
            .world_mut()
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    right: px(10),
                    bottom: px(10),
                    width: px(MINIMAP_W),
                    height: px(MINIMAP_H),
                    ..default()
                },
                GraphMinimapSurface,
            ))
            .id();
        let ctx_menu = app
            .world_mut()
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    display: Display::None,
                    ..default()
                },
                GraphContextMenuOverlay,
            ))
            .id();

        app.world_mut().entity_mut(vp).add_children(&[
            grid,
            groups,
            wires,
            world_layer,
            portals,
            breadcrumbs,
            minimap,
            ctx_menu,
        ]);

        // Initial spawn + layout frame.
        app.update();
        app
    }

    #[derive(Clone, Debug)]
    struct RerouteFrameSnapshot {
        dot_center_phys: Vec2,
        dot_visual_diam_logical: f32,
        card_left_phys: f32,
        dst_port_center_phys: Vec2,
        trunk_p0_phys: Vec2,
        trunk_p3_phys: Vec2,
        trunk_quad_min_phys: Vec2,
        trunk_quad_max_phys: Vec2,
        full_wire_p3_phys: Vec<Vec2>,
    }

    fn sample_reroute_snapshot(app: &mut App, scale_factor: f32) -> RerouteFrameSnapshot {
        let inv = 1.0 / scale_factor;
        let (dot_center_phys, dot_visual_diam_logical) = {
            let mut q = app
                .world_mut()
                .query_filtered::<(&ComputedNode, &UiGlobalTransform), With<GraphRerouteDot>>();
            let (comp, tf) = q.single(app.world()).expect("expected one GraphRerouteDot");
            let (scale, _, center) = tf.to_scale_angle_translation();
            (center, comp.size().x * scale.x.abs() * inv)
        };

        let card_left_phys = {
            let mut q = app
                .world_mut()
                .query::<(&GraphNodeCard, &ComputedNode, &UiGlobalTransform)>();
            let (_, comp, tf) = q
                .iter(app.world())
                .find(|(c, _, _)| c.node_id == "script:converge.hks")
                .expect("expected target converge card");
            let (scale, _, center) = tf.to_scale_angle_translation();
            center.x - comp.size().x * scale.x.abs() * 0.5
        };

        let dst_port_center_phys = {
            let mut q = app
                .world_mut()
                .query::<(&GraphInputPortAnchor, &UiGlobalTransform)>();
            let (_, tf) = q
                .iter(app.world())
                .find(|(a, _)| a.node_id == "script:converge.hks")
                .expect("expected converge GraphInputPortAnchor");
            tf.to_scale_angle_translation().2
        };

        let mut trunk_p0_phys = Vec2::ZERO;
        let mut trunk_p3_phys = Vec2::ZERO;
        let mut trunk_quad_min_phys = Vec2::ZERO;
        let mut trunk_quad_max_phys = Vec2::ZERO;
        let mut full_wire_p3_phys = Vec::new();
        {
            let mut q = app.world_mut().query::<(
                &GraphWireView,
                &MaterialNode<ConnectionMaterial>,
                &ComputedNode,
                &UiGlobalTransform,
                &Visibility,
            )>();
            let mats = app.world().resource::<Assets<ConnectionMaterial>>();
            for (wire, mat_node, comp, tf, vis) in q.iter(app.world()) {
                let mat = mats.get(&mat_node.0).expect("wire material must exist");
                let quad_tl = tf.to_scale_angle_translation().2 - comp.size() * 0.5;
                match wire.role {
                    WireRole::RerouteTrunk => {
                        assert_eq!(*vis, Visibility::Inherited, "RerouteTrunk must be visible");
                        trunk_p0_phys = quad_tl + mat.p0;
                        trunk_p3_phys = quad_tl + mat.p3;
                        trunk_quad_min_phys = quad_tl;
                        trunk_quad_max_phys = quad_tl + comp.size();
                    }
                    WireRole::Full => {
                        assert_eq!(*vis, Visibility::Inherited, "Full wire must be visible");
                        full_wire_p3_phys.push(quad_tl + mat.p3);
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(full_wire_p3_phys.len(), 2, "expected 2 incoming Full wires");

        RerouteFrameSnapshot {
            dot_center_phys,
            dot_visual_diam_logical,
            card_left_phys,
            dst_port_center_phys,
            trunk_p0_phys,
            trunk_p3_phys,
            trunk_quad_min_phys,
            trunk_quad_max_phys,
            full_wire_p3_phys,
        }
    }

    #[test]
    fn reroute_dot_distance_scales_linearly_across_min_normal_and_max_zoom() {
        for scale_factor in [1.0_f32, 2.0_f32] {
            let mut app = setup_headless_reroute_graph_app(scale_factor);
            let inv = 1.0 / scale_factor;

            let measure_at_zoom = |app: &mut App, zoom: f32| -> RerouteFrameSnapshot {
                {
                    let mut view = app.world_mut().resource_mut::<GraphCanvasView>();
                    view.zoom = zoom;
                    view.target_zoom = zoom;
                    view.offset = Vec2::new(260.0, 140.0);
                    view.target_offset = Vec2::new(260.0, 140.0);
                }
                app.update();
                sample_reroute_snapshot(app, scale_factor)
            };

            let snap_ref = measure_at_zoom(&mut app, 1.0);
            let ref_card_dist = (snap_ref.card_left_phys - snap_ref.dot_center_phys.x) * inv;
            let ref_port_dist = (snap_ref.dst_port_center_phys.x - snap_ref.dot_center_phys.x) * inv;
            assert!(
                (ref_card_dist - REROUTE_WORLD_OFFSET_X).abs() < 1e-3,
                "zoom=1.0 card distance must equal REROUTE_WORLD_OFFSET_X ({}), got {}",
                REROUTE_WORLD_OFFSET_X,
                ref_card_dist
            );

            let mut prev_diam = 0.0_f32;
            for zoom in [MIN_ZOOM, 0.4, 1.0, 1.8, MAX_ZOOM] {
                let snap = measure_at_zoom(&mut app, zoom);
                let card_dist_logical = (snap.card_left_phys - snap.dot_center_phys.x) * inv;
                let port_dist_logical =
                    (snap.dst_port_center_phys.x - snap.dot_center_phys.x) * inv;
                let expected_card_dist = REROUTE_WORLD_OFFSET_X * zoom;
                let expected_port_dist = ref_port_dist * zoom;

                assert!(
                    (card_dist_logical - expected_card_dist).abs() < 1e-2,
                    "reroute-to-card distance clamped or drifted at zoom={zoom} (sf={scale_factor}): got {card_dist_logical}, expected {expected_card_dist}"
                );
                assert!(
                    (port_dist_logical - expected_port_dist).abs() < 1e-2,
                    "reroute-to-port distance not linear at zoom={zoom} (sf={scale_factor}): got {port_dist_logical}, expected {expected_port_dist}"
                );
                assert!(
                    (snap.dot_center_phys.y - snap.dst_port_center_phys.y).abs() < 1e-2,
                    "reroute dot Y drifted from target port Y at zoom={zoom}: {} vs {}",
                    snap.dot_center_phys.y,
                    snap.dst_port_center_phys.y
                );
                assert!(
                    snap.dot_visual_diam_logical > prev_diam,
                    "reroute dot visual diameter must grow monotonically across zoom ({zoom}): {} vs {prev_diam}",
                    snap.dot_visual_diam_logical
                );
                prev_diam = snap.dot_visual_diam_logical;
            }
        }
    }

    #[test]
    fn reroute_dot_and_wire_endpoints_have_zero_one_frame_lag_on_pan_zoom_and_node_drag() {
        let scale_factor = 2.0_f32;
        let mut app = setup_headless_reroute_graph_app(scale_factor);
        // Settle initial tight wire quad boxes after Frame 0.
        app.update();

        let assert_exact_same_frame_junction = |snap: &RerouteFrameSnapshot, ctx: &str| {
            assert!(
                snap.dot_center_phys.distance(snap.trunk_p0_phys) < 1e-2,
                "{ctx}: reroute dot center {:?} lagged behind RerouteTrunk p0 {:?}",
                snap.dot_center_phys,
                snap.trunk_p0_phys
            );
            assert!(
                snap.dst_port_center_phys.distance(snap.trunk_p3_phys) < 1e-2,
                "{ctx}: target port center {:?} lagged behind RerouteTrunk p3 {:?}",
                snap.dst_port_center_phys,
                snap.trunk_p3_phys
            );
            for (idx, &full_p3) in snap.full_wire_p3_phys.iter().enumerate() {
                assert!(
                    snap.dot_center_phys.distance(full_p3) < 1e-2,
                    "{ctx}: reroute dot center {:?} lagged behind incoming Full wire[{idx}] p3 {:?}",
                    snap.dot_center_phys,
                    full_p3
                );
            }
            assert!(
                snap.trunk_p0_phys.x >= snap.trunk_quad_min_phys.x
                    && snap.trunk_p0_phys.y >= snap.trunk_quad_min_phys.y
                    && snap.trunk_p3_phys.x <= snap.trunk_quad_max_phys.x
                    && snap.trunk_p3_phys.y <= snap.trunk_quad_max_phys.y,
                "{ctx}: RerouteTrunk endpoints ({:?}..{:?}) clipped outside rendered quad ({:?}..{:?})",
                snap.trunk_p0_phys,
                snap.trunk_p3_phys,
                snap.trunk_quad_min_phys,
                snap.trunk_quad_max_phys
            );
        };

        let before_pan = sample_reroute_snapshot(&mut app, scale_factor);
        assert_exact_same_frame_junction(&before_pan, "initial");

        // 1. Canvas pan press frame + single-frame mouse flick: verify ZERO 1-frame lag!
        {
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .press(MouseButton::Left);
            app.world_mut().resource_mut::<GraphCanvasView>().panning = true;
        }
        app.update();

        let pan_delta_logical = Vec2::new(73.0, -41.0);
        app.world_mut()
            .write_message(MouseMotion { delta: pan_delta_logical });
        app.update(); // SINGLE frame — no second catch-up frame!

        let after_pan = sample_reroute_snapshot(&mut app, scale_factor);
        let expected_pan_phys = before_pan.dot_center_phys + pan_delta_logical * scale_factor;
        assert!(
            after_pan.dot_center_phys.distance(expected_pan_phys) < 1e-2,
            "reroute dot lagged by 1 frame on canvas pan: got {:?}, expected {:?}",
            after_pan.dot_center_phys,
            expected_pan_phys
        );
        assert_exact_same_frame_junction(&after_pan, "single-frame canvas pan");

        // 2. Target node card drag on a single frame: verify ZERO 1-frame lag!
        {
            let mut view = app.world_mut().resource_mut::<GraphCanvasView>();
            view.panning = false;
            view.dragging_node = Some("script:converge.hks".to_string());
        }
        app.update();

        let before_drag = sample_reroute_snapshot(&mut app, scale_factor);
        let drag_delta_logical = Vec2::new(54.0, 38.0);
        app.world_mut()
            .write_message(MouseMotion { delta: drag_delta_logical });
        app.update(); // SINGLE frame — no second catch-up frame!

        let after_drag = sample_reroute_snapshot(&mut app, scale_factor);
        let expected_drag_phys = before_drag.dot_center_phys + drag_delta_logical * scale_factor;
        assert!(
            after_drag.dot_center_phys.distance(expected_drag_phys) < 1e-2,
            "reroute dot lagged by 1 frame on node drag: got {:?}, expected {:?}",
            after_drag.dot_center_phys,
            expected_drag_phys
        );
        assert_exact_same_frame_junction(&after_drag, "single-frame node drag");

        // 3. Coupled smooth zoom animation intermediate frame: verify ZERO 1-frame lag & exact linear offset!
        {
            app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(16),
            ));
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .release(MouseButton::Left);
            let mut view = app.world_mut().resource_mut::<GraphCanvasView>();
            view.dragging_node = None;
            view.target_zoom = 1.85;
            view.target_offset = Vec2::new(-180.0, 40.0);
        }
        app.update(); // SINGLE intermediate zoom damping frame!

        let zoom_now = app.world().resource::<GraphCanvasView>().zoom;
        assert!(zoom_now > 1.05 && zoom_now < 1.85);
        let during_zoom = sample_reroute_snapshot(&mut app, scale_factor);
        assert_exact_same_frame_junction(&during_zoom, "single-frame smooth zoom");
        let zoom_card_dist_logical =
            (during_zoom.card_left_phys - during_zoom.dot_center_phys.x) / scale_factor;
        assert!(
            (zoom_card_dist_logical - REROUTE_WORLD_OFFSET_X * zoom_now).abs() < 1e-2,
            "intermediate zoom frame card distance drifted: got {zoom_card_dist_logical}, expected {}",
            REROUTE_WORLD_OFFSET_X * zoom_now
        );

        // 4. Selecting the target card (border 1px -> 2px) keeps exact REROUTE_WORLD_OFFSET_X on the same frame!
        app.world_mut()
            .resource_mut::<EditorProject>()
            .select_graph_node(Some("script:converge.hks".to_string()));
        app.update();
        let zoom_sel = app.world().resource::<GraphCanvasView>().zoom;
        let after_sel = sample_reroute_snapshot(&mut app, scale_factor);
        assert_exact_same_frame_junction(&after_sel, "single-frame selection border toggle");
        let sel_card_dist_logical =
            (after_sel.card_left_phys - after_sel.dot_center_phys.x) / scale_factor;
        assert!(
            (sel_card_dist_logical - REROUTE_WORLD_OFFSET_X * zoom_sel).abs() < 1e-2,
            "selected card reroute distance drifted: got {sel_card_dist_logical}, expected {}",
            REROUTE_WORLD_OFFSET_X * zoom_sel
        );
    }
}
