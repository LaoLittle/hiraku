use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CommandMenuMode {
    Actions,
    InsertAfter,
    InsertInside,
    Append,
}

#[derive(Clone, Debug)]
pub(super) struct OpenCommandContextMenu {
    pub(super) cmd_id: usize,
    pub(super) anchor_local: Vec2,
    pub(super) mode: CommandMenuMode,
    pub(super) category: Option<CommandCategory>,
    pub(super) filter: String,
    pub(super) dirty: bool,
    pub(super) list_dirty: bool,
    pub(super) pending_focus: bool,
    pub(super) just_opened: bool,
}

impl OpenCommandContextMenu {
    pub(super) fn new(cmd_id: usize, anchor_local: Vec2, mode: CommandMenuMode) -> Self {
        Self {
            cmd_id,
            anchor_local,
            mode,
            category: None,
            filter: String::new(),
            dirty: true,
            list_dirty: true,
            pending_focus: mode != CommandMenuMode::Actions,
            just_opened: true,
        }
    }
}

#[derive(Resource, Default)]
pub(super) struct CommandContextMenuState {
    pub(super) open: Option<OpenCommandContextMenu>,
    pub(super) overlay_token: Option<Entity>,
    pub(super) last_bottom_append_click: Option<f64>,
}

#[derive(Resource, Default)]
pub(super) struct CommandSeamAddState {
    /// Currently hovered command row: `(entity, cmd_id, hover_start_secs)`.
    pub(super) hovered_row: Option<(Entity, usize, f64)>,
    pub(super) seam_hovered: bool,
    pub(super) active_target: Option<(Entity, usize)>,
    pub(super) alpha: f32,
}

#[derive(Resource, Default)]
pub(super) struct CommandListSyncState {
    pub(super) last_revision: u64,
    pub(super) last_content_revision: u64,
    pub(super) last_playing_cmd: Option<usize>,
    pub(super) last_window_bucket: usize,
    pub(super) last_active_tab: Option<String>,
    pub(super) last_row_click: Option<(usize, f64)>,
    pub(super) last_cull_scroll_y: f32,
    pub(super) last_cull_viewport_h: f32,
    pub(super) last_cull_row_count: usize,
    pub(super) pending_tab_scroll_frames: u8,
    pub(super) declarations_expanded: bool,
    pub(super) last_declarations_expanded: bool,
    pub(super) last_effective_decl_expanded: bool,
    pub(super) collapsed_blocks: BTreeSet<usize>,
    pub(super) fold_revision: u64,
    pub(super) last_fold_revision: u64,
    pub(super) last_expand_all_ifs: bool,
    pub(super) last_selected_graph_node: Option<String>,
    pub(super) cached_metrics_valid: bool,
    pub(super) cached_metrics_revision: u64,
    pub(super) cached_metrics_decl_expanded: bool,
    pub(super) cached_metrics_fold_revision: u64,
    pub(super) cached_metrics_expand_ifs: bool,
    pub(super) cached_metrics: (usize, f32, f32),
    pub(super) cached_blocks_valid: bool,
    pub(super) cached_blocks_revision: u64,
    pub(super) cached_blocks_expand_ifs: bool,
    pub(super) cached_blocks_tab: Option<String>,
    pub(super) cached_blocks: Vec<ScriptBlockSpan>,
}

#[derive(Clone, Debug)]
pub(super) struct ActiveCommandDrag {
    pub(super) source_tab: String,
    pub(super) source_cmd_id: usize,
    pub(super) source_subtree_end: usize,
    pub(super) source_indent: usize,
    pub(super) from_sibling_pos: usize,
    pub(super) slot_boundaries: Vec<usize>,
    pub(super) press_cursor_logical: Vec2,
    pub(super) is_dragging: bool,
    pub(super) target_slot: Option<usize>,
    pub(super) summary: String,
    pub(super) accent: Color,
}

#[derive(Resource, Default)]
pub(super) struct CommandDragState {
    pub(super) active: Option<ActiveCommandDrag>,
    pub(super) pending_paused_jump: Option<(String, Option<usize>)>,
}
