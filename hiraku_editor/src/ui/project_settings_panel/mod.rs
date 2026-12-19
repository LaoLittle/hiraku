//! Full tabbed Project Settings modal/overlay (`settings.hson` GUI editor) built with
//! Bevy 0.20 `bsn!`, `bevy_feathers`, and `crate::model::settings_doc::ProjectSettingsDocument`.
//!
//! Listens to `OpenProjectSettingsRequest` and `EditorProject::show_project_settings` to open a
//! 5-tab modal covering the complete engine `settings.hson` schema:
//! - **General**: Name, ID, Icon, custom Canvas W×H + presets, any-script Startup picker
//! - **Directories**: `texturesDir`, `charactersDir`, `backgroundsDir`, `bgmDir`,
//!   `soundeffectsDir`, `voiceDir`, `moviesDir`, `resRoot`, `fonts.path`
//! - **Input & Printer**: `keyboardFocus`, `gamepadNavigation` (Disabled / Default / Custom),
//!   and `printer` (`clearOnAdvance`, `hideDurationMs`)
//! - **Localization**: `original` language + add/edit/remove language rows with optional fallback
//!   and live validation
//! - **Preferences**: default volumes & mutes, `textInterval`, `autoDelay`, `duckBgm`,
//!   `duckBgmLevel`, `movieVolume`, `reading.*`, and `characterVoiceVolumes` add/edit/remove
//!   (while preserving unknown custom keys losslessly).

mod dialog;
mod observers;
mod persistence;
mod state;
mod tabs_general_dirs;
mod tabs_input_i18n;
#[cfg(test)]
mod tests;

use bevy::{
    app::PropagateOver,
    feathers::{
        constants::{fonts, size},
        controls::{
            ButtonVariant, FeathersButton, FeathersTextInput, FeathersTextInputContainer,
            FeathersToolButton,
        },
        display::caption,
        font_styles::InheritableFont,
        theme::ThemedText,
    },
    input::mouse::{MouseScrollUnit, MouseWheel},
    input_focus::InputFocus,
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextEdit, TextEditChange},
    ui_widgets::Activate,
    window::{RequestRedraw, SystemCursorIcon},
};

use crate::i18n::{LanguageState, LocalizedText, tr};
use crate::icons::{self, Icon};
use crate::layout::Tooltip;
use crate::model::{
    EditorProject,
    project::OpenProjectSettingsRequest,
    settings_doc::{
        GamepadNavigationDoc, LanguageEntryDoc, LocalizationDoc, ProjectSettingsDocument,
    },
};
use crate::theme::{EditorPalette, ThemeManager, colors};
use crate::ui::file_dialog::{
    FileDialogFilter, FileDialogMode, FileDialogPurpose, OpenFileDialogRequest,
};
use crate::ui::multi_window::{
    DetachablePanel, DialogOpenUpdateSet, MultiWindowManager, dialog_backdrop_display,
};
use crate::ui::start_screen::{
    AppViewMode, CanvasSizePreset, HubState, spawn_editor_settings_cards,
    validate_canvas_dimensions,
};

use self::dialog::{
    consume_open_project_settings_requests, handle_project_settings_keyboard,
    handle_project_settings_scroll, rebuild_project_settings_ui, seed_project_settings_inputs,
};
use self::tabs_general_dirs::rebuild_startup_script_chips_on_filter;

pub use self::dialog::project_settings_overlay_scene;
pub use self::state::{
    OpenPreferencesRequest, PreferencesSection, ProjectSettingsBackdrop, ProjectSettingsFrame,
    ProjectSettingsHeader, ProjectSettingsPanelState,
};

pub struct ProjectSettingsPanelPlugin;

impl Plugin for ProjectSettingsPanelPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ProjectSettingsPanelState>()
            .add_message::<OpenProjectSettingsRequest>()
            .add_message::<OpenPreferencesRequest>()
            .add_systems(
                Update,
                (
                    consume_open_project_settings_requests,
                    handle_project_settings_keyboard,
                    rebuild_project_settings_ui,
                    rebuild_startup_script_chips_on_filter,
                    seed_project_settings_inputs,
                    handle_project_settings_scroll,
                )
                    .chain()
                    .in_set(DialogOpenUpdateSet),
            );
    }
}
