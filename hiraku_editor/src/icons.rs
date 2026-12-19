//! Embedded Lucide icon font and `bsn!` UI helpers for `hiraku_editor`.
//!
//! Adapted from Jackdaw's `jackdaw_feathers::icons` pattern: uses `lucide-icons` glyph codepoints
//! rendered through `embedded://hiraku_editor/fonts/lucide.ttf`, with `PropagateOver::<TextFont>`
//! so buttons inherit Bevy Feathers text colors without overwriting the icon font.

use bevy::{
    app::PropagateOver,
    feathers::theme::ThemedText,
    prelude::*,
    text::{FontSize, FontSourceTemplate},
};
pub use hiraku_petals::icons::{Icon, LucideIconGlyph};

use crate::model::CommandKind;

/// Embedded asset URI registered by `hiraku_petals::PetalsPlugin` from `lucide_icons::LUCIDE_FONT_BYTES`.
pub const LUCIDE_FONT: &str = hiraku_petals::icons::PETALS_LUCIDE_FONT;

/// Renders a standalone Lucide icon glyph with an explicit color.
pub fn icon(glyph: Icon, size: f32, color: Color) -> impl Scene {
    let text = String::from(glyph.unicode());
    bsn! {
        Text(text)
        TextFont {
            font: FontSourceTemplate::Handle(LUCIDE_FONT),
            font_size: FontSize::Px(size),
        }
        TextColor(color)
        LucideIconGlyph
        Pickable::IGNORE
    }
}

/// Renders a Lucide icon glyph inside a `FeathersButton` / `FeathersToolButton` caption.
///
/// Uses `PropagateOver::<TextFont>` so the button's `InheritableFont` does not override
/// the Lucide font, while `ThemedText` keeps hover/active button colors consistent.
pub fn button_icon(glyph: Icon, size: f32) -> impl Scene {
    let text = String::from(glyph.unicode());
    bsn! {
        Text(text)
        TextFont {
            font: FontSourceTemplate::Handle(LUCIDE_FONT),
            font_size: FontSize::Px(size),
        }
        ~{PropagateOver::<TextFont>::default()}
        ThemedText
        LucideIconGlyph
        Pickable::IGNORE
    }
}

/// Renders a colored Lucide icon glyph inside a `FeathersButton` / `FeathersToolButton` caption.
pub fn button_icon_colored(glyph: Icon, size: f32, color: Color) -> impl Scene {
    let text = String::from(glyph.unicode());
    bsn! {
        Text(text)
        TextFont {
            font: FontSourceTemplate::Handle(LUCIDE_FONT),
            font_size: FontSize::Px(size),
        }
        ~{PropagateOver::<TextFont>::default()}
        TextColor(color)
        LucideIconGlyph
        Pickable::IGNORE
    }
}

/// Maps each visual novel `CommandKind` to a distinct Lucide icon.
pub fn command_icon(kind: CommandKind) -> Icon {
    match kind {
        CommandKind::Comment => Icon::Hash,
        CommandKind::Dialogue => Icon::MessageSquare,
        CommandKind::Background => Icon::Image,
        CommandKind::Picture => Icon::Layers,
        CommandKind::Character => Icon::User,
        CommandKind::Camera => Icon::Crosshair,
        CommandKind::Stage => Icon::Box,
        CommandKind::Effect => Icon::Sparkles,
        CommandKind::Movie => Icon::Film,
        CommandKind::Audio => Icon::Music,
        CommandKind::Choice => Icon::GitBranch,
        CommandKind::ChoiceOption => Icon::CircleDot,
        CommandKind::Wait => Icon::Clock,
        CommandKind::Navigate => Icon::ArrowRight,
        CommandKind::Variable => Icon::SlidersHorizontal,
        CommandKind::Storage => Icon::Save,
        CommandKind::Ui => Icon::LayoutPanelTop,
        CommandKind::ControlFlow => Icon::GitFork,
        CommandKind::Parallel => Icon::Layers,
        CommandKind::Sequence => Icon::List,
        CommandKind::AwaitTask => Icon::Clock,
        CommandKind::Action => Icon::Sparkles,
        CommandKind::Declaration => Icon::FileText,
        CommandKind::Raw => Icon::Code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lucide_font_path_matches_embedded_registration() {
        let expected = LUCIDE_FONT
            .strip_prefix("embedded://")
            .expect("LUCIDE_FONT uses embedded://");
        assert_eq!(expected, hiraku_petals::icons::PETALS_LUCIDE_EMBEDDED_PATH);
    }
}
