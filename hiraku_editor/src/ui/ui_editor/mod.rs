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

mod actions;
mod canvas_gestures;
mod components;
mod inspector;
mod modifiers;
mod outline;
mod rebuild;
mod scene;
mod screen_drawer;
mod state;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

pub use components::UiEditorWorkspaceRoot;
pub use modifiers::{
    ui_color_encoding_for_modifier, ui_numeric_policy_for_modifier, ui_numeric_range_for_modifier,
};
pub use scene::ui_editor_workspace_scene;
pub use state::{UiEditorState, UiPreviewState};

use self::canvas_gestures::handle_ui_canvas_drag;
use self::inspector::retry_deferred_ui_inspector_slots;
use self::modifiers::UiEditorInspectorSession;
use self::rebuild::{rebuild_ui_editor_views, seed_ui_editor_inputs};
use self::state::sync_ui_editor_model;
use crate::ui::universal_inspector::UniversalInspectorPlugin;
use bevy::prelude::{App, IntoScheduleConfigs, Plugin, Update};

pub(super) const MAX_UI_TEXTURE_CACHE: usize = 64;
pub(super) const MAX_UI_PREVIEW_TEXTURE_DIM: u32 = 1024;
/// Aggregate byte budget for all composited depth-slice images of one UI canvas rebuild
/// (R4b-P1). Exceeding it degrades to one coarse trailing slice instead of allocating more.
pub(super) const MAX_UI_PREVIEW_SLICE_BYTES: usize = 24 << 20;

pub struct UiEditorPlugin;

impl Plugin for UiEditorPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<UniversalInspectorPlugin>() {
            app.add_plugins(UniversalInspectorPlugin);
        }
        app.init_resource::<UiEditorState>()
            .init_resource::<UiEditorInspectorSession>()
            .add_systems(
                Update,
                (
                    sync_ui_editor_model,
                    handle_ui_canvas_drag,
                    rebuild_ui_editor_views,
                    retry_deferred_ui_inspector_slots,
                    seed_ui_editor_inputs,
                )
                    .chain(),
            );
    }
}
