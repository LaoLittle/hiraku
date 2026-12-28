//! Full-window Script Code Editor workspace (`WorkbenchWorkspaceTab::Script`).
//!
//! Layout:
//! - Left pane: Hierarchical Project File Explorer (`.hks` scripts & `.hson` data files)
//!   with search filter, dirty/diagnostic badges, and create/rename/delete actions.
//! - Center pane: Virtualized, syntax-highlighted Code Editor powered directly in-process
//!   by `hiraku_lsp::LanguageService` (zero JSON-RPC overhead) with live autocomplete,
//!   mouse drag/word/line selection, IME preedit/commit, clipboard copy/cut/paste,
//!   auto-indent, comment toggle, undo/redo, diagnostics, and formatting.
//! - Right pane: Intentionally empty per workspace design.

mod completion;
mod components;
mod context_menu;
mod explorer;
mod host_symbols;
mod hover_status;
mod keyboard_ime;
mod lsp;
mod minimap;
mod overlays;
mod pointer_input;
mod references;
mod scene;
mod state;
mod tabs;
mod template_support;
mod text_layout;
mod viewport;

#[cfg(test)]
mod tests;

pub use components::{CodeEditorSurface, ScriptWorkspaceRoot};
pub use scene::script_workspace_scene;
pub use state::{ReferencesPopupState, ScriptEditorState};

use crate::ui::multi_window::DialogOpenUpdateSet;
use bevy::prelude::{App, IntoScheduleConfigs, Plugin, Update};
use completion::rebuild_code_completion_popup;
use context_menu::rebuild_file_context_menu;
use explorer::{handle_explorer_splitter_and_scroll, rebuild_file_explorer_tree};
use hover_status::{
    rebuild_code_hover_popup, sync_code_editor_status_bar, update_code_editor_hover,
};
use keyboard_ime::{
    handle_code_editor_keyboard_and_ime, poll_pending_clipboard_paste,
    tick_caret_blink_and_debounce,
};
use lsp::sync_lsp_and_project_files;
use minimap::sync_code_editor_minimap;
use overlays::update_code_editor_overlays;
use pointer_input::handle_code_editor_mouse_drag_and_scroll;
use references::{
    handle_references_popup_input, rebuild_code_references_popup, sync_references_dialog_shell,
};
use tabs::{rebuild_code_editor_tabs, sync_code_editor_readonly_banner};
use text_layout::calibrate_code_cell_width;
use viewport::rebuild_code_editor_viewport;

pub(super) const CODE_FONT_SIZE: f32 = 13.0;
pub(super) const CODE_INLAY_FONT_SIZE: f32 = 11.5;
pub(super) const CODE_LINE_HEIGHT: f32 = 20.0;
pub(super) const CODE_GUTTER_WIDTH: f32 = 54.0;
pub(super) const CODE_PAD_X: f32 = 10.0;
pub(super) const CODE_PAD_Y: f32 = 8.0;
pub(super) const CODE_SCROLLBAR_CLEARANCE: f32 = 4.0;
pub(super) const CODE_SCROLL_X_RIGHT_MARGIN: f32 = 44.0;
pub(super) const CODE_MINIMAP_WIDTH: f32 = 84.0;
pub(super) const CODE_VSCROLL_RAIL_WIDTH: f32 = 12.0;
pub(super) const MINIMAP_LINE_STEP: f32 = 3.0;
pub(super) const MINIMAP_PAD_Y: f32 = 4.0;
pub(super) const MINIMAP_TEX_SCALE: u32 = 2;
pub(super) const MINIMAP_TEX_WIDTH: u32 = (CODE_MINIMAP_WIDTH as u32) * MINIMAP_TEX_SCALE;
pub(super) const DEFAULT_CELL_WIDTH: f32 = 7.8;
pub(super) const DEFAULT_WIDE_CELL_WIDTH: f32 = CODE_FONT_SIZE;
pub(super) const WIDE_METRIC_PROBE_TEXT: &str = "天地玄黄宇宙洪荒日月盈昃辰宿列张";
pub(super) const WIDE_METRIC_PROBE_CHARS: f32 = 16.0;
pub(super) const VISIBLE_OVERSCAN_LINES: usize = 6;
pub(super) const MAX_AUTOCOMPLETE_VISIBLE: usize = 10;
pub(super) const EXPLORER_MIN_WIDTH: f32 = 180.0;
pub(super) const EXPLORER_MAX_WIDTH: f32 = 440.0;
pub(super) const EXPLORER_DEFAULT_WIDTH: f32 = 248.0;
/// Files above this size use instant viewport-scoped lexing on keystroke and debounce full
/// AST/diagnostic analysis so typing in 5,000–20,000-line scripts stays sub-millisecond.
pub(super) const LARGE_SCRIPT_FAST_PATH_BYTES: usize = 8_192;
pub(super) const LSP_DEBOUNCE_SECS: f32 = 0.16;
pub(super) const PROJECT_SYNC_DEBOUNCE_SECS: f32 = 0.28;
pub(super) const PIXEL_GESTURE_IDLE_RESET_SECS: f64 = 0.14;
/// Cotangent of 30° (~1.732): touch/trackpad swipes within ±30° of vertical or horizontal
/// lock onto that axis for the gesture, while ~30°–60° diagonal starts pan freely in 2D.
pub(super) const DIRECTIONAL_CONE_RATIO: f32 = 1.732;
pub(super) const DIRECTIONAL_SAMPLE_MIN_PX: f32 = 2.0;

pub struct ScriptEditorPlugin;

impl Plugin for ScriptEditorPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ScriptEditorState>()
            .add_systems(
                Update,
                sync_references_dialog_shell.before(DialogOpenUpdateSet),
            )
            .add_systems(
                Update,
                (
                    sync_lsp_and_project_files,
                    calibrate_code_cell_width,
                    handle_references_popup_input,
                    handle_code_editor_keyboard_and_ime,
                    poll_pending_clipboard_paste,
                    handle_code_editor_mouse_drag_and_scroll,
                    handle_explorer_splitter_and_scroll,
                    tick_caret_blink_and_debounce,
                    rebuild_file_explorer_tree,
                    rebuild_code_editor_tabs,
                    sync_code_editor_readonly_banner,
                    rebuild_code_editor_viewport,
                    update_code_editor_overlays,
                    sync_code_editor_minimap,
                    rebuild_code_completion_popup,
                    update_code_editor_hover,
                    rebuild_code_hover_popup,
                    rebuild_file_context_menu,
                    rebuild_code_references_popup,
                    sync_code_editor_status_bar,
                )
                    .chain(),
            );
    }
}
