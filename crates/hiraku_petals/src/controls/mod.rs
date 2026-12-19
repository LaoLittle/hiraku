//! Core `Petals*` `SceneComponent` widgets built on `bevy_ui_widgets`.

pub mod checkbox;
pub mod switch;

pub use checkbox::{PetalsCheckbox, PetalsCheckboxProps};
pub use switch::{PetalsSwitch, PetalsSwitchProps};

use bevy::{
    prelude::*,
    ui_widgets::CheckboxPlugin,
};

/// Registers interaction observers and reactive style systems for all `Petals*` controls.
pub struct PetalsControlsPlugin;

impl Plugin for PetalsControlsPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<CheckboxPlugin>() {
            app.add_plugins(CheckboxPlugin);
        }
        app.add_plugins((checkbox::PetalsCheckboxPlugin, switch::PetalsSwitchPlugin));
    }
}
