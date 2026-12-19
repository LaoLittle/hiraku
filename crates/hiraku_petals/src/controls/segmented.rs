//! Segmented selection chips and quick-pick chip strips.

use bevy::{
    feathers::constants::fonts,
    input_focus::tab_navigation::TabIndex,
    prelude::*,
    text::{FontSize, FontSourceTemplate},
    ui::InteractionDisabled,
    ui_widgets::Activate,
};

use super::{
    badge::{PillBadgeSpec, spawn_pill_badge},
    helpers::{button, glyph, horizontal, label},
};
use crate::{
    icons::{Icon, LucideIconGlyph, PETALS_LUCIDE_FONT},
    theme::{BODY_SIZE, GAP, RADIUS, TITLE_SIZE, TextToken, WidgetStyle},
};

/// Declarative selectable chip button `SceneComponent` usable in `bsn!` via `@PetalsChip { ... }`.
#[derive(SceneComponent, Default, Clone, Reflect)]
#[scene(PetalsChipProps)]
#[reflect(Component, Clone, Default)]
pub struct PetalsChip;

/// Properties for [`PetalsChip`].
#[derive(Clone, Debug, Default)]
pub struct PetalsChipProps {
    pub label: String,
    pub icon: Option<Icon>,
    pub selected: bool,
    pub disabled: bool,
}

impl PetalsChip {
    /// Builds the declarative `Scene` for [`PetalsChip`].
    pub fn scene(props: PetalsChipProps) -> impl Scene {
        let ink = if props.disabled {
            TextToken::Muted
        } else {
            TextToken::Primary
        };
        let icon_display = if props.icon.is_some() {
            Display::Flex
        } else {
            Display::None
        };
        let glyph_str = props
            .icon
            .map(|ic| String::from(ic.unicode()))
            .unwrap_or_default();
        let label_text = props.label;

        bsn! {
            Node {
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                min_height: px(26),
                flex_shrink: 0.0,
                column_gap: px(GAP),
                row_gap: px(GAP),
                padding: UiRect::axes(px(GAP), px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(RADIUS)),
            }
            bevy::ui_widgets::Button
            TabIndex(0)
            WidgetStyle::chip(props.selected)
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
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(BODY_SIZE),
                }
                WidgetStyle::ink(ink)
                Pickable::IGNORE
            ]
        }
    }
}

/// Option descriptor for [`spawn_segmented_chips`].
#[derive(Clone, Debug, Default)]
pub struct SegmentOption {
    pub id: String,
    pub label: String,
    pub icon: Option<Icon>,
    pub disabled: bool,
}

/// Item descriptor for [`spawn_quick_pick_chips`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuickPickItem {
    pub value: String,
    pub label: String,
    pub badge: Option<String>,
}

/// Emitted on the segmented chip group when an option is selected.
#[derive(EntityEvent, Clone, Debug)]
pub struct SegmentSelected {
    #[event_target]
    pub entity: Entity,
    pub selected_id: String,
}

/// Emitted on the quick-pick chip group when an item is activated.
#[derive(EntityEvent, Clone, Debug)]
pub struct QuickPickActivated {
    #[event_target]
    pub entity: Entity,
    pub value: String,
}

/// Component placed on each option button inside a segmented chip group.
#[derive(Component)]
pub struct SegmentChip {
    pub group: Entity,
    pub id: String,
    pub selected: bool,
}

/// Programmatically updates the selected chip within a segmented group.
pub fn set_segment_selection(world: &mut World, group: Entity, selected: &str) {
    let children = world
        .get::<Children>(group)
        .map(|c| c.to_vec())
        .unwrap_or_default();
    for e in children {
        if let Some(mut chip) = world.get_mut::<SegmentChip>(e) {
            let on = chip.id == selected;
            chip.selected = on;
            world.entity_mut(e).insert(WidgetStyle::chip(on));
        }
    }
}

/// Spawns a wrapping strip of mutually exclusive segmented chips under `parent`.
pub fn spawn_segmented_chips(
    world: &mut World,
    parent: Entity,
    selected: &str,
    options: &[SegmentOption],
) -> Entity {
    let group = world
        .spawn((
            ChildOf(parent),
            Node {
                flex_wrap: FlexWrap::Wrap,
                ..horizontal()
            },
        ))
        .id();
    for option in options {
        let on = selected == option.id;
        let chip = button(world, group, on, option.disabled);
        world
            .entity_mut(chip)
            .insert(SegmentChip {
                group,
                id: option.id.clone(),
                selected: on,
            })
            .observe(on_segment);
        let ink = if option.disabled {
            TextToken::Muted
        } else {
            TextToken::Primary
        };
        if let Some(icon) = option.icon {
            glyph(world, chip, icon, ink);
        }
        label(world, chip, &option.label, ink);
    }
    group
}

fn on_segment(
    ev: On<Activate>,
    chips: Query<&SegmentChip, Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok(chip) = chips.get(ev.entity) {
        let entity = chip.group;
        let selected_id = chip.id.clone();
        commands.queue(move |world: &mut World| {
            set_segment_selection(world, entity, &selected_id);
            world.trigger(SegmentSelected {
                entity,
                selected_id,
            });
        });
    }
}

/// Spawns a wrapping strip of one-shot quick-pick chips under `parent`.
pub fn spawn_quick_pick_chips(
    world: &mut World,
    parent: Entity,
    items: &[QuickPickItem],
) -> Entity {
    let group = world
        .spawn((
            ChildOf(parent),
            Node {
                flex_wrap: FlexWrap::Wrap,
                ..horizontal()
            },
        ))
        .id();
    for item in items {
        let chip = button(world, group, false, false);
        label(world, chip, &item.label, TextToken::Primary);
        if let Some(badge) = &item.badge {
            spawn_pill_badge(
                world,
                chip,
                PillBadgeSpec {
                    label: badge.clone(),
                    ..default()
                },
            );
        }
        let value = item.value.clone();
        world.entity_mut(chip).observe(
            move |ev: On<Activate>,
                  disabled: Query<&InteractionDisabled>,
                  mut commands: Commands| {
                if !disabled.contains(ev.entity) {
                    commands.trigger(QuickPickActivated {
                        entity: group,
                        value: value.clone(),
                    });
                }
            },
        );
    }
    group
}
