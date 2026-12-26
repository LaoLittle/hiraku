//! Tier-3 `ValueDomain` Atomic Drawers (`Bool`, `Int`, `Float`, `String`, unit `Enum`, and
//! plain `VecN`).
//!
//! - `Bool` -> [`PetalsSwitch`] (with a clean headless fallback when `ScenePlugin` is not present);
//! - `Int` / `Float` -> [`PetalsScalarInput`] with soft/hard bounds, `is_integer`, exact 64-bit
//!   integer digit preservation (`9007199254740993`), and `raw_display_text`;
//! - `String` -> focus-safe [`spawn_text_field`];
//! - `Enum` (unit variants) -> [`spawn_segmented_chips`] when `<= 4` variants, else anchored
//!   [`spawn_dropdown_overlay`] (automatically searchable when `>= 8` variants).

use bevy::{
    input_focus::InputFocus,
    prelude::*,
    text::{EditableText, TextReadWriteMode},
    ui::{Checked, InteractionDisabled},
    ui_widgets::{Activate, Checkbox, ValueChange},
};
use hiraku_petals::{
    BODY_SIZE, BorderToken, DEFAULT_SCALAR_MAX_DECIMALS, Dropdown, DropdownOption,
    DropdownSelected, DropdownSpec, FieldSync, Icon, Overlay, OverlayDismissReason, OverlayStack,
    PetalsPalette, PetalsScalarInputProps, PetalsSwitch, RADIUS, ScalarDraftChanged,
    ScalarEditCancelled, ScalarValueChange, SegmentOption, SegmentSelected, SurfaceToken,
    TextField, TextFieldCommitted, TextToken, ValidationState, WidgetStyle,
    controls::helpers::{
        button, frame, glyph, horizontal, label, set_disabled, visible, widget_font,
    },
    dismiss_overlay, paint_widget_styles, seed_text_field, set_segment_selection,
    spawn_dropdown_overlay, spawn_scalar_input, spawn_segmented_chips, spawn_text_field,
    sync_scalar_input,
};
use hiraku_schema::{EnumSchemaRef, NumericLiteral, PropertyLiteral, ScalarKind};

use crate::model::universal_inspector::{
    ChannelEdit, ChannelRead, LeafWrite, ReadValue,
};

use super::super::context::{UniversalControlBinding, UniversalRowSpec};
use super::super::registry::{AtomicDrawerKind, DrawerMountContext};
use super::super::row_shell::clear_children;
use super::semantic::unit_suffix_from_policy;

pub fn mount_or_reconcile_atomic_drawer(
    world: &mut World,
    slot: Entity,
    kind: &AtomicDrawerKind,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    match kind {
        AtomicDrawerKind::Bool => {
            mount_or_reconcile_bool_switch(world, slot, spec, binding, ctx.controls_enabled);
        }
        AtomicDrawerKind::Int => {
            mount_or_reconcile_numeric_scalar_with_defaults(
                world,
                slot,
                true,
                None,
                None,
                None,
                None,
                1.0,
                unit_suffix_from_policy(spec.schema.numeric.map(|n| n.authoring.unit)),
                spec,
                binding,
                ctx.controls_enabled,
            );
        }
        AtomicDrawerKind::Float => {
            mount_or_reconcile_numeric_scalar_with_defaults(
                world,
                slot,
                false,
                None,
                None,
                None,
                None,
                0.1,
                unit_suffix_from_policy(spec.schema.numeric.map(|n| n.authoring.unit)),
                spec,
                binding,
                ctx.controls_enabled,
            );
        }
        AtomicDrawerKind::String => {
            mount_or_reconcile_string_input(world, slot, spec, binding, ctx.controls_enabled);
        }
        AtomicDrawerKind::UnitEnum(enum_ref) => {
            mount_or_reconcile_unit_enum(world, slot, enum_ref, spec, binding, ctx);
        }
        AtomicDrawerKind::PlainVecN { dim, scalar } => {
            mount_or_reconcile_plain_vecn(
                world,
                slot,
                *dim,
                *scalar,
                spec,
                binding,
                ctx.controls_enabled,
            );
        }
    }
}

// ============================================================================
// Bool -> PetalsSwitch
// ============================================================================

#[derive(Component, Clone, Copy, Debug)]
struct MountedBoolSwitch {
    switch_entity: Entity,
}

fn can_spawn_bsn_scene(world: &World) -> bool {
    world.contains_resource::<AssetServer>()
        && world.contains_resource::<Assets<bevy::scene::ScenePatch>>()
}

fn mount_or_reconcile_bool_switch(
    world: &mut World,
    slot: Entity,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    controls_enabled: bool,
) {
    let checked = matches!(
        spec.snapshot.value.effective_literal(),
        Some(PropertyLiteral::Bool(true))
    );

    let switch_ent = if let Some(existing) = world.get::<MountedBoolSwitch>(slot).copied()
        && world.get_entity(existing.switch_entity).is_ok()
    {
        existing.switch_entity
    } else {
        clear_children(world, slot);
        let sw = if can_spawn_bsn_scene(world) {
            let e = world
                .spawn_scene(bsn! {
                    @PetalsSwitch
                })
                .expect("spawn PetalsSwitch")
                .id();
            world.entity_mut(e).insert(ChildOf(slot));
            e
        } else {
            let palette = world
                .get_resource::<PetalsPalette>()
                .copied()
                .unwrap_or_default();
            let e = world
                .spawn((
                    ChildOf(slot),
                    Node {
                        width: px(36.0),
                        height: px(20.0),
                        border: UiRect::all(px(1.0)),
                        border_radius: BorderRadius::all(px(10.0)),
                        align_items: AlignItems::Center,
                        ..default()
                    },
                    Checkbox,
                    PetalsSwitch,
                    BackgroundColor(palette.track_off),
                    BorderColor::all(palette.border_off),
                ))
                .id();
            world.spawn((
                ChildOf(e),
                Node {
                    width: px(14.0),
                    height: px(14.0),
                    margin: UiRect::left(px(2.0)),
                    border_radius: BorderRadius::all(px(7.0)),
                    ..default()
                },
                BackgroundColor(palette.knob_off),
                Pickable::IGNORE,
            ));
            e
        };
        if let Some(mut node) = world.get_mut::<Node>(sw) {
            node.margin = UiRect::left(Val::Auto);
        }
        world
            .entity_mut(sw)
            .observe(
                |ev: On<ValueChange<bool>>,
                 q: Query<&UniversalControlBinding, Without<InteractionDisabled>>,
                 mut commands: Commands| {
                    if let Ok(b) = q.get(ev.source) {
                        b.emit_write(
                            &mut commands,
                            ev.source,
                            LeafWrite::SetLiteral(PropertyLiteral::Bool(ev.value)),
                            true,
                        );
                    }
                },
            )
            .observe(
                move |ev: On<Activate>,
                      q: Query<(&UniversalControlBinding, Has<Checked>), Without<InteractionDisabled>>,
                      mut commands: Commands| {
                    if let Ok((b, is_checked)) = q.get(ev.entity) {
                        b.emit_write(
                            &mut commands,
                            ev.entity,
                            LeafWrite::SetLiteral(PropertyLiteral::Bool(!is_checked)),
                            true,
                        );
                    }
                },
            );
        sw
    };

    if checked {
        world.entity_mut(switch_ent).insert(Checked);
    } else {
        world.entity_mut(switch_ent).remove::<Checked>();
    }
    set_disabled(world, switch_ent, !controls_enabled);
    world.entity_mut(switch_ent).insert(binding.clone());
    world.entity_mut(slot).insert(MountedBoolSwitch {
        switch_entity: switch_ent,
    });
}

// ============================================================================
// Int / Float -> PetalsScalarInput (with 64-bit integer precision preservation)
// ============================================================================

#[derive(Component, Clone, Copy, Debug)]
struct NumericScalarRole {
    is_integer: bool,
    prefer_unsigned: bool,
}

#[derive(Component, Clone, Copy, Debug)]
struct MountedNumericScalar {
    scalar_root: Entity,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn mount_or_reconcile_numeric_scalar_with_defaults(
    world: &mut World,
    slot: Entity,
    is_integer: bool,
    default_soft_min: Option<f64>,
    default_soft_max: Option<f64>,
    default_hard_min: Option<f64>,
    default_hard_max: Option<f64>,
    default_step: f64,
    suffix: Option<&str>,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    controls_enabled: bool,
) {
    let authoring = spec.schema.numeric.map(|n| n.authoring);
    let soft_min = authoring.and_then(|a| a.soft_min).or(default_soft_min);
    let soft_max = authoring.and_then(|a| a.soft_max).or(default_soft_max);
    let hard_min = authoring.and_then(|a| a.hard_min).or(default_hard_min);
    let hard_max = authoring.and_then(|a| a.hard_max).or(default_hard_max);
    let step = authoring.map(|a| a.step).unwrap_or(default_step);
    let max_decimals = authoring
        .and_then(|a| a.precision)
        .unwrap_or(if is_integer { 0 } else { DEFAULT_SCALAR_MAX_DECIMALS });

    let is_mixed = matches!(spec.snapshot.value, ReadValue::Mixed);
    let raw_spelling = spec.snapshot.value.raw_spelling().map(str::to_owned);
    let effective_num = match spec.snapshot.value.effective_literal() {
        Some(PropertyLiteral::Number(num)) => Some(*num),
        _ => None,
    };
    let prefer_unsigned = matches!(effective_num, Some(NumericLiteral::UInt(_)));

    let mut props = if is_mixed {
        let mut p = PetalsScalarInputProps::new("", !is_integer);
        p.placeholder = "—".into();
        p
    } else if is_integer {
        let exact_digits = match effective_num {
            Some(NumericLiteral::Int(i)) => i.to_string(),
            Some(NumericLiteral::UInt(u)) => u.to_string(),
            Some(other) => (other.to_lossy_f64().round() as i64).to_string(),
            None => "0".into(),
        };
        let mut p = PetalsScalarInputProps::new(exact_digits.clone(), false);
        p.value = effective_num.map_or(0.0, NumericLiteral::to_lossy_f64);
        p = p.with_raw_display_text(raw_spelling.or(Some(exact_digits)));
        p
    } else {
        let val = effective_num.map_or(0.0, NumericLiteral::to_lossy_f64);
        PetalsScalarInputProps::from_number(val, true)
            .with_decimals(0, max_decimals)
            .with_raw_display_text(raw_spelling)
    };

    props = props
        .with_bounds(soft_min, soft_max, hard_min, hard_max)
        .with_integer(is_integer)
        .with_step(Some(step))
        .with_disabled(!controls_enabled);
    if let Some(suf) = suffix {
        props = props.with_suffix(suf);
    }

    let scalar_root = if let Some(existing) = world.get::<MountedNumericScalar>(slot).copied()
        && world.get_entity(existing.scalar_root).is_ok()
    {
        sync_scalar_input(world, existing.scalar_root, &props);
        existing.scalar_root
    } else {
        clear_children(world, slot);
        let sp = spawn_scalar_input(world, slot, props);
        world
            .entity_mut(sp.root)
            .observe(on_atomic_scalar_value_change)
            .observe(on_atomic_scalar_draft_changed)
            .observe(on_atomic_scalar_cancelled);
        world.entity_mut(slot).insert(MountedNumericScalar {
            scalar_root: sp.root,
        });
        sp.root
    };

    world.entity_mut(scalar_root).insert((
        binding.clone(),
        NumericScalarRole {
            is_integer,
            prefer_unsigned,
        },
    ));
}

fn parse_exact_numeric_literal(
    raw_formatted: &str,
    fallback_f64: f64,
    role: NumericScalarRole,
) -> PropertyLiteral {
    if role.is_integer {
        let trimmed = raw_formatted.trim();
        if role.prefer_unsigned
            && let Ok(u) = trimmed.parse::<u64>()
        {
            return PropertyLiteral::uint(u);
        }
        if let Ok(i) = trimmed.parse::<i64>() {
            return PropertyLiteral::int(i);
        }
        if let Ok(u) = trimmed.parse::<u64>() {
            return PropertyLiteral::uint(u);
        }
        PropertyLiteral::int(fallback_f64.round() as i64)
    } else {
        PropertyLiteral::float(fallback_f64)
    }
}

fn on_atomic_scalar_value_change(
    ev: On<ScalarValueChange>,
    q: Query<(&UniversalControlBinding, &NumericScalarRole), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok((b, role)) = q.get(ev.entity) {
        let lit = parse_exact_numeric_literal(&ev.formatted, ev.value, *role);
        b.emit_write(
            &mut commands,
            ev.entity,
            LeafWrite::SetLiteral(lit),
            ev.committed,
        );
    }
}

fn on_atomic_scalar_draft_changed(
    ev: On<ScalarDraftChanged>,
    q: Query<(&UniversalControlBinding, &NumericScalarRole), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if ev.validation != ValidationState::Valid {
        return;
    }
    if let Ok((b, role)) = q.get(ev.entity)
        && let Ok(f) = ev.text.trim().parse::<f64>()
        && f.is_finite()
    {
        let lit = parse_exact_numeric_literal(&ev.text, f, *role);
        b.emit_write(&mut commands, ev.entity, LeafWrite::SetLiteral(lit), false);
    }
}

fn on_atomic_scalar_cancelled(
    ev: On<ScalarEditCancelled>,
    q: Query<&UniversalControlBinding, Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok(b) = q.get(ev.entity) {
        b.emit_cancel(&mut commands, ev.entity);
    }
}

// ============================================================================
// String -> PetalsTextInput / spawn_text_field
// ============================================================================

#[derive(Component, Clone, Copy, Debug)]
struct MountedStringInput {
    input: Entity,
}

fn mount_or_reconcile_string_input(
    world: &mut World,
    slot: Entity,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    controls_enabled: bool,
) {
    let value = match spec.snapshot.value.effective_literal() {
        Some(PropertyLiteral::String(s)) => s.clone(),
        _ => String::new(),
    };
    let placeholder = if matches!(spec.snapshot.value, ReadValue::Mixed) {
        "—".to_string()
    } else {
        spec.schema.meta.placeholder.clone().unwrap_or_default()
    };
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let input = if let Some(existing) = world.get::<MountedStringInput>(slot).copied()
        && world.get_entity(existing.input).is_ok()
    {
        existing.input
    } else {
        clear_children(world, slot);
        let inp = spawn_text_field(world, slot, &value, &placeholder, false);
        world.entity_mut(inp).observe(
            |ev: On<TextFieldCommitted>,
             q: Query<&UniversalControlBinding, Without<InteractionDisabled>>,
             mut commands: Commands| {
                if let Ok(b) = q.get(ev.entity) {
                    b.emit_write(
                        &mut commands,
                        ev.entity,
                        LeafWrite::SetLiteral(PropertyLiteral::String(ev.value.clone())),
                        true,
                    );
                }
            },
        );
        world
            .entity_mut(slot)
            .insert(MountedStringInput { input: inp });
        inp
    };

    let focused = world
        .get_resource::<InputFocus>()
        .and_then(InputFocus::get)
        == Some(input);
    if !focused {
        let mut ent = world.entity_mut(input);
        if let Ok((mut editable, mut sync)) =
            ent.get_components_mut::<(&mut EditableText, &mut FieldSync)>()
        {
            seed_text_field(&mut editable, &mut sync, value.clone());
        }
    }
    if let Some(tf) = world.get::<TextField>(input).copied() {
        if let Some(mut ph_txt) = world.get_mut::<Text>(tf.placeholder) {
            ph_txt.0 = placeholder;
        }
        if let Some(mut ph_node) = world.get_mut::<Node>(tf.placeholder) {
            ph_node.display = visible(value.is_empty());
        }
    }
    let rw_mode = if controls_enabled {
        TextReadWriteMode::Editable
    } else {
        TextReadWriteMode::ReadOnly
    };
    let input_font = widget_font(world, false, BODY_SIZE);
    world.entity_mut(input).insert((
        binding.clone(),
        rw_mode,
        input_font,
        WidgetStyle {
            text: Some(if controls_enabled {
                TextToken::Primary
            } else {
                TextToken::Muted
            }),
            surface: Some(SurfaceToken::Field),
            border: Some(if !value.is_empty() {
                BorderToken::FieldAssigned
            } else {
                BorderToken::FieldUnassigned
            }),
        },
    ));
    set_disabled(world, input, !controls_enabled);
    paint_widget_styles(world, slot, &palette);
}

// ============================================================================
// Unit Enum -> Segmented Chips (<= 4 variants) or Searchable Dropdown (> 4)
// ============================================================================

#[derive(Component, Clone, Debug)]
struct MountedUnitEnumSegments {
    group: Entity,
    variant_ids: Vec<String>,
    qualified_type: Option<String>,
}

#[derive(Component, Clone, Debug)]
struct MountedUnitEnumDropdown {
    btn: Entity,
    caption: Entity,
}

#[derive(Component, Clone, Debug)]
struct EnumDropdownTrigger {
    options: Vec<DropdownOption>,
    selected: Option<String>,
    qualified_type: Option<String>,
}

fn mount_or_reconcile_unit_enum(
    world: &mut World,
    slot: Entity,
    enum_ref: &EnumSchemaRef,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    let Some(enum_schema) = ctx.schemas.resolve_enum(enum_ref).cloned() else {
        return;
    };
    let (selected_variant, existing_type_name) = match spec.snapshot.value.effective_literal() {
        Some(PropertyLiteral::Enum {
            type_name, variant, ..
        }) => (
            variant.trim_start_matches('.').to_owned(),
            type_name.clone(),
        ),
        Some(PropertyLiteral::String(s)) => (s.trim_start_matches('.').to_owned(), None),
        _ => (String::new(), None),
    };
    let is_mixed = matches!(spec.snapshot.value, ReadValue::Mixed);
    let selected = if is_mixed {
        ""
    } else {
        selected_variant.as_str()
    };

    if enum_schema.variants.len() <= 4 {
        world.entity_mut(slot).remove::<MountedUnitEnumDropdown>();
        let variant_ids: Vec<String> = enum_schema
            .variants
            .iter()
            .map(|v| v.name.clone())
            .collect();
        let seg_options: Vec<SegmentOption> = enum_schema
            .variants
            .iter()
            .map(|v| SegmentOption {
                id: v.name.clone(),
                label: v.label.clone(),
                icon: None,
                disabled: !ctx.controls_enabled,
            })
            .collect();

        let group = if let Some(existing) = world.get::<MountedUnitEnumSegments>(slot).cloned()
            && existing.variant_ids == variant_ids
            && world.get_entity(existing.group).is_ok()
        {
            set_segment_selection(world, existing.group, selected);
            existing.group
        } else {
            clear_children(world, slot);
            let g = spawn_segmented_chips(world, slot, selected, &seg_options);
            world.entity_mut(g).observe(
                |ev: On<SegmentSelected>,
                 q: Query<(&UniversalControlBinding, &MountedUnitEnumSegments)>,
                 mut commands: Commands| {
                    if let Ok((b, meta)) = q.get(ev.entity) {
                        let lit = PropertyLiteral::Enum {
                            type_name: meta.qualified_type.clone(),
                            variant: ev.selected_id.clone(),
                            payload: Vec::new(),
                        };
                        b.emit_write(&mut commands, ev.entity, LeafWrite::SetLiteral(lit), true);
                    }
                },
            );
            g
        };

        if let Some(children) = world.get::<Children>(group).map(|c| c.to_vec()) {
            for chip in children {
                set_disabled(world, chip, !ctx.controls_enabled);
            }
        }
        let meta = MountedUnitEnumSegments {
            group,
            variant_ids,
            qualified_type: existing_type_name,
        };
        world
            .entity_mut(group)
            .insert((binding.clone(), meta.clone()));
        world.entity_mut(slot).insert(meta);
    } else {
        world.entity_mut(slot).remove::<MountedUnitEnumSegments>();
        let options: Vec<DropdownOption> = enum_schema
            .variants
            .iter()
            .map(|v| DropdownOption {
                id: v.name.clone(),
                label: v.label.clone(),
                subtitle: v.doc.clone(),
                group: None,
                badge: None,
                disabled: false,
            })
            .collect();
        let display = if is_mixed {
            "—".to_string()
        } else {
            enum_schema
                .variant(selected)
                .map(|v| v.label.clone())
                .unwrap_or_else(|| "Select…".into())
        };
        let palette = world
            .get_resource::<PetalsPalette>()
            .copied()
            .unwrap_or_default();

        let mounted = if let Some(existing) = world.get::<MountedUnitEnumDropdown>(slot).cloned()
            && world.get_entity(existing.btn).is_ok()
        {
            existing
        } else {
            clear_children(world, slot);
            let btn = button(world, slot, !selected.is_empty(), !ctx.controls_enabled);
            world.entity_mut(btn).insert(Node {
                flex_grow: 1.0,
                min_height: px(26.0),
                justify_content: JustifyContent::SpaceBetween,
                align_items: AlignItems::Center,
                ..frame()
            });
            let left = world.spawn((ChildOf(btn), horizontal())).id();
            let caption = label(world, left, &display, TextToken::Primary);
            glyph(world, btn, Icon::ChevronDown, TextToken::Muted);
            world
                .entity_mut(btn)
                .observe(on_unit_enum_dropdown_activate);
            let created = MountedUnitEnumDropdown { btn, caption };
            world.entity_mut(slot).insert(created.clone());
            created
        };

        if let Some(mut t) = world.get_mut::<Text>(mounted.caption) {
            t.0 = display;
        }
        set_disabled(world, mounted.btn, !ctx.controls_enabled);
        world.entity_mut(mounted.btn).insert((
            binding.clone(),
            EnumDropdownTrigger {
                options,
                selected: (!selected.is_empty()).then(|| selected.to_owned()),
                qualified_type: existing_type_name,
            },
            WidgetStyle::chip(!selected.is_empty()),
        ));
        paint_widget_styles(world, slot, &palette);
    }
}

fn on_unit_enum_dropdown_activate(
    ev: On<Activate>,
    q: Query<(&UniversalControlBinding, &EnumDropdownTrigger), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    let anchor = ev.entity;
    let Ok((binding, trig)) = q.get(anchor) else {
        return;
    };
    let binding = binding.clone();
    let options = trig.options.clone();
    let selected = trig.selected.clone();
    let qualified_type = trig.qualified_type.clone();

    commands.queue(move |world: &mut World| {
        if world.get_entity(anchor).is_err() {
            return;
        }
        let dropdown_roots: Vec<Entity> = world
            .query::<&Dropdown>()
            .iter(world)
            .map(|d| d.root)
            .collect();
        let open: Vec<(Entity, Entity)> = world
            .get_resource::<OverlayStack>()
            .map(|s| {
                s.entries
                    .iter()
                    .filter_map(|e| {
                        let ov = world.get::<Overlay>(e.entity)?;
                        dropdown_roots
                            .contains(&e.entity)
                            .then_some((e.entity, ov.anchor))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut same = false;
        for (ov_root, ov_anchor) in open {
            dismiss_overlay(world, ov_root, OverlayDismissReason::Programmatic);
            if ov_anchor == anchor {
                same = true;
            }
        }
        if same {
            return;
        }
        let dropdown = spawn_dropdown_overlay(
            world,
            anchor,
            DropdownSpec {
                options,
                selected,
                width: 240.0,
                max_height: 300.0,
            },
        );
        world.entity_mut(dropdown.root).insert(binding).observe(
            move |sel: On<DropdownSelected>,
                  q_b: Query<&UniversalControlBinding>,
                  mut commands: Commands| {
                if let Ok(b) = q_b.get(sel.entity) {
                    let lit = PropertyLiteral::Enum {
                        type_name: qualified_type.clone(),
                        variant: sel.option_id.clone(),
                        payload: Vec::new(),
                    };
                    b.emit_write(&mut commands, sel.entity, LeafWrite::SetLiteral(lit), true);
                }
            },
        );
    });
}

// ============================================================================
// Plain VecN Fallback (`PropertySubType::None`)
// ============================================================================

#[derive(Component, Clone, Debug)]
struct MountedPlainVecN {
    dim: u8,
    scalar: ScalarKind,
    inputs: Vec<Entity>,
}

#[derive(Component, Clone, Copy, Debug)]
struct PlainVecChannelRole {
    channel: u8,
    dim: usize,
    scalar: ScalarKind,
}

fn mount_or_reconcile_plain_vecn(
    world: &mut World,
    slot: Entity,
    dim: u8,
    scalar: ScalarKind,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    controls_enabled: bool,
) {
    let count = usize::from(dim.clamp(2, 4));
    let is_int = matches!(scalar, ScalarKind::Int | ScalarKind::UInt);
    let mut vals = [0.0_f64; 4];
    match &spec.snapshot.value {
        ReadValue::Composite { channels } => {
            for (i, ch) in channels.iter().take(count).enumerate() {
                if let ChannelRead::Literal { value, .. }
                | ChannelRead::Omitted {
                    default: Some(value),
                } = ch
                {
                    vals[i] = value.to_lossy_f64();
                }
            }
        }
        ReadValue::Literal {
            value: PropertyLiteral::Vector(nums),
            ..
        }
        | ReadValue::Omitted {
            effective_default: Some(PropertyLiteral::Vector(nums)),
        } => {
            for (i, n) in nums.iter().take(count).enumerate() {
                vals[i] = n.to_lossy_f64();
            }
        }
        _ => {}
    }

    let labels = ["0", "1", "2", "3"];
    let inputs = if let Some(existing) = world.get::<MountedPlainVecN>(slot).cloned()
        && existing.dim == dim
        && existing.scalar == scalar
        && existing
            .inputs
            .iter()
            .all(|e| world.get_entity(*e).is_ok())
    {
        existing.inputs
    } else {
        clear_children(world, slot);
        let mut created = Vec::with_capacity(count);
        for i in 0..count {
            let props = PetalsScalarInputProps::from_number(vals[i], !is_int)
                .with_integer(is_int)
                .with_prefix(labels[i])
                .with_disabled(!controls_enabled);
            let sp = spawn_scalar_input(world, slot, props);
            world.entity_mut(sp.root).observe(
                |ev: On<ScalarValueChange>,
                 q: Query<(&UniversalControlBinding, &PlainVecChannelRole), Without<InteractionDisabled>>,
                 mut commands: Commands| {
                    if let Ok((b, role)) = q.get(ev.entity) {
                        let lit = match role.scalar {
                            ScalarKind::Int => NumericLiteral::Int(ev.value.round() as i64),
                            ScalarKind::UInt => {
                                NumericLiteral::UInt(ev.value.round().max(0.0) as u64)
                            }
                            ScalarKind::Float => NumericLiteral::Float(ev.value),
                        };
                        b.emit_write(
                            &mut commands,
                            ev.entity,
                            LeafWrite::SetChannels(ChannelEdit::single_channel(
                                role.channel,
                                lit,
                                role.dim,
                            )),
                            ev.committed,
                        );
                    }
                },
            );
            created.push(sp.root);
        }
        world.entity_mut(slot).insert(MountedPlainVecN {
            dim,
            scalar,
            inputs: created.clone(),
        });
        created
    };

    for (i, &ent) in inputs.iter().enumerate() {
        let props = PetalsScalarInputProps::from_number(vals[i], !is_int)
            .with_integer(is_int)
            .with_prefix(labels[i])
            .with_disabled(!controls_enabled);
        sync_scalar_input(world, ent, &props);
        world.entity_mut(ent).insert((
            binding.clone(),
            PlainVecChannelRole {
                channel: i as u8,
                dim: count,
                scalar,
            },
        ));
    }
    let _ = RADIUS;
}
