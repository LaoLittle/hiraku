//! Embedded Lucide icon font and `bsn!` helpers for `hiraku_petals`.

use bevy::{
    app::PropagateOver,
    feathers::theme::ThemedText,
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

/// Renders a standalone Lucide icon glyph inside a `bsn!` scene with an explicit color.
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

/// Renders a Lucide icon glyph inside a [`crate::PetalsButton`] / [`crate::PetalsToolButton`] caption.
///
/// Uses `PropagateOver::<TextFont>` so the button's `InheritableFont` does not override
/// the Lucide font, while `ThemedText` inherits the button's reactive text color.
pub fn petals_button_icon(glyph: Icon, size: f32) -> impl Scene {
    let text = String::from(glyph.unicode());
    bsn! {
        Text(text)
        TextFont {
            font: FontSourceTemplate::Handle(PETALS_LUCIDE_FONT),
            font_size: FontSize::Px(size),
        }
        ~{PropagateOver::<TextFont>::default()}
        ThemedText
        LucideIconGlyph
        Pickable::IGNORE
    }
}

/// Renders a fixed-color Lucide icon glyph inside a [`crate::PetalsButton`] / [`crate::PetalsToolButton`] caption.
pub fn petals_button_icon_colored(glyph: Icon, size: f32, color: Color) -> impl Scene {
    let text = String::from(glyph.unicode());
    bsn! {
        Text(text)
        TextFont {
            font: FontSourceTemplate::Handle(PETALS_LUCIDE_FONT),
            font_size: FontSize::Px(size),
        }
        ~{PropagateOver::<TextFont>::default()}
        TextColor(color)
        LucideIconGlyph
        Pickable::IGNORE
    }
}
