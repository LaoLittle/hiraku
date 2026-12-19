use bevy::prelude::*;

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
pub(super) struct GraphGroupFrameView {
    pub(super) extra_nesting_levels: usize,
    pub(super) member_node_ids: Vec<String>,
}

#[derive(Component, Default, Clone, Copy)]
pub(super) struct GraphGroupBadge;

#[derive(Component, Clone, Copy, Default)]
pub(super) struct GraphGroupLabel {
    pub(super) base_size: f32,
}

#[derive(Component, Default, Clone, Copy)]
pub struct GraphBreadcrumbBar;

#[derive(Component, Default, Clone, Copy)]
pub struct GraphMinimapSurface;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct GraphMinimapViewportFrame;

#[derive(Component, Clone, Default)]
pub(super) struct MinimapNodeRect {
    pub(super) node_id: String,
    pub(super) fallback_pos: Vec2,
}

#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MinimapMaskStrip {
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
pub(super) struct BreadcrumbHomeButton;

#[derive(Component, Clone, Default)]
pub(super) struct BreadcrumbFolderButton(pub(super) String);

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ShowCallWiresIcon;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ExpandIfsToggleIcon;

#[derive(Component, Clone, Default)]
pub(super) struct GraphPortalBadge {
    pub(super) target_node_id: String,
    pub(super) target_script: String,
}

#[derive(Component, Clone, Default)]
pub(super) struct GraphNodeCard {
    pub(super) node_id: String,
    pub(super) primary_script: Option<String>,
    pub(super) member_scripts: Vec<String>,
    pub(super) folder_name: Option<String>,
    pub(super) block_line_range: Option<(usize, usize)>,
    pub(super) is_folder: bool,
    pub(super) is_selected: bool,
    pub(super) is_playing: bool,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct GraphNodeAnim {
    pub(super) current: Vec2,
    pub(super) target: Vec2,
}

#[derive(Component, Clone, Default)]
pub(super) struct FolderScriptItem {
    pub(super) script_path: String,
}

#[derive(Component, Clone, Default)]
pub(super) struct GraphOutputPortAnchor {
    pub(super) node_id: String,
    pub(super) port_index: usize,
}

#[derive(Component, Clone, Default)]
pub(super) struct GraphInputPortAnchor {
    pub(super) node_id: String,
    pub(super) script_path: Option<String>,
}

#[derive(Component, Clone, Default)]
pub(super) struct GraphPortDragHandle {
    pub(super) source_script: String,
    pub(super) source_node_id: String,
    pub(super) port_index: usize,
    pub(super) source_line: usize,
    pub(super) is_call: bool,
    pub(super) base_border: Color,
}

#[derive(Component, Clone, Default)]
pub(super) struct GraphPortRowMeta {
    pub(super) source_script: String,
    pub(super) source_node_id: String,
    pub(super) port_index: usize,
    pub(super) source_line: usize,
    pub(super) target_script: String,
    pub(super) target_node_id: String,
    pub(super) is_call: bool,
    pub(super) is_unconnected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WireRole {
    Full,
    ExternalExit,
    PortalSourceStub,
    PortalTargetStub,
    RerouteTrunk,
    DragPreview,
    AsyncTaskLink,
}

#[derive(Component, Clone, Default)]
pub(super) struct BlockTaskChipButton {
    pub(super) handle: String,
    pub(super) paired_block_id: String,
    pub(super) paired_cmd_idx: usize,
}

#[derive(Component, Clone, Default)]
pub(super) struct BlockCommandPreviewRow {
    pub(super) script_path: String,
    pub(super) block_id: String,
    pub(super) cmd_id: usize,
}

#[derive(Component, Clone)]
pub(super) struct GraphWireView {
    pub(super) edge_key: usize,
    pub(super) role: WireRole,
    pub(super) source_node_id: String,
    pub(super) source_port_index: usize,
    pub(super) target_node_id: String,
    pub(super) target_script: String,
    pub(super) conditional: bool,
    pub(super) is_call: bool,
    pub(super) was_truncated: bool,
}

#[derive(Component, Clone, Default)]
pub(super) struct GraphWirePortalPill {
    pub(super) edge_key: usize,
    pub(super) is_source_end: bool,
    pub(super) jump_target_node_id: String,
    pub(super) target_channel_key: (String, String),
    pub(super) is_merged_collapsed: bool,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct PortalPillDot {
    pub(super) edge_key: usize,
}

#[derive(Component, Clone, Default)]
pub(super) struct PortalPillText {
    pub(super) edge_key: usize,
    pub(super) is_source_end: bool,
    pub(super) is_call: bool,
    pub(super) partner_label: String,
}

#[derive(Component, Clone, Default)]
pub(super) struct GraphRerouteDot {
    pub(super) target_channel_key: (String, String),
    pub(super) target_node_id: String,
    pub(super) is_folder_row: bool,
    pub(super) portal_count: usize,
    pub(super) single_portal_source_id: Option<String>,
}

pub(super) const PORTAL_PALETTE: [Color; 8] = [
    Color::srgb(0.36, 0.74, 0.98), // sky
    Color::srgb(0.34, 0.84, 0.62), // emerald
    Color::srgb(0.96, 0.72, 0.30), // amber
    Color::srgb(0.76, 0.56, 0.98), // violet
    Color::srgb(0.96, 0.46, 0.54), // coral
    Color::srgb(0.28, 0.84, 0.86), // cyan
    Color::srgb(0.72, 0.86, 0.34), // lime
    Color::srgb(0.96, 0.56, 0.82), // rose
];

pub(super) fn truncate_portal_label(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// In-viewport anchor that resolves the hosting OS window / camera for the shared menu overlay.
#[derive(Component, Default, Clone, Copy)]
pub(super) struct GraphContextMenuOverlay;

/// Root of the live shared `ui::widgets::context_menu` overlay for the graph.
#[derive(Component, Clone)]
pub(super) struct GraphContextMenuRoot {
    /// `GraphContextMenuState::revision` this menu was built for.
    pub(super) revision: u64,
    /// Actions addressed by the row id (`index.to_string()`).
    pub(super) actions: Vec<GraphContextAction>,
}

#[derive(Component, Default, Clone)]
pub(super) enum GraphContextAction {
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
