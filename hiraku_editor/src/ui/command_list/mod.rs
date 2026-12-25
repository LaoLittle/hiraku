//! Left column: Multi-tab Script Editor with Visual Command List.
//!
//! Built with Bevy 0.20 `bsn!` and official `bevy_feathers` controls.

use std::collections::BTreeSet;

use bevy::{
    feathers::{
        constants::{fonts, size},
        font_styles::InheritableFont,
    },
    input::mouse::{MouseScrollUnit, MouseWheel},
    input_focus::{FocusCause, InputFocus},
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextEditChange},
    ui_widgets::Activate,
    window::{PrimaryWindow, RequestRedraw, SystemCursorIcon},
};
use hiraku_petals::{
    PetalsButtonVariant, PetalsTextInput, PetalsTextInputContainer, PetalsToolButton,
};

use hiraku_engine::runtime_control::RuntimeControlStatus;

use crate::icons::{self, Icon};
use crate::layout::{Tooltip, WorkbenchWorkspaceTab};
use crate::model::{
    AsyncExecMode, CommandFields, CommandItem, CommandKind, EditorProject, NewCommandPreset,
    ScriptBlockSpan, TaskBindingAnalysis, command_list::CommandCategory, command_subtree_end,
    extract_script_block_spans, graph::display_script_name, movable_sibling_indices, task_color,
};
use crate::theme::{colors, command_accent};
use crate::ui::quick_jump::{CreateModalState, suggest_next_script_path};
use crate::ui::toolbar::PreviewLaunchRequest;
use crate::ui::viewport::ViewportPlaybackState;

mod components;
mod context_menu;
mod drag;
mod grouping;
mod picker;
mod rebuild_rows;
mod scene;
mod seam_insert;
mod state;
#[cfg(test)]
mod tests;
mod virtualization;

pub use components::{
    CommandListBody, CommandListPanelRoot, CommandListScrollArea, CommandListScrollViewport,
    ScriptTabBarContainer, ScriptTabBarScrollArea,
};
pub use scene::command_list_panel_scene;

use components::{
    BlockDividerRow, BottomAppendBar, CMD_ROW_GAP, CMD_ROW_HEIGHT, CMD_ROW_PITCH, CloseTabButton,
    CommandBlockFoldToggle, CommandContextMenuItem, CommandContextMenuOverlay, CommandDragGhost,
    CommandDragGhostDot, CommandDragGhostText, CommandDropIndicator, CommandPickerCategoryBar,
    CommandPickerCategoryBtn, CommandPickerFilterInput, CommandPickerListContainer,
    CommandPickerScrollArea, CommandRowButton, CommandRowIndentGuide, CommandRowLineLabel,
    CommandRowSummaryLabel, CommandSeamAddButton, CommandSeamAddIcon, CommandSeamAddLine,
    CommandSeamAddOverlay, DeclarationsDrawerToggle, ScriptTabButton, SearchResultRow,
    TaskBadgeJumpButton, VIRTUAL_BUCKET_ROWS, VIRTUAL_OVERSCAN_ROWS, VIRTUALIZE_THRESHOLD,
};
use context_menu::{
    dismiss_command_context_menu, on_command_ctx_menu_backdrop_press, on_command_ctx_menu_item_out,
    on_command_ctx_menu_item_over, on_command_ctx_menu_item_press,
    sync_command_context_menu_overlay_stack, sync_command_context_menu_ui,
};
use drag::{
    animate_playing_command_pulse, on_block_divider_press, on_bottom_append_out,
    on_bottom_append_over, on_bottom_append_press, on_command_block_fold_press,
    on_command_row_press, on_declarations_drawer_toggle, on_search_hit_press,
    on_task_badge_jump_press, update_command_list_drag,
};
use grouping::{
    VisibleRow, build_command_group_layout, build_visible_rows, collapsed_structured_block_end,
    ensure_cached_blocks, indent_rail_style, is_structured_group_start, leading_declaration_range,
    structured_group_cmd_range, top_level_block_header_for_cmd,
};
use picker::{on_command_picker_filter_changed, sync_command_picker_list_ui};
use rebuild_rows::{rebuild_command_list_on_change, truncate_display};
use scene::{on_tab_close_press, on_tab_press};
use seam_insert::{
    on_command_row_out, on_command_row_over, on_seam_add_out, on_seam_add_over, on_seam_add_press,
    update_command_seam_add_overlay,
};
use state::{
    ActiveCommandDrag, CommandContextMenuState, CommandDragState, CommandListSyncState,
    CommandMenuMode, CommandSeamAddState, OpenCommandContextMenu,
};
use virtualization::{
    cached_active_list_metrics, compute_max_scroll_y, compute_virtual_window,
    cull_offscreen_command_rows, effective_declarations_expanded, handle_command_list_scroll,
    handle_tab_bar_scroll, sync_active_tab_scroll,
};

#[cfg(test)]
use self::{grouping::BranchSeparatorLine, virtualization::count_visible_rows};

pub struct CommandListPlugin;

impl Plugin for CommandListPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CommandListSyncState>()
            .init_resource::<CommandDragState>()
            .init_resource::<CommandSeamAddState>()
            .init_resource::<CommandContextMenuState>()
            .init_resource::<crate::ui::widgets::OverlayStack>()
            .add_systems(
                Update,
                (dismiss_command_context_menu, sync_command_context_menu_overlay_stack)
                    .chain()
                    .before(crate::ui::multi_window::DialogOpenUpdateSet),
            )
            .add_systems(
                Update,
                (
                    handle_tab_bar_scroll,
                    handle_command_list_scroll,
                    update_command_list_drag,
                    rebuild_command_list_on_change,
                    sync_active_tab_scroll,
                    cull_offscreen_command_rows,
                    update_command_seam_add_overlay,
                    sync_command_context_menu_ui,
                    sync_command_picker_list_ui,
                    animate_playing_command_pulse,
                )
                    .chain(),
            );
    }
}
