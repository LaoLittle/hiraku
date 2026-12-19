use super::*;
#[derive(Clone, Debug, Default)]
pub struct SectionCardSpec {
    pub title: String,
    pub icon: Option<Icon>,
    pub subtitle: Option<String>,
}
#[derive(Component, Clone, Copy, Debug)]
pub struct SectionCard {
    pub root: Entity,
    pub actions: Entity,
    pub body: Entity,
}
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
