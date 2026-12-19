//! Internal layout, typography, and interaction helpers shared across `hiraku_petals` controls.

use bevy::{
    feathers::constants::fonts,
    input_focus::tab_navigation::TabIndex,
    prelude::*,
    text::{FontSize, FontSource},
    ui::InteractionDisabled,
};

use crate::{
    icons::{Icon, LucideIconGlyph, PETALS_LUCIDE_FONT},
    theme::{BODY_SIZE, GAP, RADIUS, TITLE_SIZE, TextToken, WidgetStyle},
};

pub fn visible(show: bool) -> Display {
    if show { Display::Flex } else { Display::None }
}

pub fn column() -> Node {
    Node {
        flex_direction: FlexDirection::Column,
        row_gap: px(GAP),
        ..default()
    }
}

pub fn horizontal() -> Node {
    Node {
        column_gap: px(GAP),
        row_gap: px(GAP),
        align_items: AlignItems::Center,
        ..default()
    }
}

pub fn frame() -> Node {
    Node {
        column_gap: px(GAP),
        row_gap: px(GAP),
        padding: UiRect::axes(px(GAP), px(4)),
        border: UiRect::all(px(1)),
        border_radius: BorderRadius::all(px(RADIUS)),
        ..default()
    }
}

pub fn button(world: &mut World, parent: Entity, active: bool, disabled: bool) -> Entity {
    let e = world
        .spawn((
            ChildOf(parent),
            bevy::ui_widgets::Button,
            TabIndex(0),
            Node {
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                min_height: px(26),
                flex_shrink: 0.,
                ..frame()
            },
            WidgetStyle::chip(active),
        ))
        .id();
    set_disabled(world, e, disabled);
    e
}

pub fn set_disabled(world: &mut World, entity: Entity, disabled: bool) {
    if disabled {
        world.entity_mut(entity).insert(InteractionDisabled);
    } else {
        world.entity_mut(entity).remove::<InteractionDisabled>();
    }
}

pub fn is_within(world: &World, mut node: Entity, ancestor: Entity) -> bool {
    while node != ancestor {
        let Some(parent) = world.get::<ChildOf>(node) else {
            return false;
        };
        node = parent.parent();
    }
    true
}

pub fn font_from(world: &World, path: &'static str, size: f32) -> TextFont {
    let font = world
        .get_resource::<AssetServer>()
        .map(|assets| FontSource::Handle(assets.load(path)))
        .unwrap_or_default();
    TextFont {
        font,
        font_size: FontSize::Px(size),
        ..default()
    }
}

pub fn widget_font(world: &World, mono: bool, size: f32) -> TextFont {
    font_from(world, if mono { fonts::MONO } else { fonts::REGULAR }, size)
}

pub fn label(world: &mut World, parent: Entity, text: &str, ink: TextToken) -> Entity {
    let font = widget_font(world, false, BODY_SIZE);
    world
        .spawn((
            ChildOf(parent),
            Text::new(text),
            font,
            WidgetStyle::ink(ink),
            Pickable::IGNORE,
        ))
        .id()
}

pub fn glyph(world: &mut World, parent: Entity, icon: Icon, ink: TextToken) -> Entity {
    let font = font_from(world, PETALS_LUCIDE_FONT, TITLE_SIZE);
    world
        .spawn((
            ChildOf(parent),
            Text::new(String::from(icon.unicode())),
            font,
            LucideIconGlyph,
            WidgetStyle::ink(ink),
            Pickable::IGNORE,
        ))
        .id()
}
