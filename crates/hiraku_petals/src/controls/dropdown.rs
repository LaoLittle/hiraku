//! Searchable anchored dropdown overlay with automatic filtering above a threshold.

use bevy::{
    input_focus::{FocusCause, InputFocus},
    prelude::*,
    ui::InteractionDisabled,
    ui_widgets::Activate,
};

use super::{
    badge::{PillBadgeSpec, spawn_pill_badge},
    helpers::{button, column, label, visible},
    overlay::{Overlay, OverlayDismissReason, dismiss_overlay},
    popover::{PopoverPlacement, spawn_anchored_popover},
    scroll_container::{BoundaryPolicy, ScrollAxis, ScrollContainer, ScrollExtent},
    text_field::{TextFieldCommitted, spawn_text_field},
};
use crate::theme::TextToken;

/// Minimum option count at which a dropdown automatically displays a live filter input.
pub const DROPDOWN_FILTER_THRESHOLD: usize = 8;

/// Option descriptor for [`spawn_dropdown_overlay`].
#[derive(Clone, Debug, Default)]
pub struct DropdownOption {
    pub id: String,
    pub label: String,
    pub subtitle: Option<String>,
    pub group: Option<String>,
    pub badge: Option<String>,
    pub disabled: bool,
}

/// Layout and option configuration for [`spawn_dropdown_overlay`].
#[derive(Clone, Debug)]
pub struct DropdownSpec {
    pub options: Vec<DropdownOption>,
    pub selected: Option<String>,
    pub width: f32,
    pub max_height: f32,
}

impl Default for DropdownSpec {
    fn default() -> Self {
        Self {
            options: vec![],
            selected: None,
            width: 260.,
            max_height: 320.,
        }
    }
}

/// Emitted on the overlay root when a dropdown option is selected.
#[derive(EntityEvent, Clone, Debug)]
pub struct DropdownSelected {
    #[event_target]
    pub entity: Entity,
    pub option_id: String,
}

/// Component placed on each option row inside a dropdown overlay.
#[derive(Component)]
pub struct DropdownRow {
    pub overlay: Entity,
    pub id: String,
    search: String,
}

/// Handles for a spawned dropdown overlay.
#[derive(Component, Clone, Copy)]
pub struct Dropdown {
    pub root: Entity,
    pub filter: Option<Entity>,
    pub viewport: Entity,
}

/// Spawns an anchored dropdown overlay under the resolved viewport for `anchor`.
pub fn spawn_dropdown_overlay(world: &mut World, anchor: Entity, spec: DropdownSpec) -> Dropdown {
    let searchable = spec.options.len() >= DROPDOWN_FILTER_THRESHOLD;
    let height = 20.
        + spec
            .options
            .iter()
            .map(|o| if o.subtitle.is_some() { 56. } else { 36. })
            .sum::<f32>()
        + if searchable { 38. } else { 0. };
    let Overlay { root, panel, .. } = spawn_anchored_popover(
        world,
        anchor,
        Vec2::new(spec.width, height.min(spec.max_height)),
        PopoverPlacement::BottomStart,
        4.,
    );
    let filter = searchable.then(|| {
        let field = spawn_text_field(world, panel, "", "Filter…", false);
        world.get_mut::<Node>(field).unwrap().flex_grow = 0.;
        world.entity_mut(field).observe(
            move |ev: On<TextFieldCommitted>,
                  mut rows: Query<(&DropdownRow, &mut Node)>,
                  mut positions: Query<(&Dropdown, &mut ScrollPosition)>| {
                let needle = ev.value.trim().to_lowercase();
                for (row, mut node) in &mut rows {
                    if row.overlay == root {
                        node.display = visible(row.search.contains(&needle));
                    }
                }
                for (dropdown, mut position) in &mut positions {
                    if dropdown.root == root {
                        position.0 = Vec2::ZERO;
                    }
                }
            },
        );
        if let Some(mut focus) = world.get_resource_mut::<InputFocus>() {
            focus.set(field, FocusCause::Navigated);
        }
        field
    });
    let dropdown = Dropdown {
        root,
        filter,
        viewport: world
            .spawn((
                ChildOf(panel),
                Node {
                    overflow: Overflow::scroll_y(),
                    min_height: px(0),
                    flex_grow: 1.,
                    ..column()
                },
                ScrollContainer {
                    axis: ScrollAxis::Vertical,
                    boundary: BoundaryPolicy::Contain,
                    extent: ScrollExtent::Computed,
                },
            ))
            .id(),
    };
    world.entity_mut(dropdown.viewport).insert(dropdown);
    for o in spec.options {
        let row = button(
            world,
            dropdown.viewport,
            spec.selected.as_ref() == Some(&o.id),
            o.disabled,
        );
        let search = [
            o.id.as_str(),
            &o.label,
            o.subtitle.as_deref().unwrap_or_default(),
            o.group.as_deref().unwrap_or_default(),
        ]
        .join("\n")
        .to_lowercase();
        world
            .entity_mut(row)
            .insert(DropdownRow {
                overlay: root,
                id: o.id,
                search,
            })
            .observe(select);
        let body = world
            .spawn((
                ChildOf(row),
                Node {
                    flex_grow: 1.,
                    ..column()
                },
            ))
            .id();
        label(
            world,
            body,
            &o.label,
            if o.disabled {
                TextToken::Muted
            } else {
                TextToken::Primary
            },
        );
        if let Some(sub) = o.subtitle {
            label(world, body, &sub, TextToken::Muted);
        }
        if let Some(badge) = o.badge {
            spawn_pill_badge(
                world,
                row,
                PillBadgeSpec {
                    label: badge,
                    ..default()
                },
            );
        }
    }
    dropdown
}

fn select(
    ev: On<Activate>,
    rows: Query<&DropdownRow, Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok(row) = rows.get(ev.entity) {
        let entity = row.overlay;
        commands.trigger(DropdownSelected {
            entity,
            option_id: row.id.clone(),
        });
        commands.queue(move |world: &mut World| {
            dismiss_overlay(world, entity, OverlayDismissReason::SelectionMade)
        });
    }
}
