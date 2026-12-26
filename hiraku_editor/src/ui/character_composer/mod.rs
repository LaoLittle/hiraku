//! Visual **Character & Expression Composer** panel embedded inside the **Characters** workspace tab.
//!
//! Migrated onto lossless [`crate::model::universal_inspector::PropertySession`] +
//! [`crate::model::universal_inspector::HsonSourceBackend`] (`hiraku_hson::parse_spanned` span
//! patching against `EditorProject::hson_documents` working-copy transactions), [`hiraku_petals`]
//! `PetalsScalarInput` & `PetalsColorSwatch` / `ColorPanelPopover` controls, and live 60Hz
//! [`crate::model::character_doc::CharacterPreviewSink`] standing-art preview (Astra Review §7.5, §7.7, §8).

mod components;
mod controls;
mod expressions;
mod gltf_video;
mod motions;
mod observers;
mod parts;
mod rebuild;
mod scene;
mod session_ops;
mod state;
#[cfg(test)]
mod tests;

use bevy::prelude::*;
use hiraku_petals::{PetalsControlsPlugin, PetalsThemePlugin};

pub use self::components::{ComposerColorRole, ComposerOverrideRole, ComposerScalarRole};
use self::controls::reconcile_composer_petals_controls;
use self::rebuild::{
    rebuild_character_composer_ui, seed_composer_inputs, sync_character_composer_doc,
};
pub use self::scene::{
    char_composer_panel_scene, char_new_bar_scene, char_new_button_scene,
    char_right_mode_tabs_scene,
};
pub(crate) use self::state::ComposerDialogAction;
pub use self::state::{
    CharComposerTab, CharRightMode, CharacterComposerState, PartMaskEditorMode, PartSourceMode,
};

pub fn register_character_composer(app: &mut App) {
    if !app.is_plugin_added::<PetalsThemePlugin>() {
        app.add_plugins(PetalsThemePlugin);
    }
    if !app.is_plugin_added::<PetalsControlsPlugin>() {
        app.add_plugins(PetalsControlsPlugin);
    }
    app.init_resource::<CharacterComposerState>().add_systems(
        Update,
        (
            sync_character_composer_doc,
            seed_composer_inputs,
            rebuild_character_composer_ui,
            reconcile_composer_petals_controls,
        )
            .chain(),
    );
}
