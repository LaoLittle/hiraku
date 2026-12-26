//! Tier-2 Semantic `ColorDrawer` (`ColorSrgb` & `ColorLinear { hdr }`, Astra §1.1 #1, §6.1, §7.3, §9.1).
//!
//! Features:
//! - Mounts [`PetalsColorSwatch`] (lighting up the purple corner `has_driven_channel` dot whenever
//!   any channel is bound to an HKS `fx` expression) + anchored [`PetalsColorPanel`] popover;
//! - Supplies `locked_channels` to [`PetalsColorPanelProps`] and routes [`ColorPanelChange`]
//!   (`changed_mask` intersected with unlocked writable channels) to [`LeafWrite::SetChannels`]
//!   so `Driven` channels (e.g. `.tint(255, 128, 64, fadeAlpha)`) are **never** overwritten;
//! - Renders inline `R` / `G` / `B` / `(A)` [`PetalsScalarInput`] controls (neutral gray prefixes,
//!   integer `0..=255` for `Byte255`, `0.0..=1.0` for SDR `Float01`, and unbounded/wide hard
//!   exposure for `ColorLinear { hdr: true }`) OR locked purple `[fx: <expr>]`
//!   [`ColorChannelDriverBadge`] pills — each paired with an optional per-channel `fx` toggle pill!

use bevy::{prelude::*, ui::InteractionDisabled, ui_widgets::Activate};
use hiraku_petals::{
    BorderToken, ColorChannelDriverBadge, ColorPanelCancelled, ColorPanelChange, ColorPanelPopover,
    OverlayDismissReason, PetalsColorPanelProps, PetalsColorPanelState, PetalsColorSwatchProps,
    PetalsColorSwatchState, PetalsPalette, PetalsScalarInputProps, SMALL_SIZE, ScalarDraftChanged,
    ScalarEditCancelled, ScalarValueChange, SurfaceToken, TextToken, ValidationState, WidgetStyle,
    controls::helpers::{frame, horizontal, label, set_disabled, widget_font},
    dismiss_overlay, format_color_hex, paint_widget_styles, parse_color_hex,
    set_driver_toggle_active, spawn_color_panel_popover, spawn_color_swatch,
    spawn_driver_toggle_pill, spawn_scalar_input, sync_color_panel, sync_color_swatch_with_driver,
    sync_scalar_input,
};
use hiraku_schema::{ColorEncoding, ExpressionMode, NumericLiteral, PropertyLiteral};

use crate::model::universal_inspector::{
    ChannelEdit, ChannelMask, ChannelRead, LeafWrite, ReadValue,
};

use super::super::context::{UniversalControlBinding, UniversalRowSpec, UniversalTooltip};
use super::super::registry::DrawerMountContext;
use super::super::row_shell::{clear_children, resolved_expression_modes};

/// Marker component placed on each per-channel `fx` Driver toggle pill (`0..4` for `R`, `G`, `B`, `A`).
#[derive(Component, Clone, Debug)]
pub struct ChannelDriverToggle {
    pub channel: u8,
    pub currently_driven: bool,
    pub seed_expr: String,
    pub mode: ExpressionMode,
    pub restore_literal: PropertyLiteral,
}

#[derive(Component, Clone, Debug)]
struct ColorSwatchPopoverSpec {
    has_alpha: bool,
    linear: bool,
    encoding: ColorEncoding,
    locked_channels: [Option<String>; 4],
    unlocked_mask: u8,
    is_single_hex_literal: bool,
}

#[derive(Component, Clone, Debug)]
struct ActiveUniversalColorPopover {
    swatch: Entity,
    spec: ColorSwatchPopoverSpec,
}

#[derive(Component, Clone, Copy, Debug)]
struct ColorChannelScalarRole {
    channel: u8,
    channel_count: usize,
    encoding: ColorEncoding,
    is_single_hex_literal: bool,
    current_rgba_srgb: [f32; 4],
    has_alpha: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ColorShapeSignature {
    linear: bool,
    hdr: bool,
    alpha: bool,
    encoding: ColorEncoding,
    driven_mask: u8,
    show_channel_fx_toggles: bool,
}

#[derive(Component, Clone, Debug)]
struct MountedColorDrawer {
    shape: ColorShapeSignature,
    swatch: Entity,
    channel_slots: Vec<ColorChannelSlot>,
}

#[derive(Clone, Debug)]
enum ColorChannelSlot {
    Scalar {
        scalar_root: Entity,
        fx_toggle: Option<Entity>,
    },
    DrivenPill {
        badge: Entity,
        badge_text: Entity,
        fx_toggle: Option<Entity>,
    },
}

/// Converts a single scene-linear RGB channel into sRGB gamma space (`IEC 61966-2-1`).
pub fn linear_to_srgb_channel(linear: f32) -> f32 {
    if !linear.is_finite() || linear <= 0.0 {
        0.0
    } else if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
}

/// Converts a single sRGB gamma channel into scene-linear RGB space (`IEC 61966-2-1`).
pub fn srgb_to_linear_channel(srgb: f32) -> f32 {
    if !srgb.is_finite() || srgb <= 0.0 {
        0.0
    } else if srgb <= 0.040_45 {
        srgb / 12.92
    } else {
        ((srgb + 0.055) / 1.055).powf(2.4)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn mount_or_reconcile_color_drawer(
    world: &mut World,
    slot: Entity,
    linear: bool,
    hdr: bool,
    alpha: bool,
    encoding: ColorEncoding,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    let channel_count = if alpha { 4 } else { 3 };
    let extracted = extract_color_channels(&spec.snapshot.value, alpha, encoding);
    let locked_channels = extracted.locked_channels;
    let mut driven_mask = 0u8;
    for (idx, lock) in locked_channels.iter().take(channel_count).enumerate() {
        if lock.is_some() {
            driven_mask |= 1u8 << idx;
        }
    }
    let has_driven_channel = driven_mask != 0;
    let enabled_channel_mask = if alpha { 0b1111 } else { 0b0111 };
    let unlocked_mask = enabled_channel_mask
        & !driven_mask
        & spec.snapshot.capabilities.writable_channels.bits();

    // Per-channel `fx` toggle pills are shown on multi-channel composite/vector colors whenever
    // drivers are allowed (or any channel is already driven).
    let allow_channel_fx = !extracted.is_single_hex_literal
        && ((spec.schema.meta.allow_driver && spec.snapshot.capabilities.allow_driver)
            || has_driven_channel);

    // Convert channel values into normalized sRGB `[0..=1; 4]` for `PetalsColorSwatch` & popover.
    let mut preview_srgb = [1.0_f32; 4];
    for idx in 0..channel_count {
        let norm_in_space = match encoding {
            ColorEncoding::Byte255 => (extracted.numeric_values[idx] / 255.0) as f32,
            ColorEncoding::Float01 | ColorEncoding::HexString => {
                extracted.numeric_values[idx] as f32
            }
        };
        let srgb_val = if linear && idx < 3 {
            linear_to_srgb_channel(norm_in_space)
        } else {
            norm_in_space
        };
        preview_srgb[idx] = srgb_val.clamp(0.0, 1.0);
    }
    if !alpha {
        preview_srgb[3] = 1.0;
    }

    let shape = ColorShapeSignature {
        linear,
        hdr,
        alpha,
        encoding,
        driven_mask,
        show_channel_fx_toggles: allow_channel_fx,
    };

    let popover_spec = ColorSwatchPopoverSpec {
        has_alpha: alpha,
        linear,
        encoding,
        locked_channels: locked_channels.clone(),
        unlocked_mask,
        is_single_hex_literal: extracted.is_single_hex_literal,
    };

    let modes = resolved_expression_modes(&spec.schema.meta, &spec.snapshot);
    let default_expr_mode = modes.first().copied().unwrap_or(ExpressionMode::Immediate);

    let hard_max_override = spec.schema.numeric.and_then(|n| n.authoring.hard_max);
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let needs_rebuild = world
        .get::<MountedColorDrawer>(slot)
        .is_none_or(|m| m.shape != shape || world.get_entity(m.swatch).is_err());

    if needs_rebuild {
        clear_children(world, slot);
        world.entity_mut(slot).remove::<MountedColorDrawer>();

        let swatch_parts = spawn_color_swatch(
            world,
            slot,
            PetalsColorSwatchProps {
                rgba: preview_srgb,
                has_alpha: alpha,
                show_hex: encoding == ColorEncoding::HexString,
                swatch_width: 22.0,
                swatch_height: 20.0,
                disabled: !ctx.controls_enabled,
                has_driven_channel,
            },
        );
        world
            .entity_mut(swatch_parts.root)
            .observe(on_universal_color_swatch_activate);

        let mut channel_slots = Vec::with_capacity(channel_count);
        for idx in 0..channel_count {
            let wrap = world
                .spawn((
                    ChildOf(slot),
                    Node {
                        align_items: AlignItems::Center,
                        column_gap: px(3.0),
                        ..horizontal()
                    },
                ))
                .id();

            if let Some(expr) = &locked_channels[idx] {
                let badge = world
                    .spawn((
                        ChildOf(wrap),
                        Node {
                            min_height: px(24.0),
                            padding: UiRect::axes(px(7.0), px(2.0)),
                            border: UiRect::all(px(1.0)),
                            border_radius: BorderRadius::all(px(5.0)),
                            align_items: AlignItems::Center,
                            ..frame()
                        },
                        ColorChannelDriverBadge {
                            channel: idx,
                            expression: expr.clone(),
                        },
                        WidgetStyle::frame(SurfaceToken::Driver, BorderToken::Driver),
                        UniversalTooltip(format!(
                            "Channel {} is driven by HKS expression `{expr}` (locked during color picking)",
                            ["R", "G", "B", "A"][idx]
                        )),
                    ))
                    .id();
                let caption = format!("{}: fx({expr})", ["R", "G", "B", "A"][idx]);
                let badge_text = label(world, badge, &caption, TextToken::Driver);
                let badge_font = widget_font(world, true, SMALL_SIZE);
                world.entity_mut(badge_text).insert(badge_font);

                let fx_toggle = allow_channel_fx.then(|| {
                    let pill =
                        spawn_driver_toggle_pill(world, wrap, true, !ctx.controls_enabled);
                    world
                        .entity_mut(pill)
                        .observe(on_channel_driver_toggle_activate);
                    pill
                });

                channel_slots.push(ColorChannelSlot::DrivenPill {
                    badge,
                    badge_text,
                    fx_toggle,
                });
            } else {
                let props = build_color_channel_scalar_props(
                    idx,
                    encoding,
                    hdr,
                    hard_max_override,
                    extracted.numeric_values[idx],
                    extracted.raw_spellings[idx].as_deref(),
                    extracted.mixed_channels[idx],
                    !ctx.controls_enabled,
                );
                let scalar_parts = spawn_scalar_input(world, wrap, props);
                world
                    .entity_mut(scalar_parts.root)
                    .observe(on_color_channel_scalar_change)
                    .observe(on_color_channel_scalar_draft)
                    .observe(on_color_channel_scalar_cancel);

                let fx_toggle = allow_channel_fx.then(|| {
                    let pill =
                        spawn_driver_toggle_pill(world, wrap, false, !ctx.controls_enabled);
                    world
                        .entity_mut(pill)
                        .observe(on_channel_driver_toggle_activate);
                    pill
                });

                channel_slots.push(ColorChannelSlot::Scalar {
                    scalar_root: scalar_parts.root,
                    fx_toggle,
                });
            }
        }

        paint_widget_styles(world, slot, &palette);
        world.entity_mut(slot).insert(MountedColorDrawer {
            shape,
            swatch: swatch_parts.root,
            channel_slots,
        });
    }

    // Reconcile mounted controls in-place.
    let mounted = world.get::<MountedColorDrawer>(slot).cloned().unwrap();
    sync_color_swatch_with_driver(
        world,
        mounted.swatch,
        preview_srgb,
        alpha,
        encoding == ColorEncoding::HexString,
        has_driven_channel,
        !ctx.controls_enabled,
    );
    world
        .entity_mut(mounted.swatch)
        .insert((binding.clone(), popover_spec.clone()));

    // Keep any open ColorPanelPopover anchored to this swatch synced across external changes.
    let open_popovers: Vec<Entity> = world
        .query::<&ColorPanelPopover>()
        .iter(world)
        .filter(|pop| pop.overlay.anchor == mounted.swatch)
        .map(|pop| pop.color_panel)
        .collect();
    for panel_root in open_popovers {
        world.entity_mut(panel_root).insert(ActiveUniversalColorPopover {
            swatch: mounted.swatch,
            spec: popover_spec.clone(),
        });
        let differs = world
            .get::<PetalsColorPanelState>(panel_root)
            .is_some_and(|st| {
                (0..channel_count).any(|i| (st.rgba[i] - preview_srgb[i]).abs() > 0.008)
            });
        if differs {
            sync_color_panel(world, panel_root, preview_srgb);
        }
    }

    for (idx, ch_slot) in mounted.channel_slots.iter().enumerate() {
        let default_restore = match encoding {
            ColorEncoding::Byte255 | ColorEncoding::HexString => PropertyLiteral::int(255),
            ColorEncoding::Float01 => PropertyLiteral::float(1.0),
        };
        let restore_lit = spec.cached_channel_pre_drivers[idx]
            .clone()
            .unwrap_or(default_restore);
        let seed_expr = extracted.raw_spellings[idx].clone().unwrap_or_else(|| {
            if encoding == ColorEncoding::Byte255 {
                (extracted.numeric_values[idx].round() as i64).to_string()
            } else {
                hiraku_petals::format_scalar_value(extracted.numeric_values[idx], true, 0, 3)
            }
        });

        match ch_slot {
            ColorChannelSlot::DrivenPill {
                badge,
                badge_text,
                fx_toggle,
            } => {
                let expr = locked_channels[idx].clone().unwrap_or_default();
                world.entity_mut(*badge).insert(ColorChannelDriverBadge {
                    channel: idx,
                    expression: expr.clone(),
                });
                if let Some(mut t) = world.get_mut::<Text>(*badge_text) {
                    t.0 = format!("{}: fx({expr})", ["R", "G", "B", "A"][idx]);
                }
                if let Some(pill) = fx_toggle {
                    set_driver_toggle_active(world, *pill, true);
                    set_disabled(world, *pill, !ctx.controls_enabled);
                    world.entity_mut(*pill).insert((
                        binding.clone(),
                        ChannelDriverToggle {
                            channel: idx as u8,
                            currently_driven: true,
                            seed_expr,
                            mode: default_expr_mode,
                            restore_literal: restore_lit,
                        },
                        UniversalTooltip(format!(
                            "Unbind fx driver on {} channel and restore literal",
                            ["R", "G", "B", "A"][idx]
                        )),
                    ));
                }
            }
            ColorChannelSlot::Scalar {
                scalar_root,
                fx_toggle,
            } => {
                let props = build_color_channel_scalar_props(
                    idx,
                    encoding,
                    hdr,
                    hard_max_override,
                    extracted.numeric_values[idx],
                    extracted.raw_spellings[idx].as_deref(),
                    extracted.mixed_channels[idx],
                    !ctx.controls_enabled,
                );
                sync_scalar_input(world, *scalar_root, &props);
                world.entity_mut(*scalar_root).insert((
                    binding.clone(),
                    ColorChannelScalarRole {
                        channel: idx as u8,
                        channel_count,
                        encoding,
                        is_single_hex_literal: extracted.is_single_hex_literal,
                        current_rgba_srgb: preview_srgb,
                        has_alpha: alpha,
                    },
                ));
                if let Some(pill) = fx_toggle {
                    set_driver_toggle_active(world, *pill, false);
                    set_disabled(world, *pill, !ctx.controls_enabled);
                    world.entity_mut(*pill).insert((
                        binding.clone(),
                        ChannelDriverToggle {
                            channel: idx as u8,
                            currently_driven: false,
                            seed_expr,
                            mode: default_expr_mode,
                            restore_literal: restore_lit,
                        },
                        UniversalTooltip(format!(
                            "Bind HKS fx driver on {} channel",
                            ["R", "G", "B", "A"][idx]
                        )),
                    ));
                }
            }
        }
    }
}

struct ExtractedColorChannels {
    numeric_values: [f64; 4],
    raw_spellings: [Option<String>; 4],
    locked_channels: [Option<String>; 4],
    mixed_channels: [bool; 4],
    is_single_hex_literal: bool,
}

fn extract_color_channels(
    read_value: &ReadValue,
    has_alpha: bool,
    encoding: ColorEncoding,
) -> ExtractedColorChannels {
    let default_val = match encoding {
        ColorEncoding::Byte255 => 255.0,
        ColorEncoding::Float01 | ColorEncoding::HexString => 1.0,
    };
    let mut out = ExtractedColorChannels {
        numeric_values: [default_val; 4],
        raw_spellings: [None, None, None, None],
        locked_channels: [None, None, None, None],
        mixed_channels: [false; 4],
        is_single_hex_literal: false,
    };
    match read_value {
        ReadValue::Composite { channels } => {
            for (idx, ch) in channels.iter().take(4).enumerate() {
                match ch {
                    ChannelRead::Literal {
                        value,
                        raw_spelling,
                    } => {
                        out.numeric_values[idx] = value.to_lossy_f64();
                        out.raw_spellings[idx] = Some(raw_spelling.clone());
                    }
                    ChannelRead::Driven { expr_source, .. } => {
                        out.locked_channels[idx] = Some(expr_source.clone());
                    }
                    ChannelRead::Omitted { default } => {
                        out.numeric_values[idx] =
                            default.map(NumericLiteral::to_lossy_f64).unwrap_or(default_val);
                    }
                    ChannelRead::Mixed => {
                        out.mixed_channels[idx] = true;
                    }
                    ChannelRead::Invalid { raw_text } => {
                        out.raw_spellings[idx] = Some(raw_text.clone());
                    }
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
            for (idx, n) in nums.iter().take(4).enumerate() {
                out.numeric_values[idx] = n.to_lossy_f64();
            }
        }
        ReadValue::Literal {
            value: PropertyLiteral::String(hex),
            ..
        }
        | ReadValue::Omitted {
            effective_default: Some(PropertyLiteral::String(hex)),
        } => {
            out.is_single_hex_literal = true;
            if let Some(rgba) = parse_color_hex(hex) {
                for idx in 0..4 {
                    out.numeric_values[idx] = if encoding == ColorEncoding::Byte255 {
                        f64::from((rgba[idx] * 255.0).round())
                    } else {
                        f64::from(rgba[idx])
                    };
                }
            }
        }
        ReadValue::Mixed => {
            out.mixed_channels = [true; 4];
        }
        _ => {}
    }
    if !has_alpha {
        out.numeric_values[3] = default_val;
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn build_color_channel_scalar_props(
    idx: usize,
    encoding: ColorEncoding,
    hdr: bool,
    hard_max_override: Option<f64>,
    value: f64,
    raw_spelling: Option<&str>,
    is_mixed: bool,
    disabled: bool,
) -> PetalsScalarInputProps {
    let is_byte = encoding == ColorEncoding::Byte255;
    let (soft_min, soft_max, hard_min, hard_max, step) = if is_byte {
        (Some(0.0), Some(255.0), Some(0.0), Some(255.0), 1.0)
    } else if hdr && idx < 3 {
        // HDR linear RGB channels: comfortable 0..1 drag range, unbounded (or schema-specified) hard exposure!
        (Some(0.0), Some(1.0), Some(0.0), hard_max_override, 0.01)
    } else {
        (Some(0.0), Some(1.0), Some(0.0), Some(1.0), 0.01)
    };

    let mut props = if is_mixed {
        let mut p = PetalsScalarInputProps::new("", !is_byte);
        p.value = value;
        p.placeholder = "—".into();
        p
    } else if is_byte {
        PetalsScalarInputProps::from_integer(value.round() as i64)
            .with_raw_display_text(raw_spelling.map(str::to_owned))
    } else {
        PetalsScalarInputProps::from_number(value, true)
            .with_decimals(0, 3)
            .with_raw_display_text(raw_spelling.map(str::to_owned))
    };

    props = props
        .with_bounds(soft_min, soft_max, hard_min, hard_max)
        .with_integer(is_byte)
        .with_step(Some(step))
        .with_prefix(["R", "G", "B", "A"][idx])
        .with_prefix_accent(None)
        .with_disabled(disabled);
    props
}

fn on_universal_color_swatch_activate(
    ev: On<Activate>,
    swatches: Query<
        (
            &UniversalControlBinding,
            &ColorSwatchPopoverSpec,
            &PetalsColorSwatchState,
        ),
        Without<InteractionDisabled>,
    >,
    mut commands: Commands,
) {
    let swatch = ev.entity;
    let Ok((_binding, spec, state)) = swatches.get(swatch) else {
        return;
    };
    let spec = spec.clone();
    let rgba = state.rgba;

    commands.queue(move |world: &mut World| {
        if world.get_entity(swatch).is_err() {
            return;
        }
        let existing_popovers: Vec<(Entity, Entity)> = world
            .query::<(Entity, &ColorPanelPopover)>()
            .iter(world)
            .map(|(ov_root, pop)| (ov_root, pop.overlay.anchor))
            .collect();
        let mut closed_same_anchor = false;
        for (ov_root, anchor) in existing_popovers {
            dismiss_overlay(world, ov_root, OverlayDismissReason::Programmatic);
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
            .get::<ColorSwatchPopoverSpec>(swatch)
            .cloned()
            .unwrap_or(spec);

        let popover = spawn_color_panel_popover(
            world,
            swatch,
            PetalsColorPanelProps {
                rgba: latest_rgba,
                has_alpha: latest_spec.has_alpha,
                is_byte_range: latest_spec.encoding == ColorEncoding::Byte255,
                locked_channels: latest_spec.locked_channels.clone(),
            },
        );
        world
            .entity_mut(popover.color_panel)
            .insert(ActiveUniversalColorPopover {
                swatch,
                spec: latest_spec,
            })
            .observe(on_universal_color_panel_change)
            .observe(on_universal_color_panel_cancelled);
    });
}

fn is_control_in_editable_row(
    mut cur: Entity,
    q_parents: &Query<&ChildOf>,
    q_rows: &Query<&crate::ui::universal_inspector::UniversalRowChromeState>,
) -> bool {
    loop {
        if let Ok(chrome) = q_rows.get(cur) {
            return chrome.controls_enabled
                && !matches!(
                    chrome.active_tier,
                    Some(crate::ui::universal_inspector::DrawerTier::Tier5SafeFallback { .. })
                );
        }
        let Ok(parent) = q_parents.get(cur) else {
            return true;
        };
        cur = parent.parent();
    }
}

fn dismiss_popover_for_color_panel(world: &mut World, color_panel: Entity) {
    let mut to_dismiss = Vec::new();
    for (ov_root, pop) in world.query::<(Entity, &ColorPanelPopover)>().iter(world) {
        if pop.color_panel == color_panel || ov_root == color_panel {
            to_dismiss.push(ov_root);
        }
    }
    for ov_root in to_dismiss {
        if world.get_entity(ov_root).is_ok() {
            dismiss_overlay(world, ov_root, OverlayDismissReason::Programmatic);
        }
    }
}

fn on_universal_color_panel_change(
    ev: On<ColorPanelChange>,
    popovers: Query<&ActiveUniversalColorPopover>,
    swatches: Query<&UniversalControlBinding, Without<InteractionDisabled>>,
    q_parents: Query<&ChildOf>,
    q_rows: Query<&crate::ui::universal_inspector::UniversalRowChromeState>,
    mut commands: Commands,
) {
    let panel_ent = ev.entity;
    let Ok(link) = popovers.get(panel_ent) else {
        return;
    };
    let Ok(active_binding) = swatches.get(link.swatch) else {
        commands.queue(move |world: &mut World| {
            dismiss_popover_for_color_panel(world, panel_ent);
        });
        return;
    };
    if !is_control_in_editable_row(link.swatch, &q_parents, &q_rows) {
        commands.queue(move |world: &mut World| {
            dismiss_popover_for_color_panel(world, panel_ent);
        });
        return;
    }
    let effective_mask = ev.changed_mask & link.spec.unlocked_mask;
    if effective_mask == 0 {
        return;
    }

    let mut target_rgba = ev.rgba;
    if link.spec.linear {
        for rgb in target_rgba.iter_mut().take(3) {
            *rgb = srgb_to_linear_channel(*rgb);
        }
    }

    let write = if link.spec.is_single_hex_literal {
        LeafWrite::SetLiteral(PropertyLiteral::String(format_color_hex(
            target_rgba,
            link.spec.has_alpha,
        )))
    } else {
        LeafWrite::SetChannels(ChannelEdit::from_rgba_f32(
            target_rgba,
            effective_mask,
            link.spec.encoding,
        ))
    };

    active_binding.emit_write(&mut commands, link.swatch, write, ev.committed);
}

fn on_universal_color_panel_cancelled(
    ev: On<ColorPanelCancelled>,
    popovers: Query<&ActiveUniversalColorPopover>,
    swatches: Query<&UniversalControlBinding, Without<InteractionDisabled>>,
    q_parents: Query<&ChildOf>,
    q_rows: Query<&crate::ui::universal_inspector::UniversalRowChromeState>,
    mut commands: Commands,
) {
    let panel_ent = ev.entity;
    let Ok(link) = popovers.get(panel_ent) else {
        return;
    };
    let Ok(active_binding) = swatches.get(link.swatch) else {
        commands.queue(move |world: &mut World| {
            dismiss_popover_for_color_panel(world, panel_ent);
        });
        return;
    };
    if !is_control_in_editable_row(link.swatch, &q_parents, &q_rows) {
        commands.queue(move |world: &mut World| {
            dismiss_popover_for_color_panel(world, panel_ent);
        });
        return;
    }
    active_binding.emit_cancel(&mut commands, link.swatch);
}

fn emit_channel_scalar_write(
    commands: &mut Commands,
    source_entity: Entity,
    binding: &UniversalControlBinding,
    role: &ColorChannelScalarRole,
    numeric_val: f64,
    committed: bool,
) {
    if role.is_single_hex_literal {
        let mut next = role.current_rgba_srgb;
        let ch_norm = if role.encoding == ColorEncoding::Byte255 {
            (numeric_val / 255.0).clamp(0.0, 1.0) as f32
        } else {
            numeric_val.clamp(0.0, 1.0) as f32
        };
        next[usize::from(role.channel)] = ch_norm;
        binding.emit_write(
            commands,
            source_entity,
            LeafWrite::SetLiteral(PropertyLiteral::String(format_color_hex(
                next,
                role.has_alpha,
            ))),
            committed,
        );
        return;
    }

    let lit = match role.encoding {
        ColorEncoding::Byte255 => NumericLiteral::Int(numeric_val.round().clamp(0.0, 255.0) as i64),
        ColorEncoding::Float01 | ColorEncoding::HexString => NumericLiteral::Float(numeric_val),
    };
    let edit = ChannelEdit::single_channel(role.channel, lit, role.channel_count);
    let _ = ChannelMask::for_channel(role.channel);
    binding.emit_write(commands, source_entity, LeafWrite::SetChannels(edit), committed);
}

fn on_color_channel_scalar_change(
    ev: On<ScalarValueChange>,
    q: Query<(&UniversalControlBinding, &ColorChannelScalarRole), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok((b, role)) = q.get(ev.entity) {
        emit_channel_scalar_write(&mut commands, ev.entity, b, role, ev.value, ev.committed);
    }
}

fn on_color_channel_scalar_draft(
    ev: On<ScalarDraftChanged>,
    q: Query<(&UniversalControlBinding, &ColorChannelScalarRole), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if ev.validation != ValidationState::Valid {
        return;
    }
    if let Ok((b, role)) = q.get(ev.entity)
        && let Ok(val) = ev.text.trim().parse::<f64>()
        && val.is_finite()
    {
        emit_channel_scalar_write(&mut commands, ev.entity, b, role, val, false);
    }
}

fn on_color_channel_scalar_cancel(
    ev: On<ScalarEditCancelled>,
    q: Query<&UniversalControlBinding, Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok(b) = q.get(ev.entity) {
        b.emit_cancel(&mut commands, ev.entity);
    }
}

fn on_channel_driver_toggle_activate(
    ev: On<Activate>,
    q: Query<(&UniversalControlBinding, &ChannelDriverToggle), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    let Ok((b, toggle)) = q.get(ev.entity) else {
        return;
    };
    let write = if toggle.currently_driven {
        LeafWrite::ClearDriver {
            channel: Some(toggle.channel),
            restore_literal: toggle.restore_literal.clone(),
        }
    } else {
        LeafWrite::SetDriverExpr {
            channel: Some(toggle.channel),
            expr_source: toggle.seed_expr.clone(),
            mode: toggle.mode,
        }
    };
    b.emit_write(&mut commands, ev.entity, write, true);
}
