use super::*;
use bevy::ui_widgets::Activate;

#[derive(Clone, Debug)]
pub enum ContextMenuItem {
    Action {
        id: String,
        label: String,
        shortcut: Option<String>,
        icon: Option<Icon>,
        disabled: bool,
        danger: bool,
    },
    Separator,
    Header(String),
}
#[derive(EntityEvent, Clone, Debug)]
pub struct ContextMenuActionSelected {
    #[event_target]
    pub entity: Entity,
    pub action_id: String,
}

pub fn spawn_context_menu(
    world: &mut World,
    anchor: Entity,
    position: Vec2,
    items: Vec<ContextMenuItem>,
) -> Overlay {
    let (camera, viewport) = overlay_viewport(world, anchor);
    let height = 16.
        + items
            .iter()
            .map(|item| match item {
                ContextMenuItem::Action { .. } => 36.,
                ContextMenuItem::Separator => 7.,
                ContextMenuItem::Header(_) => 24.,
            })
            .sum::<f32>();
    let overlay = overlay::spawn_panel(
        world,
        anchor,
        camera,
        clamp_overlay(position, Vec2::new(240., height), viewport),
    );
    let entity = overlay.root;
    let body = spawn_vertical_scroll_area(world, overlay.panel);
    for item in items {
        match item {
            ContextMenuItem::Separator => {
                world.spawn((
                    ChildOf(body),
                    Node {
                        height: px(1),
                        flex_shrink: 0.,
                        ..default()
                    },
                    WidgetStyle {
                        surface: Some(SurfaceToken::Hover),
                        ..default()
                    },
                ));
            }
            ContextMenuItem::Header(title) => {
                label(world, body, &title, TextToken::Muted);
            }
            ContextMenuItem::Action {
                id,
                label: title,
                shortcut,
                icon,
                disabled,
                danger,
            } => {
                let action = button(world, body, false, disabled);
                let ink = if disabled {
                    TextToken::Muted
                } else if danger {
                    TextToken::Error
                } else {
                    TextToken::Primary
                };
                if let Some(icon) = icon {
                    glyph(world, action, icon, ink);
                }
                let caption = label(world, action, &title, ink);
                world.get_mut::<Node>(caption).unwrap().flex_grow = 1.;
                if let Some(key) = shortcut {
                    label(world, action, &key, TextToken::Muted);
                }
                if !disabled {
                    world.entity_mut(action).observe(
                        move |_: On<Activate>, mut commands: Commands| {
                            commands.trigger(ContextMenuActionSelected {
                                entity,
                                action_id: id.clone(),
                            });
                            commands.queue(move |world: &mut World| {
                                dismiss_overlay(world, entity, OverlayDismissReason::SelectionMade)
                            });
                        },
                    );
                }
            }
        }
    }
    overlay
}
