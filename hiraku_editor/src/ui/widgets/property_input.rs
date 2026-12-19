use super::value_controls::{Action, Part, TextRole, parts};
use super::*;
use bevy::{
    input_focus::InputFocus,
    picking::cursor::EntityCursor,
    text::{EditableText, TextReadWriteMode},
    ui_widgets::Activate,
    window::SystemCursorIcon,
};
use std::collections::HashMap;

pub(super) struct MountedInput {
    pub entity: Entity,
    options: Vec<SegmentOption>,
}
#[derive(Component)]
struct Choices(HashMap<String, PropertyEdit>);

fn emit<K: PropertyKey>(
    commands: &mut Commands,
    b: &PropertyBinding<K>,
    source_control: Entity,
    edit: PropertyEdit,
) {
    commands.trigger(PropertyEdited {
        entity: b.form_root,
        form_generation: b.form_generation,
        key: b.key.clone(),
        source_control,
        edit,
    });
}
fn text_edit<K: PropertyKey>(
    ev: On<TextFieldCommitted>,
    bindings: Query<(&PropertyBinding<K>, &TextRole), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok((b, role)) = bindings.get(ev.entity) {
        emit(&mut commands, b, ev.entity, role.edit(ev.value.clone()));
    }
}
fn activate<K: PropertyKey>(
    ev: On<Activate>,
    bindings: Query<(&PropertyBinding<K>, &Action), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok((b, action)) = bindings.get(ev.entity) {
        match action {
            Action::Edit(edit) => emit(&mut commands, b, ev.entity, edit.clone()),
            Action::Picker(kind, current) => commands.trigger(PropertyPickerRequested {
                entity: b.form_root,
                anchor: ev.entity,
                key: b.key.clone(),
                kind: kind.clone(),
                current: current.clone(),
            }),
        }
    }
}
fn select<K: PropertyKey>(
    ev: On<SegmentSelected>,
    bindings: Query<(&PropertyBinding<K>, &Choices)>,
    mut commands: Commands,
) {
    if let Ok((b, choices)) = bindings.get(ev.entity)
        && let Some(edit) = choices.0.get(&ev.selected_id)
    {
        emit(&mut commands, b, ev.entity, edit.clone());
    }
}
pub(super) fn quick_pick<K: PropertyKey>(
    ev: On<QuickPickActivated>,
    bindings: Query<&PropertyBinding<K>>,
    mut commands: Commands,
) {
    if let Ok(b) = bindings.get(ev.entity) {
        emit(
            &mut commands,
            b,
            ev.entity,
            PropertyEdit::QuickPick(ev.value.clone()),
        );
    }
}

fn options_match(a: &[SegmentOption], b: &[SegmentOption]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            a.id == b.id
                && a.label == b.label
                && a.icon.map(|i| i.unicode()) == b.icon.map(|i| i.unicode())
        })
}
pub(super) fn reconcile_inputs<K: PropertyKey>(
    world: &mut World,
    parent: Entity,
    control: &PropertyControl,
    state: &PropertyState,
    binding: &PropertyBinding<K>,
    mounted: &mut Vec<MountedInput>,
) {
    let mut plan = vec![];
    parts(control, &mut plan);
    let disabled = !state.enabled || state.read_only;
    let mut next = vec![];
    for (index, part) in plan.into_iter().enumerate() {
        let old = mounted.get(index);
        let existing = old.map(|i| i.entity);
        let mut choices = vec![];
        let entity = match part {
            Part::Input {
                role,
                value,
                mono,
                hint,
                lines,
                completion,
                number,
            } => {
                let e = existing.unwrap_or_else(|| {
                    let e = text_field::spawn_input(world, parent, &value, &hint, mono, lines);
                    world.entity_mut(e).observe(text_edit::<K>);
                    e
                });
                let placeholder = world.get::<TextField>(e).unwrap().placeholder;
                world.get_mut::<Text>(placeholder).unwrap().0 = hint;
                let focused =
                    world.get_resource::<InputFocus>().and_then(InputFocus::get) == Some(e);
                if !focused && existing.is_some() {
                    let mut entity = world.entity_mut(e);
                    let (mut editable, mut sync) = entity
                        .get_components_mut::<(&mut EditableText, &mut FieldSync)>()
                        .unwrap();
                    editable.visible_lines = Some(lines.unwrap_or(1).max(1) as f32);
                    seed_text_field(&mut editable, &mut sync, value.clone());
                }
                let mode = if !state.enabled {
                    TextReadWriteMode::Static
                } else if state.read_only {
                    TextReadWriteMode::ReadOnly
                } else {
                    TextReadWriteMode::Editable
                };
                let font = widget_font(world, mono, BODY_SIZE);
                let ink = if disabled {
                    TextToken::Muted
                } else {
                    TextToken::Primary
                };
                world.entity_mut(e).insert((
                    role,
                    mode,
                    font,
                    WidgetStyle {
                        text: Some(ink),
                        ..WidgetStyle::input_field(!value.is_empty() && !state.pinned_unset)
                    },
                ));
                if let Some(ctx) = completion {
                    world.entity_mut(e).insert(ctx);
                } else {
                    world.entity_mut(e).remove::<AutocompleteContext>();
                }
                if let Some(number) = number {
                    world.entity_mut(e).insert(number);
                }
                set_disabled(world, e, disabled);
                e
            }
            Part::Button {
                caption,
                active,
                action,
                pill,
            } => {
                let e = existing.unwrap_or_else(|| {
                    let e = button(world, parent, active, disabled);
                    label(world, e, "", TextToken::Primary);
                    world.entity_mut(e).observe(activate::<K>);
                    e
                });
                let text = world.get::<Children>(e).unwrap()[0];
                world.get_mut::<Text>(text).unwrap().0 = caption;
                world.get_mut::<Node>(e).unwrap().border_radius =
                    BorderRadius::all(px(if pill { 16. } else { RADIUS }));
                world
                    .entity_mut(e)
                    .insert((action, WidgetStyle::chip(active)));
                set_disabled(world, e, disabled);
                e
            }
            Part::Switch { checked, action } => {
                let e = existing.unwrap_or_else(|| {
                    let track = world
                        .spawn((
                            ChildOf(parent),
                            bevy::ui_widgets::Button,
                            TabIndex(0),
                            EntityCursor::System(SystemCursorIcon::Pointer),
                            Node {
                                width: px(36),
                                height: px(20),
                                margin: UiRect::left(Val::Auto),
                                flex_shrink: 0.,
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(10)),
                                ..default()
                            },
                            WidgetStyle::frame(SurfaceToken::SwitchOff, BorderToken::Chip),
                        ))
                        .id();
                    world.spawn((
                        ChildOf(track),
                        Node {
                            position_type: PositionType::Absolute,
                            top: px(2),
                            left: px(2),
                            width: px(14),
                            height: px(14),
                            border_radius: BorderRadius::all(px(7)),
                            ..default()
                        },
                        WidgetStyle {
                            surface: Some(SurfaceToken::SwitchKnobOff),
                            ..default()
                        },
                        Pickable::IGNORE,
                    ));
                    world.entity_mut(track).observe(activate::<K>);
                    track
                });
                let knob = world.get::<Children>(e).unwrap()[0];
                world.get_mut::<Node>(knob).unwrap().left = px(if checked { 18. } else { 2. });
                world.entity_mut(knob).insert(WidgetStyle {
                    surface: Some(if checked {
                        SurfaceToken::SwitchKnobOn
                    } else {
                        SurfaceToken::SwitchKnobOff
                    }),
                    ..default()
                });
                world.entity_mut(e).insert((
                    action,
                    WidgetStyle::frame(
                        if checked {
                            SurfaceToken::SwitchOn
                        } else {
                            SurfaceToken::SwitchOff
                        },
                        if checked {
                            BorderToken::SwitchOn
                        } else {
                            BorderToken::Chip
                        },
                    ),
                ));
                set_disabled(world, e, disabled);
                e
            }
            Part::Checkbox { checked, action } => {
                let e = existing.unwrap_or_else(|| {
                    let box_ent = world
                        .spawn((
                            ChildOf(parent),
                            bevy::ui_widgets::Button,
                            TabIndex(0),
                            EntityCursor::System(SystemCursorIcon::Pointer),
                            Node {
                                width: px(16),
                                height: px(16),
                                align_items: AlignItems::Center,
                                justify_content: JustifyContent::Center,
                                flex_shrink: 0.,
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(4)),
                                ..default()
                            },
                            WidgetStyle::frame(SurfaceToken::SwitchOff, BorderToken::Chip),
                        ))
                        .id();
                    let icon_font = font_from(world, crate::icons::LUCIDE_FONT, 11.0);
                    world.spawn((
                        ChildOf(box_ent),
                        Text::new(String::from(crate::icons::Icon::Check.unicode())),
                        icon_font,
                        TextColor(Color::WHITE),
                        crate::icons::LucideIconGlyph,
                        crate::theme::ThemeLockedColor,
                        Pickable::IGNORE,
                    ));
                    world.entity_mut(box_ent).observe(activate::<K>);
                    box_ent
                });
                let mark = world.get::<Children>(e).unwrap()[0];
                world.get_mut::<Node>(mark).unwrap().display = visible(checked);
                world.entity_mut(e).insert((
                    action,
                    WidgetStyle::frame(
                        if checked {
                            SurfaceToken::SwitchOn
                        } else {
                            SurfaceToken::SwitchOff
                        },
                        if checked {
                            BorderToken::SwitchOn
                        } else {
                            BorderToken::Chip
                        },
                    ),
                ));
                set_disabled(world, e, disabled);
                e
            }
            Part::Segments {
                selected,
                options,
                edits,
            } => {
                let group = if let Some(input) = old
                    && options_match(&input.options, &options)
                {
                    set_segment_selection(world, input.entity, &selected);
                    input.entity
                } else {
                    if let Some(e) = existing {
                        world.despawn(e);
                    }
                    let e = spawn_segmented_chips(world, parent, &selected, &options);
                    world.entity_mut(e).observe(select::<K>);
                    e
                };
                let children = world
                    .get::<Children>(group)
                    .map(|c| c.to_vec())
                    .unwrap_or_default();
                for (e, o) in children.into_iter().zip(&options) {
                    set_disabled(world, e, disabled || o.disabled);
                }
                world.entity_mut(group).insert(Choices(
                    options.iter().map(|o| o.id.clone()).zip(edits).collect(),
                ));
                choices = options;
                group
            }
            Part::Preview([r, g, b, a]) => {
                let e = existing.unwrap_or_else(|| {
                    world
                        .spawn((
                            ChildOf(parent),
                            Node {
                                width: px(24),
                                height: px(24),
                                ..default()
                            },
                            crate::theme::ThemeLockedColor,
                        ))
                        .id()
                });
                world
                    .entity_mut(e)
                    .insert(BackgroundColor(Color::srgba(r, g, b, a)));
                e
            }
            Part::Read(text, mono) => {
                let e = existing.unwrap_or_else(|| label(world, parent, "", TextToken::Muted));
                let font = widget_font(world, mono, BODY_SIZE);
                world.entity_mut(e).insert((Text::new(text), font));
                e
            }
        };
        world.entity_mut(entity).insert(binding.clone());
        next.push(MountedInput {
            entity,
            options: choices,
        });
    }
    let order: Vec<_> = next.iter().map(|i| i.entity).collect();
    if world
        .get::<Children>(parent)
        .is_some_and(|c| c.as_ref() != order.as_slice())
    {
        world.entity_mut(parent).replace_children(&order);
    }
    *mounted = next;
}
