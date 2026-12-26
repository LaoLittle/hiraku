use super::value_controls::{Action, ColorPreviewSpec, Part, ScalarPartSpec, TextRole, parts};
use super::*;
use bevy::ui::InteractionDisabled;
use bevy::{
    input_focus::InputFocus,
    text::{EditableText, TextReadWriteMode},
    ui::Checked,
    ui_widgets::{Activate, ValueChange},
};
use hiraku_petals::controls::{PetalsCheckbox, PetalsSwitch};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MountedKind {
    Text,
    Scalar,
    Button,
    Switch,
    Checkbox,
    Segments,
    Swatch,
    Read,
}

pub(super) struct MountedInput {
    pub entity: Entity,
    pub kind: MountedKind,
    options: Vec<SegmentOption>,
}
#[derive(Component)]
struct Choices(HashMap<String, PropertyEdit>);

#[derive(Component)]
struct ActiveColorPopoverBinding<K: Send + Sync + 'static> {
    swatch: Entity,
    binding: PropertyBinding<K>,
}

fn emit<K: PropertyKey>(
    commands: &mut Commands,
    b: &PropertyBinding<K>,
    source_control: Entity,
    edit: PropertyEdit,
    committed: bool,
) {
    commands.trigger(PropertyEdited {
        entity: b.form_root,
        form_generation: b.form_generation,
        key: b.key.clone(),
        source_control,
        edit,
        committed,
        cancelled: false,
    });
}
fn emit_cancelled<K: PropertyKey>(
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
        committed: false,
        cancelled: true,
    });
}
fn text_edit<K: PropertyKey>(
    ev: On<TextFieldCommitted>,
    bindings: Query<(&PropertyBinding<K>, &TextRole), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok((b, role)) = bindings.get(ev.entity) {
        emit(&mut commands, b, ev.entity, role.edit(ev.value.clone()), true);
    }
}
fn scalar_value_change<K: PropertyKey>(
    ev: On<ScalarValueChange>,
    bindings: Query<(&PropertyBinding<K>, &TextRole), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok((b, role)) = bindings.get(ev.entity) {
        emit(
            &mut commands,
            b,
            ev.entity,
            role.edit(ev.formatted.clone()),
            ev.committed,
        );
    }
}
fn scalar_draft_changed<K: PropertyKey>(
    ev: On<ScalarDraftChanged>,
    bindings: Query<(&PropertyBinding<K>, &TextRole), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if ev.validation != ValidationState::Valid {
        return;
    }
    if let Ok((b, role)) = bindings.get(ev.entity) {
        emit(
            &mut commands,
            b,
            ev.entity,
            role.edit(ev.text.clone()),
            false,
        );
    }
}
fn scalar_edit_cancelled<K: PropertyKey>(
    ev: On<ScalarEditCancelled>,
    bindings: Query<(&PropertyBinding<K>, &TextRole), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok((b, role)) = bindings.get(ev.entity) {
        emit_cancelled(
            &mut commands,
            b,
            ev.entity,
            role.edit(ev.restored_text.clone()),
        );
    }
}
fn color_swatch_activate<K: PropertyKey>(
    ev: On<Activate>,
    swatches: Query<(&PropertyBinding<K>, &ColorPreviewSpec, &PetalsColorSwatchState), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    let swatch = ev.entity;
    let Ok((binding, spec, state)) = swatches.get(swatch) else {
        return;
    };
    let binding = binding.clone();
    let spec = spec.clone();
    let rgba = state.rgba;
    commands.queue(move |world: &mut World| {
        if world.get_entity(swatch).is_err() {
            return;
        }
        // Toggle: if a ColorPanelPopover is already open for this swatch, dismiss it;
        // if another ColorPanelPopover is open for a different swatch, replace it.
        let existing_popovers: Vec<(Entity, Entity)> = world
            .query::<(Entity, &ColorPanelPopover)>()
            .iter(world)
            .map(|(overlay_root, pop)| (overlay_root, pop.overlay.anchor))
            .collect();
        let mut closed_same_anchor = false;
        for (overlay_root, anchor) in existing_popovers {
            dismiss_overlay(world, overlay_root, OverlayDismissReason::Programmatic);
            if anchor == swatch {
                closed_same_anchor = true;
            }
        }
        if closed_same_anchor {
            return;
        }
        let latest_rgba = world
            .get::<PetalsColorSwatchState>(swatch)
            .map(|s| s.rgba)
            .unwrap_or(rgba);
        let latest_spec = world
            .get::<ColorPreviewSpec>(swatch)
            .cloned()
            .unwrap_or(spec);
        let latest_binding = world
            .get::<PropertyBinding<K>>(swatch)
            .cloned()
            .unwrap_or(binding);
        let popover = spawn_color_panel_popover(
            world,
            swatch,
            PetalsColorPanelProps {
                rgba: latest_rgba,
                has_alpha: latest_spec.has_alpha,
                is_byte_range: latest_spec.is_byte_range,
                locked_channels: latest_spec.locked_channels.clone(),
            },
        );
        world
            .entity_mut(popover.color_panel)
            .insert(ActiveColorPopoverBinding {
                swatch,
                binding: latest_binding,
            })
            .observe(color_panel_change::<K>)
            .observe(color_panel_cancelled::<K>);
    });
}
fn color_panel_change<K: PropertyKey>(
    ev: On<ColorPanelChange>,
    popovers: Query<&ActiveColorPopoverBinding<K>>,
    swatches: Query<&PropertyBinding<K>>,
    mut commands: Commands,
) {
    let Ok(link) = popovers.get(ev.entity) else {
        return;
    };
    let active_binding = swatches.get(link.swatch).unwrap_or(&link.binding);
    let edit = if ev.changed_mask == 0b1111 {
        PropertyEdit::RgbaPreset(ev.rgba)
    } else {
        PropertyEdit::RgbaMasked {
            rgba: ev.rgba,
            changed_mask: ev.changed_mask,
        }
    };
    emit(
        &mut commands,
        active_binding,
        link.swatch,
        edit,
        ev.committed,
    );
}
fn color_panel_cancelled<K: PropertyKey>(
    ev: On<ColorPanelCancelled>,
    popovers: Query<&ActiveColorPopoverBinding<K>>,
    swatches: Query<&PropertyBinding<K>>,
    mut commands: Commands,
) {
    let Ok(link) = popovers.get(ev.entity) else {
        return;
    };
    let active_binding = swatches.get(link.swatch).unwrap_or(&link.binding);
    emit_cancelled(
        &mut commands,
        active_binding,
        link.swatch,
        PropertyEdit::RgbaPreset(ev.restored_rgba),
    );
}
fn activate<K: PropertyKey>(
    ev: On<Activate>,
    bindings: Query<(&PropertyBinding<K>, &Action), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok((b, action)) = bindings.get(ev.entity) {
        match action {
            Action::Edit(edit) => emit(&mut commands, b, ev.entity, edit.clone(), true),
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
fn value_change_bool<K: PropertyKey>(
    ev: On<ValueChange<bool>>,
    bindings: Query<&PropertyBinding<K>, Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok(b) = bindings.get(ev.source) {
        emit(&mut commands, b, ev.source, PropertyEdit::Bool(ev.value), true);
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
        emit(&mut commands, b, ev.entity, edit.clone(), true);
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
            true,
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

pub(super) fn update_input_binding<K: PropertyKey>(
    world: &mut World,
    input: &MountedInput,
    binding: &PropertyBinding<K>,
) {
    world.entity_mut(input.entity).insert(binding.clone());
    if input.kind == MountedKind::Scalar
        && let Some(parts) = world.get::<PetalsScalarParts>(input.entity).copied()
    {
        world.entity_mut(parts.text_input).insert(binding.clone());
    }
}

pub(super) fn is_mounted_input_active(world: &World, input: &MountedInput) -> Option<Entity> {
    match input.kind {
        MountedKind::Scalar => {
            is_scalar_input_active(world, input.entity).then_some(input.entity)
        }
        MountedKind::Swatch => {
            let has_open_popover = world
                .get_resource::<OverlayStack>()
                .is_some_and(|stack| {
                    stack.entries.iter().any(|entry| {
                        world
                            .get::<Overlay>(entry.entity)
                            .is_some_and(|ov| ov.anchor == input.entity)
                    })
                });
            has_open_popover.then_some(input.entity)
        }
        _ => None,
    }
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
    let single_part = plan.len() == 1;
    let disabled = !state.enabled || state.read_only;
    let mut next = vec![];
    for (index, part) in plan.into_iter().enumerate() {
        let old = mounted.get(index);
        let expected_kind = match &part {
            Part::Input { .. } => MountedKind::Text,
            Part::Scalar(_) => MountedKind::Scalar,
            Part::Button { .. } => MountedKind::Button,
            Part::Switch { .. } => MountedKind::Switch,
            Part::Checkbox { .. } => MountedKind::Checkbox,
            Part::Segments { .. } => MountedKind::Segments,
            Part::Preview(_) => MountedKind::Swatch,
            Part::Read(_, _) => MountedKind::Read,
        };
        let existing = match old {
            Some(prev) if prev.kind == expected_kind => Some(prev.entity),
            Some(prev) => {
                if world.get_entity(prev.entity).is_ok() {
                    world.despawn(prev.entity);
                }
                None
            }
            None => None,
        };
        let mut choices = vec![];
        let entity = match part {
            Part::Input {
                role,
                value,
                mono,
                hint,
                lines,
                completion,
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
                world.entity_mut(e).remove::<NumberConstraints>();
                set_disabled(world, e, disabled);
                e
            }
            Part::Scalar(ScalarPartSpec {
                role,
                raw_text,
                constraints,
                prefix,
                prefix_accent,
                suffix,
                placeholder,
            }) => {
                let validation = if single_part && state.validation != ValidationState::Valid {
                    state.validation.clone()
                } else {
                    validate_number_raw(
                        &raw_text,
                        constraints.allow_float,
                        constraints.min,
                        constraints.max,
                    )
                };
                let mut props = PetalsScalarInputProps::new(raw_text.clone(), constraints.allow_float)
                    .with_range(constraints.min, constraints.max)
                    .with_step(constraints.step)
                    .with_placeholder(placeholder)
                    .with_validation(validation)
                    .with_disabled(disabled);
                props.assigned = !raw_text.trim().is_empty() && !state.pinned_unset;
                if let Some(p) = prefix {
                    props = props.with_prefix(p);
                }
                if let Some(accent) = prefix_accent {
                    props = props.with_axis_accent(accent);
                }
                if let Some(s) = suffix {
                    props = props.with_suffix(s);
                }

                let e = if let Some(e) = existing {
                    sync_scalar_input(world, e, &props);
                    e
                } else {
                    let scalar_parts = spawn_scalar_input(world, parent, props);
                    world
                        .entity_mut(scalar_parts.root)
                        .observe(scalar_value_change::<K>)
                        .observe(scalar_draft_changed::<K>)
                        .observe(scalar_edit_cancelled::<K>);
                    scalar_parts.root
                };
                world.entity_mut(e).insert((role, constraints));
                if let Some(parts) = world.get::<PetalsScalarParts>(e).copied() {
                    world
                        .entity_mut(parts.text_input)
                        .insert((constraints, binding.clone()));
                }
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
                    let switch = world
                        .spawn_scene(bsn! {
                            @PetalsSwitch
                        })
                        .expect("spawn PetalsSwitch")
                        .id();
                    world.entity_mut(switch).insert(ChildOf(parent));
                    world.get_mut::<Node>(switch).unwrap().margin = UiRect::left(Val::Auto);
                    world
                        .entity_mut(switch)
                        .observe(value_change_bool::<K>)
                        .observe(activate::<K>);
                    switch
                });
                if checked {
                    world.entity_mut(e).insert(Checked);
                } else {
                    world.entity_mut(e).remove::<Checked>();
                }
                world.entity_mut(e).insert(action);
                set_disabled(world, e, disabled);
                e
            }
            Part::Checkbox { checked, action } => {
                let e = existing.unwrap_or_else(|| {
                    let box_ent = world
                        .spawn_scene(bsn! {
                            @PetalsCheckbox
                        })
                        .expect("spawn PetalsCheckbox")
                        .id();
                    world.entity_mut(box_ent).insert(ChildOf(parent));
                    world
                        .entity_mut(box_ent)
                        .observe(value_change_bool::<K>)
                        .observe(activate::<K>);
                    box_ent
                });
                if checked {
                    world.entity_mut(e).insert(Checked);
                } else {
                    world.entity_mut(e).remove::<Checked>();
                }
                world.entity_mut(e).insert(action);
                set_disabled(world, e, disabled);
                e
            }
            Part::Segments {
                selected,
                options,
                edits,
            } => {
                let group = if let Some(input) = old
                    && input.kind == MountedKind::Segments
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
            Part::Preview(spec) => {
                let e = if let Some(e) = existing {
                    sync_color_swatch(world, e, spec.rgba, spec.has_alpha, false, disabled);
                    e
                } else {
                    let swatch_parts = spawn_color_swatch(
                        world,
                        parent,
                        PetalsColorSwatchProps {
                            rgba: spec.rgba,
                            has_alpha: spec.has_alpha,
                            show_hex: false,
                            swatch_width: 22.0,
                            swatch_height: 20.0,
                            disabled,
                            has_driven_channel: spec.has_driven_channel,
                        },
                    );
                    world
                        .entity_mut(swatch_parts.root)
                        .observe(color_swatch_activate::<K>);
                    swatch_parts.root
                };
                let spec_rgba = spec.rgba;
                let spec_has_alpha = spec.has_alpha;
                world.entity_mut(e).insert(spec);
                // Keep any open ColorPanelPopover anchored to this swatch synced when external
                // edits (Quick Pick presets, inline channel edits, or Undo/Redo) change the color.
                let open_panels: Vec<Entity> = world
                    .query::<&ColorPanelPopover>()
                    .iter(world)
                    .filter(|pop| pop.overlay.anchor == e)
                    .map(|pop| pop.color_panel)
                    .collect();
                for panel_root in open_panels {
                    let differs_beyond_byte_step = world
                        .get::<PetalsColorPanelState>(panel_root)
                        .is_some_and(|st| {
                            (0..if spec_has_alpha { 4 } else { 3 })
                                .any(|i| (st.rgba[i] - spec_rgba[i]).abs() > 0.008)
                        });
                    if differs_beyond_byte_step {
                        sync_color_panel(world, panel_root, spec_rgba);
                    }
                }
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
            kind: expected_kind,
            options: choices,
        });
    }
    if mounted.len() > next.len() {
        for leftover in mounted.drain(next.len()..) {
            if world.get_entity(leftover.entity).is_ok() {
                world.despawn(leftover.entity);
            }
        }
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
