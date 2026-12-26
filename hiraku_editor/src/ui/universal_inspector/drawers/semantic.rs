//! Tier-2 Semantic Drawers: `DurationSec`, spatial/geometric `VecN` (with `Vec2Size` aspect-ratio
//! lock), `Easing`, `MarkupText`, and `UnitScalar` (`Factor`, `Percentage`, `AngleDeg`, `Pixel`,
//! `Multiplier`).

use bevy::{
    input_focus::InputFocus,
    prelude::*,
    text::{EditableText, TextReadWriteMode},
    ui::InteractionDisabled,
    ui_widgets::Activate,
};
use hiraku_petals::{
    BorderToken, ColorChannelDriverBadge, Dropdown, DropdownOption, DropdownSelected,
    DropdownSpec, FieldSync, Icon, Overlay, OverlayDismissReason, OverlayStack, PetalsPalette,
    PetalsScalarInputProps, PillBadgeSpec, PillTone, RADIUS, SMALL_SIZE, ScalarDraftChanged,
    ScalarEditCancelled, ScalarPrefixAccent, ScalarValueChange, SegmentOption, SegmentSelected,
    SurfaceToken, TextField, TextFieldCommitted, TextToken, ValidationState, WidgetStyle,
    controls::helpers::{
        button, frame, glyph, horizontal, label, set_disabled, visible, widget_font,
    },
    dismiss_overlay, paint_widget_styles, seed_text_field, set_segment_selection,
    spawn_dropdown_overlay, spawn_multiline_text_field, spawn_pill_badge, spawn_scalar_input,
    spawn_segmented_chips, sync_scalar_input,
};
use hiraku_schema::{
    DurationSyntax, NumericLiteral, PropertyLiteral, PropertySubType, PropertyUnit, ScalarKind,
    ValueDomain,
};

use crate::model::universal_inspector::{
    ChannelEdit, ChannelMask, ChannelRead, LeafWrite, ReadValue,
};

use super::super::context::{UniversalControlBinding, UniversalRowSpec, UniversalTooltip};
use super::super::registry::{DrawerMountContext, VecSemanticKind};
use super::super::row_shell::clear_children;

// ============================================================================
// 1. DurationSec Drawer
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DurationDisplayUnit {
    Ms,
    Sec,
}

impl DurationDisplayUnit {
    const fn id(self) -> &'static str {
        match self {
            Self::Ms => "ms",
            Self::Sec => "s",
        }
    }
}

#[derive(Component, Clone, Copy, Debug)]
struct DurationScalarRole {
    syntax: DurationSyntax,
    unit: DurationDisplayUnit,
    is_int_domain: bool,
}

#[derive(Component, Clone, Copy, Debug)]
struct MountedDurationDrawer {
    syntax: DurationSyntax,
    unit: DurationDisplayUnit,
    scalar: Entity,
    unit_segments: Option<Entity>,
}

pub fn mount_or_reconcile_duration_drawer(
    world: &mut World,
    slot: Entity,
    literal_syntax: DurationSyntax,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    let is_int_domain = matches!(spec.schema.domain, ValueDomain::Int);
    let is_mixed = matches!(spec.snapshot.value, ReadValue::Mixed);
    let raw_spelling = spec.snapshot.value.raw_spelling().map(str::to_owned);

    let detected_unit = match literal_syntax {
        DurationSyntax::PlainSeconds => DurationDisplayUnit::Sec,
        DurationSyntax::PlainMilliseconds => DurationDisplayUnit::Ms,
        DurationSyntax::HksSuffixed => {
            if let Some(ref raw) = raw_spelling {
                let t = raw.trim();
                if t.ends_with('s') && !t.ends_with("ms") {
                    DurationDisplayUnit::Sec
                } else {
                    DurationDisplayUnit::Ms
                }
            } else if let Some(prev) = world.get::<MountedDurationDrawer>(slot) {
                prev.unit
            } else {
                DurationDisplayUnit::Ms
            }
        }
    };

    let duration_ms = match spec.snapshot.value.effective_literal() {
        Some(PropertyLiteral::Number(NumericLiteral::DurationMs(ms))) => *ms,
        Some(PropertyLiteral::Number(n)) => {
            let v = n.to_lossy_f64();
            match literal_syntax {
                DurationSyntax::PlainSeconds => v * 1000.0,
                DurationSyntax::PlainMilliseconds | DurationSyntax::HksSuffixed => v,
            }
        }
        _ => 0.0,
    };

    let display_number = match detected_unit {
        DurationDisplayUnit::Ms => duration_ms,
        DurationDisplayUnit::Sec => duration_ms / 1000.0,
    };

    let step = spec
        .schema
        .numeric
        .map(|n| n.authoring.step)
        .unwrap_or(match detected_unit {
            DurationDisplayUnit::Ms => 10.0,
            DurationDisplayUnit::Sec => 0.05,
        });
    let soft_min = spec
        .schema
        .numeric
        .and_then(|n| n.authoring.soft_min)
        .or(Some(0.0));
    let soft_max = spec.schema.numeric.and_then(|n| n.authoring.soft_max);
    let hard_min = spec
        .schema
        .numeric
        .and_then(|n| n.authoring.hard_min)
        .or(Some(0.0));
    let hard_max = spec.schema.numeric.and_then(|n| n.authoring.hard_max);

    let allow_float = !is_int_domain || detected_unit == DurationDisplayUnit::Sec;
    let mut scalar_props = if is_mixed {
        let mut p = PetalsScalarInputProps::new("", allow_float);
        p.placeholder = "—".into();
        p
    } else if !allow_float {
        PetalsScalarInputProps::from_integer(display_number.round() as i64)
            .with_raw_display_text(raw_spelling.clone())
    } else {
        PetalsScalarInputProps::from_number(display_number, true)
            .with_raw_display_text(raw_spelling.clone())
    };
    scalar_props = scalar_props
        .with_bounds(soft_min, soft_max, hard_min, hard_max)
        .with_integer(!allow_float)
        .with_step(Some(step))
        .with_disabled(!ctx.controls_enabled);
    if literal_syntax != DurationSyntax::HksSuffixed {
        scalar_props = scalar_props.with_suffix(detected_unit.id());
    }

    let prev_mounted = world.get::<MountedDurationDrawer>(slot).copied();
    let mounted = if let Some(mut existing) = prev_mounted
        && existing.syntax == literal_syntax
        && world.get_entity(existing.scalar).is_ok()
    {
        existing.unit = detected_unit;
        world.entity_mut(slot).insert(existing);
        existing
    } else {
        clear_children(world, slot);
        let scalar_parts = spawn_scalar_input(world, slot, scalar_props.clone());
        world
            .entity_mut(scalar_parts.root)
            .observe(on_duration_scalar_change)
            .observe(on_duration_scalar_cancel);

        let unit_segments = (literal_syntax == DurationSyntax::HksSuffixed).then(|| {
            let seg = spawn_segmented_chips(
                world,
                slot,
                detected_unit.id(),
                &[
                    SegmentOption {
                        id: "ms".into(),
                        label: "ms".into(),
                        icon: None,
                        disabled: !ctx.controls_enabled,
                    },
                    SegmentOption {
                        id: "s".into(),
                        label: "s".into(),
                        icon: None,
                        disabled: !ctx.controls_enabled,
                    },
                ],
            );
            world.entity_mut(seg).observe(
                move |ev: On<SegmentSelected>,
                      mut q_slot: Query<&mut MountedDurationDrawer>,
                      q_role: Query<(&UniversalControlBinding, &DurationScalarRole)>| {
                    let next_unit = if ev.selected_id == "s" {
                        DurationDisplayUnit::Sec
                    } else {
                        DurationDisplayUnit::Ms
                    };
                    if let Ok(mut m) = q_slot.get_mut(slot) {
                        m.unit = next_unit;
                    }
                    let _ = q_role;
                },
            );
            seg
        });

        let created = MountedDurationDrawer {
            syntax: literal_syntax,
            unit: detected_unit,
            scalar: scalar_parts.root,
            unit_segments,
        };
        world.entity_mut(slot).insert(created);
        created
    };

    sync_scalar_input(world, mounted.scalar, &scalar_props);
    world.entity_mut(mounted.scalar).insert((
        binding.clone(),
        DurationScalarRole {
            syntax: literal_syntax,
            unit: detected_unit,
            is_int_domain,
        },
    ));
    if let Some(seg) = mounted.unit_segments {
        set_segment_selection(world, seg, detected_unit.id());
        if let Some(children) = world.get::<Children>(seg).map(|c| c.to_vec()) {
            for chip in children {
                set_disabled(world, chip, !ctx.controls_enabled);
            }
        }
    }
}

fn on_duration_scalar_change(
    ev: On<ScalarValueChange>,
    q: Query<(&UniversalControlBinding, &DurationScalarRole), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    let Ok((b, role)) = q.get(ev.entity) else {
        return;
    };
    let lit = match role.syntax {
        DurationSyntax::HksSuffixed => {
            let ms = match role.unit {
                DurationDisplayUnit::Ms => ev.value,
                DurationDisplayUnit::Sec => ev.value * 1000.0,
            };
            PropertyLiteral::Number(NumericLiteral::DurationMs(ms.max(0.0)))
        }
        DurationSyntax::PlainSeconds | DurationSyntax::PlainMilliseconds => {
            if role.is_int_domain {
                PropertyLiteral::int(ev.value.round() as i64)
            } else {
                PropertyLiteral::float(ev.value)
            }
        }
    };
    b.emit_write(
        &mut commands,
        ev.entity,
        LeafWrite::SetLiteral(lit),
        ev.committed,
    );
}

fn on_duration_scalar_cancel(
    ev: On<ScalarEditCancelled>,
    q: Query<&UniversalControlBinding, Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok(b) = q.get(ev.entity) {
        b.emit_cancel(&mut commands, ev.entity);
    }
}

// ============================================================================
// 2. Spatial & Geometric VecN Drawer (including Vec2Size Aspect-Ratio Lock)
// ============================================================================

/// State stored on a `Vec2Size` aspect-ratio lock toggle button.
#[derive(Component, Clone, Copy, Debug)]
pub struct Vec2AspectLockState {
    pub locked: bool,
    pub ratio_w_over_h: f64,
}

/// Marker component placed on the `Vec2Size` aspect-ratio lock toggle button (`🔗`).
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct Vec2AspectLockToggle;

#[derive(Component, Clone, Copy, Debug)]
struct VecAxisScalarRole {
    slot_entity: Entity,
    axis: u8,
    dim: usize,
    scalar: ScalarKind,
    current_values: [f64; 4],
    unlocked_mask: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VecDrawerShape {
    kind: VecSemanticKind,
    scalar: ScalarKind,
    driven_mask: u8,
}

#[derive(Component, Clone, Debug)]
struct MountedVecSemanticDrawer {
    shape: VecDrawerShape,
    axis_slots: Vec<VecAxisSlot>,
    aspect_lock_btn: Option<Entity>,
    aspect_lock_glyph: Option<Entity>,
}

#[derive(Clone, Debug)]
enum VecAxisSlot {
    Scalar(Entity),
    DrivenBadge { badge: Entity, text: Entity },
}

pub fn mount_or_reconcile_vec_semantic_drawer(
    world: &mut World,
    slot: Entity,
    kind: VecSemanticKind,
    scalar: ScalarKind,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    let axes_meta: &[(&str, Option<ScalarPrefixAccent>, Option<&str>)] = match kind {
        VecSemanticKind::Vec2Position => &[
            ("X", Some(ScalarPrefixAccent::X), None),
            ("Y", Some(ScalarPrefixAccent::Y), None),
        ],
        VecSemanticKind::Vec2Size => &[("W", None, None), ("H", None, None)],
        VecSemanticKind::Vec2Scale => &[
            ("X", Some(ScalarPrefixAccent::X), None),
            ("Y", Some(ScalarPrefixAccent::Y), None),
        ],
        VecSemanticKind::Vec3Position => &[
            ("X", Some(ScalarPrefixAccent::X), None),
            ("Y", Some(ScalarPrefixAccent::Y), None),
            ("Z", Some(ScalarPrefixAccent::Z), None),
        ],
        VecSemanticKind::Vec3EulerDeg => &[
            ("X", Some(ScalarPrefixAccent::X), Some("°")),
            ("Y", Some(ScalarPrefixAccent::Y), Some("°")),
            ("Z", Some(ScalarPrefixAccent::Z), Some("°")),
        ],
        VecSemanticKind::RectEdges4 => &[
            ("L", None, None),
            ("T", None, None),
            ("R", None, None),
            ("B", None, None),
        ],
    };
    let dim = axes_meta.len();
    let is_integer = matches!(scalar, ScalarKind::Int | ScalarKind::UInt);

    let mut values = [0.0_f64; 4];
    let mut raw_spellings: [Option<String>; 4] = [None, None, None, None];
    let mut driven_exprs: [Option<String>; 4] = [None, None, None, None];
    let mut mixed = [false; 4];
    match &spec.snapshot.value {
        ReadValue::Composite { channels } => {
            for (i, ch) in channels.iter().take(dim).enumerate() {
                match ch {
                    ChannelRead::Literal {
                        value,
                        raw_spelling,
                    } => {
                        values[i] = value.to_lossy_f64();
                        raw_spellings[i] = Some(raw_spelling.clone());
                    }
                    ChannelRead::Driven { expr_source, .. } => {
                        driven_exprs[i] = Some(expr_source.clone());
                    }
                    ChannelRead::Omitted { default } => {
                        values[i] = default.map(NumericLiteral::to_lossy_f64).unwrap_or(0.0);
                    }
                    ChannelRead::Mixed => mixed[i] = true,
                    ChannelRead::Invalid { raw_text } => raw_spellings[i] = Some(raw_text.clone()),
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
            for (i, n) in nums.iter().take(dim).enumerate() {
                values[i] = n.to_lossy_f64();
            }
        }
        ReadValue::Mixed => {
            mixed = [true; 4];
        }
        _ => {}
    }

    let mut driven_mask = 0u8;
    for (i, d) in driven_exprs.iter().take(dim).enumerate() {
        if d.is_some() {
            driven_mask |= 1u8 << i;
        }
    }
    let unlocked_mask = ChannelMask::first_n(dim).bits()
        & !driven_mask
        & spec.snapshot.capabilities.writable_channels.bits();

    let shape = VecDrawerShape {
        kind,
        scalar,
        driven_mask,
    };

    let (soft_min, soft_max, hard_min, hard_max, step) = if let Some(num) = spec.schema.numeric {
        (
            num.authoring.soft_min,
            num.authoring.soft_max,
            num.authoring.hard_min,
            num.authoring.hard_max,
            num.authoring.step,
        )
    } else if is_integer {
        let lo = (kind == VecSemanticKind::Vec2Size || scalar == ScalarKind::UInt).then_some(0.0);
        (lo, None, lo, None, 1.0)
    } else {
        let default_step = if kind == VecSemanticKind::Vec2Scale {
            0.05
        } else {
            1.0
        };
        (None, None, None, None, default_step)
    };

    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let needs_rebuild = world
        .get::<MountedVecSemanticDrawer>(slot)
        .is_none_or(|m| m.shape != shape);

    if needs_rebuild {
        let prev_lock = world
            .get::<MountedVecSemanticDrawer>(slot)
            .and_then(|m| m.aspect_lock_btn)
            .and_then(|b| world.get::<Vec2AspectLockState>(b).copied());
        clear_children(world, slot);
        world.entity_mut(slot).remove::<MountedVecSemanticDrawer>();

        let mut axis_slots = Vec::with_capacity(dim);
        for (i, (prefix, accent, suffix)) in axes_meta.iter().enumerate() {
            if let Some(expr) = &driven_exprs[i] {
                let badge = world
                    .spawn((
                        ChildOf(slot),
                        Node {
                            min_height: px(24.0),
                            padding: UiRect::axes(px(7.0), px(2.0)),
                            border: UiRect::all(px(1.0)),
                            border_radius: BorderRadius::all(px(5.0)),
                            align_items: AlignItems::Center,
                            ..frame()
                        },
                        ColorChannelDriverBadge {
                            channel: i,
                            expression: expr.clone(),
                        },
                        WidgetStyle::frame(SurfaceToken::Driver, BorderToken::Driver),
                    ))
                    .id();
                let txt = label(
                    world,
                    badge,
                    &format!("{prefix}: fx({expr})"),
                    TextToken::Driver,
                );
                let badge_font = widget_font(world, true, SMALL_SIZE);
                world.entity_mut(txt).insert(badge_font);
                axis_slots.push(VecAxisSlot::DrivenBadge { badge, text: txt });
            } else {
                let props = build_vec_axis_scalar_props(
                    values[i],
                    raw_spellings[i].as_deref(),
                    mixed[i],
                    is_integer,
                    soft_min,
                    soft_max,
                    hard_min,
                    hard_max,
                    step,
                    prefix,
                    *accent,
                    *suffix,
                    !ctx.controls_enabled,
                );
                let sp = spawn_scalar_input(world, slot, props);
                world
                    .entity_mut(sp.root)
                    .observe(on_vec_axis_scalar_change)
                    .observe(on_vec_axis_scalar_draft)
                    .observe(on_vec_axis_scalar_cancel);
                axis_slots.push(VecAxisSlot::Scalar(sp.root));
            }
        }

        let (aspect_lock_btn, aspect_lock_glyph) = if kind == VecSemanticKind::Vec2Size {
            let ratio = if values[1].abs() > 1e-6 && values[0].abs() > 1e-6 {
                (values[0] / values[1]).abs()
            } else {
                16.0 / 9.0
            };
            let lock_state = prev_lock.unwrap_or(Vec2AspectLockState {
                locked: false,
                ratio_w_over_h: ratio,
            });
            let btn = button(world, slot, lock_state.locked, !ctx.controls_enabled);
            world.entity_mut(btn).insert((
                Node {
                    width: px(24.0),
                    min_width: px(24.0),
                    min_height: px(24.0),
                    padding: UiRect::all(px(2.0)),
                    border: UiRect::all(px(1.0)),
                    border_radius: BorderRadius::all(px(RADIUS)),
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    flex_shrink: 0.0,
                    ..default()
                },
                Vec2AspectLockToggle,
                lock_state,
                UniversalTooltip("Lock W:H aspect ratio".into()),
            ));
            let ic = if lock_state.locked {
                Icon::Link
            } else {
                Icon::Unlink
            };
            let g = glyph(world, btn, ic, TextToken::Muted);
            world.entity_mut(btn).observe(
                move |ev: On<Activate>,
                      mut q_btn: Query<
                    (&mut Vec2AspectLockState, &mut WidgetStyle),
                    Without<InteractionDisabled>,
                >,
                      mut q_txt: Query<&mut Text>| {
                    if let Ok((mut st, mut style)) = q_btn.get_mut(ev.entity) {
                        st.locked = !st.locked;
                        *style = WidgetStyle::chip(st.locked);
                        let icon = if st.locked { Icon::Link } else { Icon::Unlink };
                        if let Ok(mut t) = q_txt.get_mut(g) {
                            t.0 = String::from(icon.unicode());
                        }
                    }
                },
            );
            (Some(btn), Some(g))
        } else {
            (None, None)
        };

        paint_widget_styles(world, slot, &palette);
        world.entity_mut(slot).insert(MountedVecSemanticDrawer {
            shape,
            axis_slots,
            aspect_lock_btn,
            aspect_lock_glyph,
        });
    }

    let mounted = world
        .get::<MountedVecSemanticDrawer>(slot)
        .cloned()
        .unwrap();
    for (i, ax_slot) in mounted.axis_slots.iter().enumerate() {
        let (prefix, accent, suffix) = axes_meta[i];
        match ax_slot {
            VecAxisSlot::DrivenBadge { badge, text } => {
                let expr = driven_exprs[i].clone().unwrap_or_default();
                world.entity_mut(*badge).insert(ColorChannelDriverBadge {
                    channel: i,
                    expression: expr.clone(),
                });
                if let Some(mut t) = world.get_mut::<Text>(*text) {
                    t.0 = format!("{prefix}: fx({expr})");
                }
            }
            VecAxisSlot::Scalar(scalar_root) => {
                let props = build_vec_axis_scalar_props(
                    values[i],
                    raw_spellings[i].as_deref(),
                    mixed[i],
                    is_integer,
                    soft_min,
                    soft_max,
                    hard_min,
                    hard_max,
                    step,
                    prefix,
                    accent,
                    suffix,
                    !ctx.controls_enabled,
                );
                sync_scalar_input(world, *scalar_root, &props);
                world.entity_mut(*scalar_root).insert((
                    binding.clone(),
                    VecAxisScalarRole {
                        slot_entity: slot,
                        axis: i as u8,
                        dim,
                        scalar,
                        current_values: values,
                        unlocked_mask,
                    },
                ));
            }
        }
    }

    if let Some(btn) = mounted.aspect_lock_btn {
        set_disabled(world, btn, !ctx.controls_enabled);
        if values[0].abs() > 1e-6
            && values[1].abs() > 1e-6
            && let Some(mut st) = world.get_mut::<Vec2AspectLockState>(btn)
            && !st.locked
        {
            st.ratio_w_over_h = (values[0] / values[1]).abs();
        }
        let _ = mounted.aspect_lock_glyph;
    }
}

#[allow(clippy::too_many_arguments)]
fn build_vec_axis_scalar_props(
    value: f64,
    raw_spelling: Option<&str>,
    is_mixed: bool,
    is_integer: bool,
    soft_min: Option<f64>,
    soft_max: Option<f64>,
    hard_min: Option<f64>,
    hard_max: Option<f64>,
    step: f64,
    prefix: &str,
    accent: Option<ScalarPrefixAccent>,
    suffix: Option<&str>,
    disabled: bool,
) -> PetalsScalarInputProps {
    let mut props = if is_mixed {
        let mut p = PetalsScalarInputProps::new("", !is_integer);
        p.value = value;
        p.placeholder = "—".into();
        p
    } else if is_integer {
        PetalsScalarInputProps::from_integer(value.round() as i64)
            .with_raw_display_text(raw_spelling.map(str::to_owned))
    } else {
        PetalsScalarInputProps::from_number(value, true)
            .with_raw_display_text(raw_spelling.map(str::to_owned))
    };
    props = props
        .with_bounds(soft_min, soft_max, hard_min, hard_max)
        .with_integer(is_integer)
        .with_step(Some(step))
        .with_prefix(prefix)
        .with_disabled(disabled);
    if let Some(acc) = accent {
        props = props.with_axis_accent(acc);
    }
    if let Some(suf) = suffix {
        props = props.with_suffix(suf);
    }
    props
}

fn scalar_kind_literal(value: f64, kind: ScalarKind) -> NumericLiteral {
    match kind {
        ScalarKind::Int => NumericLiteral::Int(value.round() as i64),
        ScalarKind::UInt => NumericLiteral::UInt(value.round().max(0.0) as u64),
        ScalarKind::Float => NumericLiteral::Float(value),
    }
}

fn emit_vec_axis_write(
    commands: &mut Commands,
    source_entity: Entity,
    binding: &UniversalControlBinding,
    role: &VecAxisScalarRole,
    aspect_lock: Option<Vec2AspectLockState>,
    new_val: f64,
    committed: bool,
) {
    if (role.unlocked_mask & (1u8 << role.axis)) == 0 {
        return;
    }
    if let Some(lock) = aspect_lock
        && lock.locked
        && role.dim == 2
        && (role.unlocked_mask & 0b0011) == 0b0011
        && lock.ratio_w_over_h.is_finite()
        && lock.ratio_w_over_h > 1e-6
    {
        let (w, h) = if role.axis == 0 {
            (new_val, new_val / lock.ratio_w_over_h)
        } else {
            (new_val * lock.ratio_w_over_h, new_val)
        };
        let edit = ChannelEdit::new(
            ChannelMask::CH0 | ChannelMask::CH1,
            vec![
                scalar_kind_literal(w, role.scalar),
                scalar_kind_literal(h, role.scalar),
            ],
        );
        binding.emit_write(commands, source_entity, LeafWrite::SetChannels(edit), committed);
        return;
    }

    let _ = role.current_values;
    let edit = ChannelEdit::single_channel(
        role.axis,
        scalar_kind_literal(new_val, role.scalar),
        role.dim,
    );
    binding.emit_write(commands, source_entity, LeafWrite::SetChannels(edit), committed);
}

fn lookup_slot_aspect_lock(
    slot_entity: Entity,
    q_mounted: &Query<&MountedVecSemanticDrawer>,
    q_lock: &Query<&Vec2AspectLockState>,
) -> Option<Vec2AspectLockState> {
    let mounted = q_mounted.get(slot_entity).ok()?;
    let btn = mounted.aspect_lock_btn?;
    q_lock.get(btn).copied().ok()
}

fn on_vec_axis_scalar_change(
    ev: On<ScalarValueChange>,
    q: Query<(&UniversalControlBinding, &VecAxisScalarRole), Without<InteractionDisabled>>,
    q_mounted: Query<&MountedVecSemanticDrawer>,
    q_lock: Query<&Vec2AspectLockState>,
    mut commands: Commands,
) {
    if let Ok((b, role)) = q.get(ev.entity) {
        let lock = lookup_slot_aspect_lock(role.slot_entity, &q_mounted, &q_lock);
        emit_vec_axis_write(
            &mut commands,
            ev.entity,
            b,
            role,
            lock,
            ev.value,
            ev.committed,
        );
    }
}

fn on_vec_axis_scalar_draft(
    ev: On<ScalarDraftChanged>,
    q: Query<(&UniversalControlBinding, &VecAxisScalarRole), Without<InteractionDisabled>>,
    q_mounted: Query<&MountedVecSemanticDrawer>,
    q_lock: Query<&Vec2AspectLockState>,
    mut commands: Commands,
) {
    if ev.validation != ValidationState::Valid {
        return;
    }
    if let Ok((b, role)) = q.get(ev.entity)
        && let Ok(val) = ev.text.trim().parse::<f64>()
        && val.is_finite()
    {
        let lock = lookup_slot_aspect_lock(role.slot_entity, &q_mounted, &q_lock);
        emit_vec_axis_write(&mut commands, ev.entity, b, role, lock, val, false);
    }
}

fn on_vec_axis_scalar_cancel(
    ev: On<ScalarEditCancelled>,
    q: Query<&UniversalControlBinding, Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok(b) = q.get(ev.entity) {
        b.emit_cancel(&mut commands, ev.entity);
    }
}

// ============================================================================
// 3. Easing Curve Drawer
// ============================================================================

const STANDARD_EASINGS: &[(&str, &str, &str)] = &[
    ("linear", "Linear", "Linear"),
    ("quadIn", "Quad In", "Quadratic"),
    ("quadOut", "Quad Out", "Quadratic"),
    ("quadInOut", "Quad In/Out", "Quadratic"),
    ("cubicIn", "Cubic In", "Cubic"),
    ("cubicOut", "Cubic Out", "Cubic"),
    ("cubicInOut", "Cubic In/Out", "Cubic"),
    ("quartOut", "Quart Out", "Higher-Order"),
    ("quintOut", "Quint Out", "Higher-Order"),
    ("sineInOut", "Sine In/Out", "Trigonometric"),
    ("expoOut", "Expo Out", "Exponential"),
    ("backOut", "Back Out", "Overshoot"),
    ("elasticOut", "Elastic Out", "Spring"),
    ("bounceOut", "Bounce Out", "Bounce"),
];

#[derive(Component, Clone, Debug)]
struct EasingDropdownTrigger {
    is_string_domain: bool,
    options: Vec<DropdownOption>,
    selected: Option<String>,
}

#[derive(Component, Clone, Copy, Debug)]
struct MountedEasingDrawer {
    btn: Entity,
    caption: Entity,
}

pub fn mount_or_reconcile_easing_drawer(
    world: &mut World,
    slot: Entity,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    let is_string_domain = matches!(spec.schema.domain, ValueDomain::String);
    let current = match spec.snapshot.value.effective_literal() {
        Some(PropertyLiteral::Enum { variant, .. }) => variant.trim_start_matches('.').to_owned(),
        Some(PropertyLiteral::String(s)) => s.trim_start_matches('.').to_owned(),
        _ => String::new(),
    };

    let options: Vec<DropdownOption> = if let ValueDomain::Enum(ref enum_ref) = spec.schema.domain
        && let Some(es) = ctx.schemas.resolve_enum(enum_ref)
    {
        es.variants
            .iter()
            .map(|v| DropdownOption {
                id: v.name.clone(),
                label: v.label.clone(),
                subtitle: v.doc.clone(),
                group: None,
                badge: None,
                disabled: false,
            })
            .collect()
    } else {
        STANDARD_EASINGS
            .iter()
            .map(|(id, lbl, grp)| DropdownOption {
                id: (*id).to_owned(),
                label: (*lbl).to_owned(),
                subtitle: None,
                group: Some((*grp).to_owned()),
                badge: None,
                disabled: false,
            })
            .collect()
    };

    let display_label = if matches!(spec.snapshot.value, ReadValue::Mixed) {
        "—".to_string()
    } else if current.is_empty() {
        "linear".to_string()
    } else {
        options
            .iter()
            .find(|o| o.id == current)
            .map(|o| o.label.clone())
            .unwrap_or_else(|| format!(".{current}"))
    };

    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let mounted = if let Some(existing) = world.get::<MountedEasingDrawer>(slot).copied()
        && world.get_entity(existing.btn).is_ok()
    {
        existing
    } else {
        clear_children(world, slot);
        let btn = button(world, slot, !current.is_empty(), !ctx.controls_enabled);
        world.entity_mut(btn).insert(Node {
            flex_grow: 1.0,
            min_height: px(26.0),
            justify_content: JustifyContent::SpaceBetween,
            align_items: AlignItems::Center,
            ..frame()
        });
        let left = world.spawn((ChildOf(btn), horizontal())).id();
        glyph(world, left, Icon::Spline, TextToken::Accent);
        let caption = label(world, left, &display_label, TextToken::Primary);
        glyph(world, btn, Icon::ChevronDown, TextToken::Muted);
        world.entity_mut(btn).observe(on_easing_dropdown_activate);

        let created = MountedEasingDrawer { btn, caption };
        world.entity_mut(slot).insert(created);
        created
    };

    if let Some(mut t) = world.get_mut::<Text>(mounted.caption) {
        t.0 = display_label;
    }
    set_disabled(world, mounted.btn, !ctx.controls_enabled);
    world.entity_mut(mounted.btn).insert((
        binding.clone(),
        EasingDropdownTrigger {
            is_string_domain,
            options,
            selected: (!current.is_empty()).then_some(current),
        },
        WidgetStyle::chip(true),
    ));
    paint_widget_styles(world, slot, &palette);
}

fn on_easing_dropdown_activate(
    ev: On<Activate>,
    q: Query<(&UniversalControlBinding, &EasingDropdownTrigger), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    let anchor = ev.entity;
    let Ok((binding, trig)) = q.get(anchor) else {
        return;
    };
    let binding = binding.clone();
    let is_string_domain = trig.is_string_domain;
    let options = trig.options.clone();
    let selected = trig.selected.clone();

    commands.queue(move |world: &mut World| {
        if world.get_entity(anchor).is_err() {
            return;
        }
        let dropdown_roots: Vec<Entity> = world
            .query::<&Dropdown>()
            .iter(world)
            .map(|d| d.root)
            .collect();
        let existing: Vec<(Entity, Entity)> = world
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
        let mut closed_same = false;
        for (ov_root, ov_anchor) in existing {
            dismiss_overlay(world, ov_root, OverlayDismissReason::Programmatic);
            if ov_anchor == anchor {
                closed_same = true;
            }
        }
        if closed_same {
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
                    let lit = if is_string_domain {
                        PropertyLiteral::String(sel.option_id.clone())
                    } else {
                        PropertyLiteral::unit_enum(sel.option_id.clone())
                    };
                    b.emit_write(&mut commands, sel.entity, LeafWrite::SetLiteral(lit), true);
                }
            },
        );
    });
}

// ============================================================================
// 4. MarkupText Multi-line Drawer
// ============================================================================

#[derive(Component, Clone, Copy, Debug)]
struct MountedMarkupTextDrawer {
    input: Entity,
}

pub fn mount_or_reconcile_markup_text_drawer(
    world: &mut World,
    slot: Entity,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    let text_val = match spec.snapshot.value.effective_literal() {
        Some(PropertyLiteral::String(s)) => s.clone(),
        _ => String::new(),
    };
    let placeholder = if matches!(spec.snapshot.value, ReadValue::Mixed) {
        "—".to_string()
    } else {
        spec.schema
            .meta
            .placeholder
            .clone()
            .unwrap_or_else(|| "Dialogue or markup text (#ruby, …)…".into())
    };
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let mounted = if let Some(existing) = world.get::<MountedMarkupTextDrawer>(slot).copied()
        && world.get_entity(existing.input).is_ok()
    {
        existing
    } else {
        clear_children(world, slot);
        let col = world
            .spawn((
                ChildOf(slot),
                Node {
                    flex_grow: 1.0,
                    min_width: px(120.0),
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4.0),
                    ..default()
                },
            ))
            .id();
        let input = spawn_multiline_text_field(world, col, &text_val, &placeholder, 4);
        world.entity_mut(input).observe(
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
        spawn_pill_badge(
            world,
            col,
            PillBadgeSpec {
                label: "#markup".into(),
                icon: Some(Icon::Sparkles),
                tone: PillTone::Muted,
                mono: true,
            },
        );
        let created = MountedMarkupTextDrawer { input };
        world.entity_mut(slot).insert(created);
        created
    };

    let focused = world
        .get_resource::<InputFocus>()
        .and_then(InputFocus::get)
        == Some(mounted.input);
    if !focused {
        let mut ent = world.entity_mut(mounted.input);
        if let Ok((mut editable, mut sync)) =
            ent.get_components_mut::<(&mut EditableText, &mut FieldSync)>()
        {
            seed_text_field(&mut editable, &mut sync, text_val.clone());
        }
    }
    if let Some(tf) = world.get::<TextField>(mounted.input).copied() {
        if let Some(mut ph_txt) = world.get_mut::<Text>(tf.placeholder) {
            ph_txt.0 = placeholder;
        }
        if let Some(mut ph_node) = world.get_mut::<Node>(tf.placeholder) {
            ph_node.display = visible(text_val.is_empty());
        }
    }
    let rw_mode = if ctx.controls_enabled {
        TextReadWriteMode::Editable
    } else {
        TextReadWriteMode::ReadOnly
    };
    world.entity_mut(mounted.input).insert((
        binding.clone(),
        rw_mode,
        WidgetStyle {
            text: Some(if ctx.controls_enabled {
                TextToken::Primary
            } else {
                TextToken::Muted
            }),
            surface: Some(SurfaceToken::Field),
            border: Some(if !text_val.is_empty() {
                BorderToken::FieldAssigned
            } else {
                BorderToken::FieldUnassigned
            }),
        },
    ));
    set_disabled(world, mounted.input, !ctx.controls_enabled);
    paint_widget_styles(world, slot, &palette);
}

// ============================================================================
// 5. Semantic Unit Scalar Drawer (`Factor`, `Percentage`, `AngleDeg`, `Pixel`, `Multiplier`)
// ============================================================================

pub fn mount_or_reconcile_unit_scalar_drawer(
    world: &mut World,
    slot: Entity,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    let default_suffix = match &spec.schema.subtype {
        PropertySubType::Percentage => Some("%"),
        PropertySubType::AngleDeg => Some("°"),
        PropertySubType::Pixel => Some("px"),
        PropertySubType::Multiplier => Some("×"),
        _ => unit_suffix_from_policy(spec.schema.numeric.map(|n| n.authoring.unit)),
    };
    let (def_soft_min, def_soft_max, def_hard_min, def_hard_max, def_step) =
        match &spec.schema.subtype {
            PropertySubType::Factor => (Some(0.0), Some(1.0), Some(0.0), Some(1.0), 0.01),
            PropertySubType::Percentage => (Some(0.0), Some(100.0), None, None, 1.0),
            PropertySubType::AngleDeg => (Some(-360.0), Some(360.0), None, None, 1.0),
            PropertySubType::Pixel => (None, None, None, None, 1.0),
            PropertySubType::Multiplier => (Some(0.0), Some(2.0), Some(0.0), None, 0.01),
            _ => (None, None, None, None, 0.1),
        };

    super::atomic::mount_or_reconcile_numeric_scalar_with_defaults(
        world,
        slot,
        matches!(spec.schema.domain, ValueDomain::Int),
        def_soft_min,
        def_soft_max,
        def_hard_min,
        def_hard_max,
        def_step,
        default_suffix,
        spec,
        binding,
        ctx.controls_enabled,
    );
}

pub(crate) const fn unit_suffix_from_policy(unit: Option<PropertyUnit>) -> Option<&'static str> {
    match unit {
        Some(PropertyUnit::Pixels) => Some("px"),
        Some(PropertyUnit::Percent) => Some("%"),
        Some(PropertyUnit::Degrees) => Some("°"),
        Some(PropertyUnit::Seconds) => Some("s"),
        Some(PropertyUnit::Milliseconds) => Some("ms"),
        Some(PropertyUnit::Multiplier) => Some("×"),
        Some(PropertyUnit::Stops) => Some("EV"),
        Some(PropertyUnit::Meters) => Some("m"),
        Some(PropertyUnit::None) | None => None,
    }
}
