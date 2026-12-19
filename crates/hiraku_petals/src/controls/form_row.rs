//! Labeled form row with optional description, trailing slot, and validation badge.

use bevy::prelude::*;

use super::helpers::{column, frame, horizontal, label, visible};
use crate::theme::{BorderToken, SurfaceToken, TextToken, WidgetStyle};

/// Validation state displayed by a [`FormRow`].
#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
pub enum ValidationState {
    #[default]
    Valid,
    Incomplete,
    Warning(String),
    Error(String),
}

/// Axis arrangement for a [`FormRow`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FormRowLayout {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Component)]
pub struct FormRowLabel;

#[derive(Component)]
pub struct FormRowControlSlot;

#[derive(Component)]
pub struct FormRowValidationBadge;

/// Entity handles for a spawned form row.
#[derive(Component, Clone, Copy, Debug)]
pub struct FormRow {
    pub root: Entity,
    pub label: Entity,
    pub control: Entity,
    pub description: Entity,
    pub trailing: Option<Entity>,
    pub badge: Entity,
}

/// Spawns a form row with label, control slot, optional description/trailing slot, and validation badge.
pub fn spawn_form_row(
    world: &mut World,
    parent: Entity,
    title: &str,
    layout: FormRowLayout,
    description: Option<&str>,
    trailing: bool,
    validation: &ValidationState,
) -> FormRow {
    let root = world
        .spawn((
            ChildOf(parent),
            Node {
                flex_direction: FlexDirection::Column,
                ..frame()
            },
            WidgetStyle::frame(SurfaceToken::Row, BorderToken::Row),
        ))
        .id();
    let main = world
        .spawn((
            ChildOf(root),
            if layout == FormRowLayout::Horizontal {
                horizontal()
            } else {
                column()
            },
        ))
        .id();
    let name = label(world, main, title, TextToken::Primary);
    world.entity_mut(name).insert(FormRowLabel);
    let control = world
        .spawn((
            ChildOf(main),
            FormRowControlSlot,
            Node {
                flex_grow: 1.,
                min_width: px(0),
                flex_wrap: FlexWrap::Wrap,
                ..horizontal()
            },
        ))
        .id();
    let trailing = trailing.then(|| world.spawn((ChildOf(main), horizontal())).id());
    let description = label(
        world,
        root,
        description.unwrap_or_default(),
        TextToken::Muted,
    );
    let badge = label(world, root, "", TextToken::Warning);
    world.entity_mut(badge).insert(FormRowValidationBadge);
    let row = FormRow {
        root,
        label: name,
        control,
        description,
        trailing,
        badge,
    };
    world.entity_mut(root).insert(row);
    update_validation(world, row, validation);
    row
}

/// Updates the validation border, badge text/color, and description visibility for `row`.
pub fn update_validation(world: &mut World, row: FormRow, validation: &ValidationState) {
    let (border, ink, message) = match validation {
        ValidationState::Valid => (BorderToken::Row, TextToken::Muted, ""),
        ValidationState::Incomplete => (BorderToken::Warning, TextToken::Warning, "…"),
        ValidationState::Warning(s) => (BorderToken::Warning, TextToken::Warning, s.as_str()),
        ValidationState::Error(s) => (BorderToken::Error, TextToken::Error, s.as_str()),
    };
    world.entity_mut(row.root).insert((
        validation.clone(),
        WidgetStyle::frame(SurfaceToken::Row, border),
    ));
    world
        .entity_mut(row.badge)
        .insert((Text::new(message), WidgetStyle::ink(ink)));
    world.get_mut::<Node>(row.badge).unwrap().display = visible(!message.is_empty());
    let shown = !world.get::<Text>(row.description).unwrap().is_empty();
    world.get_mut::<Node>(row.description).unwrap().display = visible(shown);
}
