//! Full tabbed Project Settings modal/overlay (`settings.hson` GUI editor) backed by
//! `PropertySession` (`TargetId::HsonRoot`), `HsonSourceBackend`, and `StructInspector`
//! (Astra Architecture Review §5.6, §7.5, §7.7, §12 Phase 4, §13).
//!
//! Listens to `OpenProjectSettingsRequest` and `EditorProject::show_project_settings` to open a
//! 5-tab modal covering the complete engine `settings.hson` schema without ever regenerating or
//! clobbering existing `settings.hson` files via `to_hson()`:
//! - **General**: `name`, `id`, `icon` (+ Import Icon), `canvasSize` (`W` / `H` integer
//!   `PetalsScalarInput`s patching `(1920, 1080)` tuple elements in-place + presets),
//!   `blendSpace` (`Linear` / `sRGB` segmented chips with 2px Override accent bar + lossless `↺`
//!   Revert), 3D `rendering` (`hdr` `PetalsSwitch`, `tonemapping` dimmed to `0.55` when
//!   `hdr == false` while remaining selectable, `debandDither`), and `startup` / `boot.startup`
//! - **Directories**: `texturesDir`, `charactersDir`, `backgroundsDir`, `bgmDir`,
//!   `soundeffectsDir`, `voiceDir`, `moviesDir`, `effectsDir`, `resRoot`, `fonts.path`
//! - **Input & Printer**: `keyboardFocus`, `gamepadNavigation` (Disabled / Default / Custom),
//!   and `printer` (`clearOnAdvance`, `hideDurationMs`)
//! - **Localization**: `localization` (`original` language + `languages` list with optional
//!   `fallback` and live domain validation)
//! - **Preferences**: `userPreferences` audio volumes & mutes, `textInterval`, `autoDelay`,
//!   `duckBgm`, `duckBgmLevel`, `reading.*`, and `characterVoiceVolumes` (preserving any unknown
//!   custom HSON keys, `//` comments, and CRLF line endings byte-for-byte).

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
    input_focus::InputFocus,
    picking::cursor::EntityCursor,
    prelude::*,
    text::{EditableText, FontSourceTemplate},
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
    settings_doc::ProjectSettingsDocument,
    universal_inspector::{
        DocumentId, LeafWrite, PathSegment, Presence, PropertyAddress, PropertyPath,
        PropertySession, TargetId,
    },
};
use crate::theme::{EditorPalette, ThemeManager, colors};
use crate::ui::file_dialog::{
    FileDialogFilter, FileDialogMode, FileDialogPurpose, OpenFileDialogRequest,
};
use crate::ui::multi_window::{DetachablePanel, DialogOpenUpdateSet};
use crate::ui::preferences::{spawn_editor_settings, spawn_language_picker, spawn_theme_picker};
use crate::ui::script_editor::{CodeEditorSurface, ScriptEditorState};
use crate::ui::start_screen::{AppViewMode, CanvasSizePreset, HubState};
use crate::ui::universal_inspector::{
    PropertyDrawerRegistry, UniversalCatalogResolver, UniversalControlBinding,
    UniversalInspectorPlugin, UniversalPropertyAction, UniversalPropertyEdited, UniversalRowSpec,
    build_struct_inspector_spec, mount_or_reconcile_struct_inspector,
};
use crate::ui::widgets::{
    DialogCloseRequested, DialogHost, DialogShell, SegmentOption, SegmentSelected,
    set_segment_selection, spawn_segmented_chips, sync_dialog_shells,
};

use self::dialog::{
    consume_open_project_settings_requests, handle_project_settings_keyboard,
    rebuild_project_settings_ui, sync_preferences_dialog_shell,
};

pub use self::dialog::project_settings_overlay_scene;
pub use self::persistence::commit_imported_project_icon;
pub use self::state::{
    OpenPreferencesRequest, PreferencesSection, ProjectSettingsBackdrop, ProjectSettingsFrame,
    ProjectSettingsHeader, ProjectSettingsInspectorRoot, ProjectSettingsPanelState,
};

pub struct ProjectSettingsPanelPlugin;

impl Plugin for ProjectSettingsPanelPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<UniversalInspectorPlugin>() {
            app.add_plugins(UniversalInspectorPlugin);
        }
        {
            let mut registry = app.world_mut().resource_mut::<PropertyDrawerRegistry>();
            registry
                .register_custom_drawer(
                    tabs_general_dirs::CUSTOM_DRAWER_GAMEPAD_NAV,
                    tabs_input_i18n::mount_or_reconcile_gamepad_navigation_drawer,
                )
                .register_custom_drawer(
                    tabs_general_dirs::CUSTOM_DRAWER_LOCALIZATION,
                    tabs_input_i18n::mount_or_reconcile_localization_drawer,
                );
        }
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
                )
                    .chain()
                    .in_set(DialogOpenUpdateSet)
                    .before(sync_dialog_shells),
            );
    }
}
