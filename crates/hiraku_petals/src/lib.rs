//! **Hiraku Petals** — compact, desktop-first Bevy 0.20 UI widget toolkit.
//!
//! Modeled after `bevy_feathers`'s `SceneComponent` + `FromTemplate` + `bsn!` +
//! `bevy_ui_widgets` pattern while keeping a clean, domain-free design system
//! independent of any application model.

pub mod controls;
pub mod icons;
pub mod theme;

pub use controls::{PetalsCheckbox, PetalsCheckboxProps, PetalsSwitch, PetalsSwitchProps};
pub use icons::{Icon, LucideIconGlyph, PETALS_LUCIDE_FONT, petals_icon};
pub use theme::{PetalsPalette, PetalsThemeManaged};

pub mod prelude {
    pub use crate::controls::{
        PetalsCheckbox, PetalsCheckboxProps, PetalsSwitch, PetalsSwitchProps,
    };
    pub use crate::icons::{Icon, LucideIconGlyph, petals_icon};
    pub use crate::theme::{PetalsPalette, PetalsThemeManaged};
}

use bevy::{
    asset::io::embedded::EmbeddedAssetRegistry,
    prelude::*,
};
use std::path::{Path, PathBuf};

/// Core plugin registering the version-locked Lucide icon font from `lucide-icons`,
/// theme palette defaults, and reactive control style systems for all `Petals*` `SceneComponent`s.
pub struct PetalsPlugin;

impl Plugin for PetalsPlugin {
    fn build(&self, app: &mut App) {
        if let Some(embedded) = app.world().get_resource::<EmbeddedAssetRegistry>() {
            embedded.insert_asset(
                PathBuf::new(),
                Path::new(icons::PETALS_LUCIDE_EMBEDDED_PATH),
                lucide_icons::LUCIDE_FONT_BYTES,
            );
        }
        if app.world().contains_resource::<AssetServer>() {
            app.init_asset::<Font>();
        }
        app.init_resource::<theme::PetalsPalette>()
            .add_plugins(controls::PetalsControlsPlugin);
    }
}
