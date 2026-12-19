//! [`PetalsSectionCard`] — framed card container with header, optional subtitle/actions, and body.

use bevy::{
    feathers::constants::fonts,
    prelude::*,
    text::{FontSize, FontSourceTemplate},
};

use super::helpers::{column, frame, glyph, horizontal, label};
use crate::{
    icons::{Icon, LucideIconGlyph, PETALS_LUCIDE_FONT},
    theme::{BODY_SIZE, GAP, PADDING, RADIUS, TITLE_SIZE, TextToken, WidgetStyle},
};

/// Declarative card container `SceneComponent` usable in `bsn!` via `@PetalsSectionCard { ... }`.
#[derive(SceneComponent, Default, Clone, Reflect)]
#[scene(PetalsSectionCardProps)]
#[reflect(Component, Clone, Default)]
pub struct PetalsSectionCard;

/// Properties for [`PetalsSectionCard`].
pub struct PetalsSectionCardProps {
    pub title: String,
    pub icon: Option<Icon>,
    pub subtitle: Option<String>,
    pub actions: Box<dyn SceneList>,
    pub body: Box<dyn SceneList>,
}

impl Default for PetalsSectionCardProps {
    fn default() -> Self {
        Self {
            title: String::new(),
            icon: None,
            subtitle: None,
            actions: Box::new(bsn_list! {}),
            body: Box::new(bsn_list! {}),
        }
    }
}

impl PetalsSectionCard {
    /// Builds the declarative `Scene` for [`PetalsSectionCard`].
    pub fn scene(props: PetalsSectionCardProps) -> impl Scene {
        let icon_display = if props.icon.is_some() {
            Display::Flex
        } else {
            Display::None
        };
        let glyph_str = props
            .icon
            .map(|ic| String::from(ic.unicode()))
            .unwrap_or_default();
        let subtitle_display = if props.subtitle.is_some() {
            Display::Flex
        } else {
            Display::None
        };
        let subtitle_text = props.subtitle.unwrap_or_default();
        let title_text = props.title;

        bsn! {
            Node {
                flex_direction: FlexDirection::Column,
                column_gap: px(GAP),
                row_gap: px(GAP),
                padding: UiRect::all(px(PADDING)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(RADIUS)),
            }
            WidgetStyle::card()
            Children [
                Node {
                    column_gap: px(GAP),
                    row_gap: px(GAP),
                    align_items: AlignItems::Center,
                }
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
                    WidgetStyle::ink(TextToken::Accent)
                    Pickable::IGNORE
                    --
                    Node {
                        flex_grow: 1.0,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(GAP),
                    }
                    Children [
                        Text(title_text)
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(TITLE_SIZE),
                        }
                        WidgetStyle::ink(TextToken::Primary)
                        Pickable::IGNORE
                        --
                        Node {
                            display: subtitle_display,
                        }
                        Text(subtitle_text)
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(BODY_SIZE),
                        }
                        WidgetStyle::ink(TextToken::Muted)
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        column_gap: px(GAP),
                        row_gap: px(GAP),
                        align_items: AlignItems::Center,
                    }
                    Children [
                        {props.actions}
                    ]
                ]
                --
                Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: px(GAP),
                }
                Children [
                    {props.body}
                ]
            ]
        }
    }
}

/// Imperative descriptor for [`spawn_section_card`].
#[derive(Clone, Debug, Default)]
pub struct SectionCardSpec {
    pub title: String,
    pub icon: Option<Icon>,
    pub subtitle: Option<String>,
}

/// Entity handles for a spawned section card.
#[derive(Component, Clone, Copy, Debug)]
pub struct SectionCard {
    pub root: Entity,
    pub actions: Entity,
    pub body: Entity,
}

/// Spawns a framed section card under `parent` and returns its root, actions slot, and body slot.
pub fn spawn_section_card(world: &mut World, parent: Entity, spec: SectionCardSpec) -> SectionCard {
    let root = world
        .spawn((
            ChildOf(parent),
            Node {
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(PADDING)),
                ..frame()
            },
            WidgetStyle::card(),
        ))
        .id();
    let header = world.spawn((ChildOf(root), horizontal())).id();
    if let Some(icon) = spec.icon {
        glyph(world, header, icon, TextToken::Accent);
    }
    let heading = world
        .spawn((
            ChildOf(header),
            Node {
                flex_grow: 1.,
                ..column()
            },
        ))
        .id();
    let title = label(world, heading, &spec.title, TextToken::Primary);
    world.get_mut::<TextFont>(title).unwrap().font_size = FontSize::Px(TITLE_SIZE);
    if let Some(sub) = spec.subtitle {
        label(world, heading, &sub, TextToken::Muted);
    }
    let actions = world.spawn((ChildOf(header), horizontal())).id();
    let body = world.spawn((ChildOf(root), column())).id();
    let card = SectionCard {
        root,
        actions,
        body,
    };
    world.entity_mut(root).insert(card);
    card
}
