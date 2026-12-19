use super::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeSeverity {
    Info,
    Tip,
    Warning,
    Error,
}
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct InlineNoticeSpec {
    pub severity: NoticeSeverity,
    pub title: Option<String>,
    pub message: String,
}
pub fn spawn_inline_notice(world: &mut World, parent: Entity, spec: InlineNoticeSpec) -> Entity {
    let (surface, border, ink, icon) = match spec.severity {
        NoticeSeverity::Info => (
            SurfaceToken::Notice,
            BorderToken::Notice,
            TextToken::Accent,
            Icon::Info,
        ),
        NoticeSeverity::Tip => (
            SurfaceToken::Tip,
            BorderToken::Tip,
            TextToken::Success,
            Icon::Lightbulb,
        ),
        NoticeSeverity::Warning => (
            SurfaceToken::Warning,
            BorderToken::Warning,
            TextToken::Warning,
            Icon::TriangleAlert,
        ),
        NoticeSeverity::Error => (
            SurfaceToken::Error,
            BorderToken::Error,
            TextToken::Error,
            Icon::CircleAlert,
        ),
    };
    let root = world
        .spawn((
            ChildOf(parent),
            Node {
                align_items: AlignItems::Center,
                ..frame()
            },
            WidgetStyle::frame(surface, border),
        ))
        .id();
    glyph(world, root, icon, ink);
    let body = world.spawn((ChildOf(root), column())).id();
    if let Some(title) = &spec.title {
        label(world, body, title, ink);
    }
    label(world, body, &spec.message, TextToken::Primary);
    world.entity_mut(root).insert(spec);
    root
}
