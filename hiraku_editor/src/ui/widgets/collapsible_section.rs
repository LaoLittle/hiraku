use super::*;
use bevy::ui_widgets::Activate;

#[derive(Component, Clone, Debug)]
pub struct CollapsibleSection {
    pub expanded: bool,
    pub section_id: String,
}
#[derive(Component)]
pub struct CollapsibleSectionBody;
#[derive(Component, Clone, Copy)]
pub struct SectionParts {
    pub root: Entity,
    pub header: Entity,
    pub title: Entity,
    pub arrow: Entity,
    pub body: Entity,
}
#[derive(EntityEvent, Clone, Debug)]
pub struct SectionToggled {
    #[event_target]
    pub entity: Entity,
    pub expanded: bool,
}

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
