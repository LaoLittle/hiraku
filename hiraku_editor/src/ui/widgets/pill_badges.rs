use super::*;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PillTone {
    #[default]
    Neutral,
    Accent,
    Success,
    Warning,
    Error,
    Muted,
}
#[derive(Clone, Debug, Default)]
pub struct PillBadgeSpec {
    pub label: String,
    pub icon: Option<Icon>,
    pub tone: PillTone,
    pub mono: bool,
}
pub fn spawn_pill_badge(world: &mut World, parent: Entity, spec: PillBadgeSpec) -> Entity {
    let ink = match spec.tone {
        PillTone::Neutral => TextToken::Primary,
        PillTone::Accent => TextToken::Accent,
        PillTone::Success => TextToken::Success,
        PillTone::Warning => TextToken::Warning,
        PillTone::Error => TextToken::Error,
        PillTone::Muted => TextToken::Muted,
    };
    let root = world
        .spawn((
            ChildOf(parent),
            Node {
                border_radius: BorderRadius::all(px(16)),
                padding: UiRect::axes(px(7), px(2)),
                align_items: AlignItems::Center,
                ..frame()
            },
            WidgetStyle::frame(SurfaceToken::Pill, BorderToken::Pill),
        ))
        .id();
    if let Some(icon) = spec.icon {
        glyph(world, root, icon, ink);
    }
    let text = label(world, root, &spec.label, ink);
    let font = widget_font(world, spec.mono, SMALL_SIZE);
    world.entity_mut(text).insert(font);
    root
}
