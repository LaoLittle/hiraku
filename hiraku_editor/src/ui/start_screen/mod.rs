//! Project Hub Start Screen (`Hiraku Hub`) built with Bevy 0.20 `bsn!`,
//! official `bevy_feathers` widgets, and Lucide icons.
//!
//! Features:
//! - Left sidebar card: `Projects` and `Settings` tabs
//! - Right main card (`Projects`): Search bar, `Import` button, primary `+ New project` button,
//!   project list table (star, icon, name + path, Workspace/Assets pill, resolution, modified time,
//!   remove button), and centered empty state with `Import project` + `+ New project` buttons
//! - `Settings` view: Hub-only cards (default projects folder, default canvas preset) plus the
//!   shared `ui::preferences` theme / language / editor cards
//! - `New Project` modal (a `DialogShell`) scaffolding `<root>/project.hson`, `project/`,
//!   `temp/`, `build/`, `.gitignore`

mod new_project_modal;
mod observers;
mod project_list;
mod requests;
mod scene;
mod settings;
mod state;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bevy::{
    app::PropagateOver,
    asset::RenderAssetUsages,
    ecs::system::SystemParam,
    feathers::{
        constants::fonts,
        controls::{
            ButtonVariant, FeathersButton, FeathersTextInput, FeathersTextInputContainer,
            FeathersToolButton,
        },
        display::caption,
        font_styles::InheritableFont,
        theme::ThemedText,
    },
    image::{CompressedImageFormats, ImageSampler, ImageType},
    input_focus::{FocusCause, InputFocus},
    picking::cursor::EntityCursor,
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextEdit, TextEditChange},
    ui_widgets::{Activate, ScrollArea},
    window::{PrimaryWindow, RequestRedraw, SystemCursorIcon},
};
use hiraku_engine::runtime_control::RuntimeControl;

use crate::i18n::{EditorLanguage, LanguageState, LocalizedText, tr};
use crate::icons::{self, Icon};
use crate::layout::{EditorLayoutState, Tooltip};
use crate::model::{
    EditorProject, HubConfig, HubProjectSummary, ProjectStructure, ensure_silent_standby_project,
    format_relative_time, scaffold_new_project,
};
use crate::theme::{EditorPalette, ThemeLockedColor, ThemeManager, ThemePreference, colors};
use crate::ui::file_dialog::{
    FileDialogMode, FileDialogPurpose, FileDialogResult, FileDialogState, OpenFileDialogRequest,
};
use crate::ui::window_chrome::{
    MACOS_TRAFFIC_LIGHT_PADDING, WindowDragRegion, on_titlebar_drag_press, window_controls_scene,
};
use crate::ui::multi_window::DialogOpenUpdateSet;
use crate::ui::viewport::ViewportPlaybackState;
use crate::ui::widgets::{
    DialogCloseReason, DialogCloseRequested, DialogHost, DialogShell, SegmentChip, SegmentOption,
    SegmentSelected, set_segment_selection, spawn_segmented_chips, sync_dialog_shells,
};

pub use observers::{
    on_settings_browse_dir_clicked, on_settings_language_press, on_settings_theme_press,
    on_settings_word_wrap_press,
};
pub use scene::start_screen_scene;
pub use settings::{spawn_editor_settings_cards, spawn_theme_thumbnail_picker};
pub use state::{
    CanvasSizePreset, validate_canvas_dimensions, AppViewMode, HubTab, OpenProjectRequest,
    ReturnToHubRequest, HubState, HubRootNode, SettingsLanguageChip, SettingsThemeChip,
    SettingsWordWrapToggle,
};

use new_project_modal::{on_new_resolution_slot_added, seed_new_project_name_input};
use project_list::rebuild_hub_on_change;
use requests::{
    handle_hub_file_dialog_results, handle_hub_keys, handle_open_project_requests,
    handle_return_to_hub_requests,
};
use state::{HubSyncState, HubIconCache};

pub struct StartScreenPlugin;

impl Plugin for StartScreenPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<OpenProjectRequest>()
            .add_message::<ReturnToHubRequest>()
            .init_resource::<HubSyncState>()
            .init_resource::<HubIconCache>()
            .add_observer(on_new_resolution_slot_added)
            .add_systems(
                Update,
                (
                    handle_open_project_requests,
                    handle_return_to_hub_requests,
                    handle_hub_file_dialog_results,
                    rebuild_hub_on_change,
                    seed_new_project_name_input,
                    handle_hub_keys,
                )
                    .chain()
                    .in_set(DialogOpenUpdateSet)
                    .before(sync_dialog_shells),
            );
    }
}
