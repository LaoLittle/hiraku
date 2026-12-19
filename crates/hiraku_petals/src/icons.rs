//! Embedded Lucide icon font and `bsn!` helpers for `hiraku_petals`.

use bevy::{
    prelude::*,
    text::{FontSize, FontSourceTemplate},
};
pub use lucide_icons::Icon;

/// Relative embedded asset path registered by [`crate::PetalsPlugin`].
pub const PETALS_LUCIDE_EMBEDDED_PATH: &str = "hiraku_petals/fonts/lucide.ttf";

/// Embedded asset URI registered by [`crate::PetalsPlugin`] from `lucide_icons::LUCIDE_FONT_BYTES`.
pub const PETALS_LUCIDE_FONT: &str = "embedded://hiraku_petals/fonts/lucide.ttf";

/// Marker component placed on every Lucide glyph so font fallback systems skip
/// Private Use Area icon codepoints.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct LucideIconGlyph;

/// Renders a standalone Lucide icon glyph inside a `bsn!` scene.
pub fn petals_icon(glyph: Icon, size: f32, color: Color) -> impl Scene {
    let text = String::from(glyph.unicode());
    bsn! {
        Text(text)
        TextFont {
            font: FontSourceTemplate::Handle(PETALS_LUCIDE_FONT),
            font_size: FontSize::Px(size),
        }
        TextColor(color)
        LucideIconGlyph
        crate::theme::PetalsThemeManaged
        Pickable::IGNORE
    }
}
