use super::*;
use bevy::ui_widgets::Activate;
#[derive(Clone, Debug, Default)]
pub struct SegmentOption {
    pub id: String,
    pub label: String,
    pub icon: Option<Icon>,
    pub disabled: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuickPickItem {
    pub value: String,
    pub label: String,
    pub badge: Option<String>,
}
#[derive(EntityEvent, Clone, Debug)]
pub struct SegmentSelected {
    #[event_target]
    pub entity: Entity,
    pub selected_id: String,
}
#[derive(EntityEvent, Clone, Debug)]
pub struct QuickPickActivated {
    #[event_target]
    pub entity: Entity,
    pub value: String,
}

#[derive(Component)]
pub struct SegmentChip {
    pub group: Entity,
    pub id: String,
    pub selected: bool,
}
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
