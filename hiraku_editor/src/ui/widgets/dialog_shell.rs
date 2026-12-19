use super::*;
use crate::{
    automation::HeadlessRenderTarget,
    ui::multi_window::{DetachablePanel, MultiWindowManager, dialog_backdrop_display},
};
use bevy::{picking::events::PointerClick, ui_widgets::Activate};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogHost {
    InWindow,
    Detachable(DetachablePanel),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogCloseReason {
    BackdropClick,
    CloseButton,
    EscapeKey,
    Programmatic,
}
#[derive(EntityEvent, Clone, Copy, Debug, PartialEq, Eq)]
pub struct DialogCloseRequested {
    #[event_target]
    pub entity: Entity,
    pub reason: DialogCloseReason,
}
#[derive(Component, Clone, Copy, Debug)]
pub struct DialogShell {
    pub host: DialogHost,
    pub open: bool,
    pub close_on_backdrop: bool,
    pub close_on_escape: bool,
}
impl Default for DialogShell {
    fn default() -> Self {
        Self {
            host: DialogHost::InWindow,
            open: true,
            close_on_backdrop: true,
            close_on_escape: true,
        }
    }
}

pub fn spawn_dialog_shell(
    world: &mut World,
    parent: Entity,
    shell: DialogShell,
    title: &str,
) -> SectionCard {
    let root = world
        .spawn((
            ChildOf(parent),
            shell,
            ZIndex(120),
            Node {
                display: Display::None,
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            WidgetStyle {
                surface: Some(SurfaceToken::Backdrop),
                ..default()
            },
        ))
        .observe(backdrop)
        .id();
    let card = spawn_section_card(
        world,
        root,
        SectionCardSpec {
            title: title.into(),
            ..default()
        },
    );
    world.entity_mut(card.root).insert(WidgetStyle::dialog());
    let close = button(world, card.actions, false, false);
    glyph(world, close, Icon::X, TextToken::Primary);
    world
        .entity_mut(close)
        .observe(move |_: On<Activate>, mut commands: Commands| {
            commands.trigger(DialogCloseRequested {
                entity: root,
                reason: DialogCloseReason::CloseButton,
            })
        });
    SectionCard { root, ..card }
}
fn backdrop(mut ev: On<PointerClick>, dialogs: Query<&DialogShell>, mut commands: Commands) {
    ev.propagate(false);
    if ev.original_event_target() == ev.entity
        && dialogs
            .get(ev.entity)
            .is_ok_and(|s| s.open && s.close_on_backdrop)
    {
        commands.trigger(DialogCloseRequested {
            entity: ev.entity,
            reason: DialogCloseReason::BackdropClick,
        });
    }
}

pub fn sync_dialog_shells(
    mut shells: Query<(&DialogShell, &mut Node)>,
    multi: Option<Res<MultiWindowManager>>,
    headless: Option<Res<HeadlessRenderTarget>>,
) {
    for (shell, mut node) in &mut shells {
        let display = match shell.host {
            DialogHost::InWindow => visible(shell.open),
            DialogHost::Detachable(panel) => {
                dialog_backdrop_display(shell.open, panel, multi.as_deref(), headless.is_some())
            }
        };
        if node.display != display {
            node.display = display;
        }
    }
}
pub(super) fn escape_dialogs(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    stack: Res<OverlayStack>,
    dialogs: Query<(Entity, &DialogShell, Option<&ZIndex>)>,
    mut order: Local<Vec<Entity>>,
    mut commands: Commands,
) {
    order.retain(|e| dialogs.get(*e).is_ok_and(|(_, s, _)| s.open));
    for (entity, shell, _) in &dialogs {
        if shell.open && !order.contains(&entity) {
            order.push(entity);
        }
    }
    if !stack.escaped_this_frame
        && keys.is_some_and(|k| k.just_pressed(KeyCode::Escape))
        && let Some((entity, _, _)) = order
            .iter()
            .filter_map(|e| dialogs.get(*e).ok())
            .filter(|(_, s, _)| s.close_on_escape)
            .max_by_key(|(_, _, z)| z.map_or(0, |z| z.0))
    {
        commands.trigger(DialogCloseRequested {
            entity,
            reason: DialogCloseReason::EscapeKey,
        });
    }
}
