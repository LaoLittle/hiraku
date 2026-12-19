//! [`PetalsNotice`] — inline semantic callout banner (Info / Tip / Warning / Error).

use bevy::{
    feathers::constants::fonts,
    prelude::*,
    text::{FontSize, FontSourceTemplate},
};

use super::helpers::{column, frame, glyph, label};
use crate::{
    icons::{Icon, LucideIconGlyph, PETALS_LUCIDE_FONT},
    theme::{BODY_SIZE, BorderToken, GAP, RADIUS, SurfaceToken, TITLE_SIZE, TextToken, WidgetStyle},
};

/// Visual severity for [`PetalsNotice`] and [`InlineNoticeSpec`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Reflect)]
pub enum NoticeSeverity {
    #[default]
    Info,
    Tip,
    Warning,
    Error,
}

impl NoticeSeverity {
    pub const fn tokens(self) -> (SurfaceToken, BorderToken, TextToken, Icon) {
        match self {
            Self::Info => (
                SurfaceToken::Notice,
                BorderToken::Notice,
                TextToken::Accent,
                Icon::Info,
            ),
            Self::Tip => (
                SurfaceToken::Tip,
                BorderToken::Tip,
                TextToken::Success,
                Icon::Lightbulb,
            ),
            Self::Warning => (
                SurfaceToken::Warning,
                BorderToken::Warning,
                TextToken::Warning,
                Icon::TriangleAlert,
            ),
            Self::Error => (
                SurfaceToken::Error,
                BorderToken::Error,
                TextToken::Error,
                Icon::CircleAlert,
            ),
        }
    }
}

/// Declarative inline notice `SceneComponent` usable in `bsn!` via `@PetalsNotice { ... }`.
#[derive(SceneComponent, Default, Clone, Reflect)]
#[scene(PetalsNoticeProps)]
#[reflect(Component, Clone, Default)]
pub struct PetalsNotice;

/// Properties for [`PetalsNotice`].
#[derive(Clone, Debug, Default)]
pub struct PetalsNoticeProps {
    pub severity: NoticeSeverity,
    pub title: Option<String>,
    pub message: String,
}

impl PetalsNotice {
    /// Builds the declarative `Scene` for [`PetalsNotice`].
    pub fn scene(props: PetalsNoticeProps) -> impl Scene {
        let (surface, border, ink, icon) = props.severity.tokens();
        let glyph_str = String::from(icon.unicode());
        let title_display = if props.title.is_some() {
            Display::Flex
        } else {
            Display::None
        };
        let spec_severity = props.severity;
        let spec_title = props.title.clone();
        let spec_message = props.message.clone();
        let title_text = props.title.unwrap_or_default();
        let message_text = props.message;

        bsn! {
            Node {
                column_gap: px(GAP),
                row_gap: px(GAP),
                padding: UiRect::axes(px(GAP), px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(RADIUS)),
                align_items: AlignItems::Center,
            }
            WidgetStyle::frame(surface, border)
            InlineNoticeSpec {
                severity: spec_severity,
                title: spec_title,
                message: spec_message,
            }
            Children [
                Text(glyph_str)
                TextFont {
                    font: FontSourceTemplate::Handle(PETALS_LUCIDE_FONT),
                    font_size: FontSize::Px(TITLE_SIZE),
                }
                LucideIconGlyph
                WidgetStyle::ink(ink)
                Pickable::IGNORE
                --
                Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: px(GAP),
                }
                Children [
                    Node {
                        display: title_display,
                    }
                    Text(title_text)
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(BODY_SIZE),
                    }
                    WidgetStyle::ink(ink)
                    Pickable::IGNORE
                    --
                    Text(message_text)
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(BODY_SIZE),
                    }
                    WidgetStyle::ink(TextToken::Primary)
                    Pickable::IGNORE
                ]
            ]
        }
    }
}

/// Component & descriptor attached to spawned inline notices.
#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineNoticeSpec {
    pub severity: NoticeSeverity,
    pub title: Option<String>,
    pub message: String,
}

/// Spawns an inline callout notice under `parent`.
pub fn spawn_inline_notice(world: &mut World, parent: Entity, spec: InlineNoticeSpec) -> Entity {
    let (surface, border, ink, icon) = spec.severity.tokens();
    let root = world
        .spawn((
            ChildOf(parent),
            Node {
                align_items: AlignItems::Center,
                ..frame()
            },
            WidgetStyle::frame(surface, border),
        ))
        .id();
    glyph(world, root, icon, ink);
    let body = world.spawn((ChildOf(root), column())).id();
    if let Some(title) = &spec.title {
        label(world, body, title, ink);
    }
    label(world, body, &spec.message, TextToken::Primary);
    world.entity_mut(root).insert(spec);
    root
}
