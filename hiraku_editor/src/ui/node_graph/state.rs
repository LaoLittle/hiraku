use bevy::prelude::*;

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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum ContextMenuTarget {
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
pub(super) struct GraphContextMenuState {
    pub(super) open: bool,
    pub(super) screen_pos: Vec2,
    pub(super) world_pos: Vec2,
    pub(super) target: ContextMenuTarget,
    pub(super) revision: u64,
    pub(super) last_built_revision: u64,
}

impl GraphContextMenuState {
    pub(super) fn open_at(&mut self, screen_pos: Vec2, world_pos: Vec2, target: ContextMenuTarget) {
        self.open = true;
        self.screen_pos = screen_pos;
        self.world_pos = world_pos;
        self.target = target;
        self.revision = self.revision.wrapping_add(1);
    }

    pub(super) fn close(&mut self) {
        if self.open {
            self.open = false;
            self.revision = self.revision.wrapping_add(1);
        }
    }
}

#[derive(Resource, Default)]
pub(super) struct GraphSyncState {
    pub(super) last_graph_revision: u64,
    pub(super) last_selected_node: Option<String>,
    pub(super) last_multi_selected_nodes: std::collections::BTreeSet<String>,
    pub(super) last_selected_cmd: Option<usize>,
    pub(super) last_active_tab: Option<String>,
    pub(super) last_runtime_script: Option<String>,
    pub(super) last_runtime_line: Option<usize>,
    pub(super) last_rendered_positions: std::collections::BTreeMap<String, Vec2>,
    pub(super) pending_camera_sync: u8,
    pub(super) last_card_count: usize,
    pub(super) last_offset: Vec2,
    pub(super) last_zoom: f32,
    pub(super) last_vp_logical: Vec2,
    pub(super) last_scale_factor: f32,
    pub(super) last_mm_hovered: bool,
    pub(super) last_mm_dragging: bool,
}
