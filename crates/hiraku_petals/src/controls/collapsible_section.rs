//! Collapsible accordion section with chevron header and reactive toggle event.

use bevy::{prelude::*, ui_widgets::Activate};

use super::helpers::{button, column, glyph, label, visible};
use crate::{icons::Icon, theme::TextToken};

/// State component on the root of a collapsible section.
#[derive(Component, Clone, Debug)]
pub struct CollapsibleSection {
    pub expanded: bool,
    pub section_id: String,
}

/// Marker component placed on the collapsible body container.
#[derive(Component)]
pub struct CollapsibleSectionBody;

/// Entity handles for a spawned collapsible section.
#[derive(Component, Clone, Copy)]
pub struct SectionParts {
    pub root: Entity,
    pub header: Entity,
    pub title: Entity,
    pub arrow: Entity,
    pub body: Entity,
}

/// Emitted on the section root whenever its header is activated.
#[derive(EntityEvent, Clone, Debug)]
pub struct SectionToggled {
    #[event_target]
    pub entity: Entity,
    pub expanded: bool,
}

/// Spawns a collapsible section under `parent` and wires its toggle observer.
pub fn spawn_collapsible_section(
    world: &mut World,
    parent: Entity,
    id: &str,
    title: &str,
    expanded: bool,
) -> SectionParts {
    let root = world
        .spawn((
            ChildOf(parent),
            column(),
            CollapsibleSection {
                expanded,
                section_id: id.into(),
            },
        ))
        .id();
    let header = button(world, root, false, false);
    let arrow = glyph(world, header, chevron(expanded), TextToken::Muted);
    let title = label(world, header, title, TextToken::Primary);
    let body = world
        .spawn((
            ChildOf(root),
            CollapsibleSectionBody,
            Node {
                display: visible(expanded),
                ..column()
            },
        ))
        .id();
    let parts = SectionParts {
        root,
        header,
        title,
        arrow,
        body,
    };
    world.entity_mut(root).insert(parts);
    world.entity_mut(header).observe(
        move |_: On<Activate>,
              mut sections: Query<&mut CollapsibleSection>,
              mut nodes: Query<&mut Node>,
              mut icons: Query<&mut Text>,
              mut commands: Commands| {
            let Ok(mut section) = sections.get_mut(root) else {
                return;
            };
            section.expanded = !section.expanded;
            let expanded = section.expanded;
            nodes.get_mut(body).unwrap().display = visible(expanded);
            icons.get_mut(arrow).unwrap().0 = chevron(expanded).unicode().into();
            commands.trigger(SectionToggled {
                entity: root,
                expanded,
            });
        },
    );
    parts
}

fn chevron(expanded: bool) -> Icon {
    if expanded {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    }
}
