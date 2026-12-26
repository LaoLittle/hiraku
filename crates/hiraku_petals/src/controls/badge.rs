//! [`PetalsBadge`] — compact rounded pill badge with semantic tone and optional Lucide icon.

use bevy::{
    feathers::constants::fonts,
    prelude::*,
    text::{FontSize, FontSourceTemplate},
};

use super::helpers::{frame, glyph, label, widget_font};
use crate::{
    icons::{Icon, LucideIconGlyph, PETALS_LUCIDE_FONT},
    theme::{BorderToken, GAP, SMALL_SIZE, SurfaceToken, TITLE_SIZE, TextToken, WidgetStyle},
};

/// Semantic tone for [`PetalsBadge`] and [`PillBadgeSpec`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Reflect)]
pub enum PillTone {
    #[default]
    Neutral,
    Accent,
    Driver,
    Success,
    Warning,
    Error,
    Muted,
}

impl PillTone {
    pub const fn text_token(self) -> TextToken {
        match self {
            Self::Neutral => TextToken::Primary,
            Self::Accent => TextToken::Accent,
            Self::Driver => TextToken::Driver,
            Self::Success => TextToken::Success,
            Self::Warning => TextToken::Warning,
            Self::Error => TextToken::Error,
            Self::Muted => TextToken::Muted,
        }
    }

    pub const fn frame_tokens(self) -> (SurfaceToken, BorderToken) {
        match self {
            Self::Driver => (SurfaceToken::Driver, BorderToken::Driver),
            _ => (SurfaceToken::Pill, BorderToken::Pill),
        }
    }
}

/// Declarative rounded pill badge `SceneComponent` usable in `bsn!` via `@PetalsBadge { ... }`.
#[derive(SceneComponent, Default, Clone, Reflect)]
#[scene(PetalsBadgeProps)]
#[reflect(Component, Clone, Default)]
pub struct PetalsBadge;

/// Properties for [`PetalsBadge`].
#[derive(Clone, Debug, Default)]
pub struct PetalsBadgeProps {
    pub label: String,
    pub icon: Option<Icon>,
    pub tone: PillTone,
    pub mono: bool,
}

impl PetalsBadge {
    /// Builds the declarative `Scene` for [`PetalsBadge`].
    pub fn scene(props: PetalsBadgeProps) -> impl Scene {
        let ink = props.tone.text_token();
        let (surface_tok, border_tok) = props.tone.frame_tokens();
        let font_path = if props.mono {
            fonts::MONO
        } else {
            fonts::REGULAR
        };
        let label_text = props.label;
        let icon_text = props.icon.map(|ic| String::from(ic.unicode()));
        let icon_display = if icon_text.is_some() {
            Display::Flex
        } else {
            Display::None
        };
        let glyph_str = icon_text.unwrap_or_default();

        bsn! {
            Node {
                column_gap: px(GAP),
                row_gap: px(GAP),
                padding: UiRect::axes(px(7), px(2)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(16)),
                align_items: AlignItems::Center,
            }
            WidgetStyle::frame(surface_tok, border_tok)
            Children [
                Node {
                    display: icon_display,
                }
                Text(glyph_str)
                TextFont {
                    font: FontSourceTemplate::Handle(PETALS_LUCIDE_FONT),
                    font_size: FontSize::Px(TITLE_SIZE),
                }
                LucideIconGlyph
                WidgetStyle::ink(ink)
                Pickable::IGNORE
                --
                Text(label_text)
                TextFont {
                    font: FontSourceTemplate::Handle(font_path),
                    font_size: FontSize::Px(SMALL_SIZE),
                }
                WidgetStyle::ink(ink)
                Pickable::IGNORE
            ]
        }
    }
}

/// Imperative descriptor for [`spawn_pill_badge`].
#[derive(Clone, Debug, Default)]
pub struct PillBadgeSpec {
    pub label: String,
    pub icon: Option<Icon>,
    pub tone: PillTone,
    pub mono: bool,
}

/// Spawns a compact pill badge under `parent`.
pub fn spawn_pill_badge(world: &mut World, parent: Entity, spec: PillBadgeSpec) -> Entity {
    let ink = spec.tone.text_token();
    let (surface_tok, border_tok) = spec.tone.frame_tokens();
    let root = world
        .spawn((
            ChildOf(parent),
            Node {
                border_radius: BorderRadius::all(px(16)),
                padding: UiRect::axes(px(7), px(2)),
                align_items: AlignItems::Center,
                ..frame()
            },
            WidgetStyle::frame(surface_tok, border_tok),
        ))
        .id();
    if let Some(icon) = spec.icon {
        glyph(world, root, icon, ink);
    }
    let text = label(world, root, &spec.label, ink);
    let font = widget_font(world, spec.mono, SMALL_SIZE);
    world.entity_mut(text).insert(font);
    root
}
