//! Full tabbed Project Settings modal/overlay (`settings.hson` GUI editor) built with
//! Bevy 0.20 `bsn!`, `bevy_feathers`, and `crate::model::settings_doc::ProjectSettingsDocument`.
//!
//! Listens to `OpenProjectSettingsRequest` and `EditorProject::show_project_settings` to open a
//! 5-tab modal covering the complete engine `settings.hson` schema:
//! - **General**: Name, ID, Icon, custom Canvas W×H + presets, `blendSpace` (`Linear` / `sRGB`),
//!   3D `rendering` (HDR, Tonemapping, Deband Dither), and any-script Startup picker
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
        theme::ThemedText,
    },
    picking::cursor::EntityCursor,
    prelude::*,
    text::FontSourceTemplate,
    ui_widgets::{Activate, ScrollArea},
    window::{RequestRedraw, SystemCursorIcon},
};
use hiraku_petals::{PetalsButton, PetalsButtonVariant, PetalsToolButton, petals_caption};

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
use crate::ui::multi_window::{DetachablePanel, DialogOpenUpdateSet};
use crate::ui::preferences::{spawn_editor_settings, spawn_language_picker, spawn_theme_picker};
use crate::ui::start_screen::{
    AppViewMode, CanvasSizePreset, HubState, validate_canvas_dimensions,
};
use crate::ui::widgets::{
    DialogCloseRequested, DialogHost, DialogShell, FormRowLayout, QuickPickActivated,
    QuickPickItem, SectionCardSpec, SegmentOption, SegmentSelected, TextFieldCommitted,
    ValidationState, spawn_form_row, spawn_quick_pick_chips,
    spawn_section_card as spawn_widget_section_card, spawn_segmented_chips, spawn_text_field,
    sync_dialog_shells,
};

use self::dialog::{
    consume_open_project_settings_requests, handle_project_settings_keyboard,
    rebuild_project_settings_ui, sync_preferences_dialog_shell,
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
                    sync_preferences_dialog_shell,
                    rebuild_project_settings_ui,
                    rebuild_startup_script_chips_on_filter,
                )
                    .chain()
                    .in_set(DialogOpenUpdateSet)
                    .before(sync_dialog_shells),
            );
    }
}
