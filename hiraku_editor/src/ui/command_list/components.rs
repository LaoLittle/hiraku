use super::*;

#[derive(Component, Default, Clone, Copy)]
pub struct CommandListPanelRoot;

#[derive(Component, Default, Clone, Copy)]
pub struct ScriptTabBarScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub struct ScriptTabBarContainer;

#[derive(Component, Default, Clone, Copy)]
pub struct CommandListScrollViewport;

#[derive(Component, Default, Clone, Copy)]
pub struct CommandListScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub struct CommandListBody;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CommandDropIndicator;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CommandDragGhost;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CommandDragGhostDot;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CommandDragGhostText;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CommandSeamAddOverlay;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CommandSeamAddLine;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CommandSeamAddButton;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CommandSeamAddIcon;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CommandContextMenuOverlay;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CommandPickerFilterInput;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CommandPickerCategoryBar;

#[derive(Component, Clone, Copy, Default)]
pub(super) struct CommandPickerCategoryBtn {
    pub(super) category: Option<CommandCategory>,
}

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CommandPickerScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CommandPickerListContainer;

#[derive(Component, Clone)]
pub(super) enum CommandContextMenuItem {
    PlayFromHere { cmd_id: usize },
    OpenInsertAfter { cmd_id: usize },
    OpenInsertInside { cmd_id: usize },
    AddElseBranch { cmd_id: usize },
    InsertAfterPreset { cmd_id: usize, preset: NewCommandPreset },
    InsertInsidePreset { cmd_id: usize, preset: NewCommandPreset },
    AppendPreset { preset: NewCommandPreset },
    Duplicate { cmd_id: usize },
    MoveUp { cmd_id: usize },
    MoveDown { cmd_id: usize },
    SplitDeferredAwait { cmd_id: usize },
    JumpToCommand { target_cmd_id: usize },
    Delete { cmd_id: usize },
}

#[derive(Component, Default, Clone, Copy)]
pub(super) struct BottomAppendBar;

#[derive(Component, Clone, Default)]
pub(super) struct ScriptTabButton {
    pub(super) path: String,
}

#[derive(Component, Clone, Default)]
pub(super) struct CloseTabButton {
    pub(super) path: String,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct CommandRowButton {
    pub(super) row_position: usize,
    pub(super) command_index: usize,
    pub(super) selected: bool,
    pub(super) playing: bool,
    pub(super) is_invalid_await: bool,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct CommandRowLineLabel {
    pub(super) command_index: usize,
    pub(super) line: usize,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct CommandRowSummaryLabel {
    pub(super) command_index: usize,
}

#[derive(Component, Clone, Copy)]
pub(super) struct CommandRowIndentGuide {
    pub(super) command_index: usize,
    pub(super) level: usize,
    pub(super) owner_kind: CommandKind,
}

impl Default for CommandRowIndentGuide {
    fn default() -> Self {
        Self {
            command_index: 0,
            level: 0,
            owner_kind: CommandKind::ControlFlow,
        }
    }
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct CommandBlockFoldToggle {
    pub(super) command_id: usize,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct DeclarationsDrawerToggle;

#[derive(Component, Clone, Default)]
pub(super) struct BlockDividerRow {
    pub(super) block_id: String,
    pub(super) first_cmd_idx: usize,
    pub(super) start_line: usize,
    pub(super) end_line: usize,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct TaskBadgeJumpButton {
    pub(super) target_cmd_id: usize,
}

#[derive(Component, Clone, Default)]
pub(super) struct SearchResultRow {
    pub(super) path: String,
    pub(super) command_index: Option<usize>,
    pub(super) line: Option<usize>,
}

pub(super) const CMD_ROW_HEIGHT: f32 = 26.0;
pub(super) const CMD_ROW_GAP: f32 = 2.0;
pub(super) const CMD_ROW_PITCH: f32 = CMD_ROW_HEIGHT + CMD_ROW_GAP;
/// Scripts with `<= VIRTUALIZE_THRESHOLD` rows render all rows once so scrolling never
/// despawns/respawns entities; larger scripts (e.g. 2,000+ lines) switch to windowed rendering.
pub(super) const VIRTUALIZE_THRESHOLD: usize = 400;
pub(super) const VIRTUAL_OVERSCAN_ROWS: usize = 28;
pub(super) const VIRTUAL_BUCKET_ROWS: usize = 16;
