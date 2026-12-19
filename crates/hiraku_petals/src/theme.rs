//! Semantic palette and styling opt-out marker for `hiraku_petals` controls.

use bevy::prelude::*;

/// Marker placed on every styled UI node owned by `hiraku_petals` so external
/// theme remappers skip them and let `PetalsPlugin` drive colors via [`PetalsPalette`].
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct PetalsThemeManaged;

/// Theme-reactive palette consumed by all `Petals*` controls.
///
/// Hosts update this resource whenever the active color theme changes; every
/// `Petals*` control automatically re-applies its visuals on [`Res<PetalsPalette>`] change.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct PetalsPalette {
    pub accent: Color,
    pub accent_hover: Color,
    pub accent_pressed: Color,
    pub track_off: Color,
    pub track_off_hover: Color,
    pub border_off: Color,
    pub border_off_hover: Color,
    pub knob_on: Color,
    pub knob_off: Color,
    pub checkmark: Color,
    pub text_primary: Color,
    pub text_muted: Color,
}

impl Default for PetalsPalette {
    fn default() -> Self {
        Self {
            accent: Color::srgb(0.24, 0.52, 0.94),
            accent_hover: Color::srgb(0.30, 0.58, 0.98),
            accent_pressed: Color::srgb(0.19, 0.44, 0.84),
            track_off: Color::srgba(0.18, 0.20, 0.24, 0.85),
            track_off_hover: Color::srgba(0.24, 0.27, 0.32, 0.92),
            border_off: Color::srgb(0.28, 0.31, 0.36),
            border_off_hover: Color::srgb(0.38, 0.42, 0.48),
            knob_on: Color::WHITE,
            knob_off: Color::srgb(0.62, 0.66, 0.72),
            checkmark: Color::WHITE,
            text_primary: Color::srgb(0.92, 0.93, 0.95),
            text_muted: Color::srgb(0.58, 0.62, 0.68),
        }
    }
}
