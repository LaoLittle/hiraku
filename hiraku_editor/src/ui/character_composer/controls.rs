//! Focus-safe mount-once + in-place reconciliation for [`PetalsScalarInput`], [`PetalsColorSwatch`],
//! anchored [`ColorPanelPopover`], and Unity-style 2px Override bar + `↺` Revert controls in the
//! Character Composer panel (Astra Review §7.2–7.7, §8, §9.1).

use bevy::{
    prelude::*,
    ui::InteractionDisabled,
    ui_widgets::Activate,
    window::RequestRedraw,
};
use hiraku_petals::{
    ColorPanelCancelled, ColorPanelChange, ColorPanelPopover, OverlayDismissReason,
    PetalsColorPanelProps, PetalsColorPanelState, PetalsColorSwatchProps, PetalsColorSwatchState,
    PetalsPalette, PetalsScalarInputProps, ScalarDraftChanged, ScalarEditCancelled,
    ScalarPrefixAccent, ScalarValueChange, ValidationState, dismiss_overlay,
    paint_widget_styles, spawn_color_panel_popover, spawn_color_swatch, spawn_scalar_input,
    sync_color_panel, sync_color_swatch_with_driver, sync_scalar_input,
};

use crate::model::EditorProject;
use crate::model::universal_inspector::ChannelMask;
use crate::theme::colors;
use crate::ui::character_preview::CharacterPreviewState;

use super::components::{
    ComposerColorRole, ComposerColorSlot, ComposerOverrideBar, ComposerOverrideRole,
    ComposerRevertButton, ComposerScalarRole, ComposerScalarSlot,
};
use super::state::CharacterComposerState;

#[derive(Component, Clone, Copy, Debug)]
pub(super) struct MountedComposerScalar {
    pub scalar_root: Entity,
}

#[derive(Component, Clone, Copy, Debug)]
pub(super) struct MountedComposerColorSwatch {
    pub swatch_root: Entity,
}

#[derive(Component, Clone, Copy, Debug)]
struct ActiveComposerColorPopover {
    swatch: Entity,
    role: ComposerColorRole,
}

/// Builds the authoritative [`PetalsScalarInputProps`] (with dual soft/hard bounds, spatial axis
/// `X`/`Y`/`Z` accents, units, and integer vs float stepping) for `role`.
pub(super) fn build_scalar_props_for_role(
    composer: &CharacterComposerState,
    role: &ComposerScalarRole,
) -> PetalsScalarInputProps {
    let has_doc = composer.doc.is_some();
    match role {
        ComposerScalarRole::CharScale => PetalsScalarInputProps::from_number(
            f64::from(composer.char_scale_val),
            true,
        )
        .with_bounds(Some(0.1), Some(3.0), Some(0.01), Some(16.0))
        .with_step(Some(0.01))
        .with_decimals(0, 3)
        .with_suffix("×")
        .with_disabled(!has_doc),

        ComposerScalarRole::CharOffsetAxis(axis) => {
            let idx = usize::from((*axis).min(1));
            let (lbl, accent) = if idx == 0 {
                ("X", ScalarPrefixAccent::X.color())
            } else {
                ("Y", ScalarPrefixAccent::Y.color())
            };
            PetalsScalarInputProps::from_number(f64::from(composer.char_offset_val[idx]), true)
                .with_bounds(Some(-2048.0), Some(2048.0), None, None)
                .with_step(Some(1.0))
                .with_decimals(0, 2)
                .with_prefix(lbl)
                .with_prefix_accent(Some(accent))
                .with_suffix("px")
                .with_disabled(!has_doc)
        }

        ComposerScalarRole::PartOffsetAxis(axis) => {
            let idx = usize::from((*axis).min(1));
            let (lbl, accent) = if idx == 0 {
                ("X", ScalarPrefixAccent::X.color())
            } else {
                ("Y", ScalarPrefixAccent::Y.color())
            };
            PetalsScalarInputProps::from_number(f64::from(composer.part_offset_val[idx]), true)
                .with_bounds(Some(-2048.0), Some(2048.0), None, None)
                .with_step(Some(1.0))
                .with_decimals(0, 2)
                .with_prefix(lbl)
                .with_prefix_accent(Some(accent))
                .with_suffix("px")
                .with_disabled(!has_doc)
        }

        ComposerScalarRole::PartLayer => PetalsScalarInputProps::from_number(
            f64::from(composer.part_layer_val),
            true,
        )
        .with_bounds(Some(-100.0), Some(200.0), None, None)
        .with_step(Some(1.0))
        .with_decimals(0, 2)
        .with_prefix("Z")
        .with_prefix_accent(Some(ScalarPrefixAccent::Z.color()))
        .with_disabled(!has_doc),

        ComposerScalarRole::PartScale => PetalsScalarInputProps::from_number(
            f64::from(composer.part_scale_val),
            true,
        )
        .with_bounds(Some(0.1), Some(3.0), Some(0.0), Some(16.0))
        .with_step(Some(0.01))
        .with_decimals(0, 3)
        .with_suffix("×")
        .with_disabled(!has_doc),

        ComposerScalarRole::PartPivotAxis(axis) => {
            let idx = usize::from((*axis).min(1));
            let (lbl, accent) = if idx == 0 {
                ("X", ScalarPrefixAccent::X.color())
            } else {
                ("Y", ScalarPrefixAccent::Y.color())
            };
            PetalsScalarInputProps::from_number(f64::from(composer.part_pivot_val[idx]), true)
                .with_bounds(Some(-2048.0), Some(2048.0), None, None)
                .with_step(Some(1.0))
                .with_decimals(0, 2)
                .with_prefix(lbl)
                .with_prefix_accent(Some(accent))
                .with_suffix("px")
                .with_disabled(!has_doc)
        }

        ComposerScalarRole::PartColorChannel(ch) => {
            let idx = usize::from((*ch).min(3));
            let lbl = ["R", "G", "B", "A"][idx];
            PetalsScalarInputProps::from_integer(i64::from(composer.part_color_rgba[idx]))
                .with_bounds(Some(0.0), Some(255.0), Some(0.0), Some(255.0))
                .with_integer(true)
                .with_step(Some(1.0))
                .with_prefix(lbl)
                .with_prefix_accent(None)
                .with_disabled(!has_doc)
        }

        ComposerScalarRole::PartRectChannel(ch) => {
            let idx = usize::from((*ch).min(3));
            let lbl = ["X", "Y", "W", "H"][idx];
            PetalsScalarInputProps::from_number(f64::from(composer.part_rect_val[idx]), true)
                .with_bounds(Some(0.0), Some(4096.0), Some(0.0), None)
                .with_step(Some(1.0))
                .with_decimals(0, 2)
                .with_prefix(lbl)
                .with_suffix("px")
                .with_disabled(!has_doc)
        }

        ComposerScalarRole::PartMaskRef => PetalsScalarInputProps::from_integer(i64::from(
            composer.part_mask_ref_val,
        ))
        .with_bounds(Some(0.0), Some(16.0), Some(0.0), Some(255.0))
        .with_integer(true)
        .with_step(Some(1.0))
        .with_disabled(!has_doc),

        ComposerScalarRole::DefaultFadeMs => {
            let ms = composer.default_fade_val.unwrap_or(180);
            PetalsScalarInputProps::from_integer(i64::from(ms))
                .with_bounds(Some(0.0), Some(2_000.0), Some(0.0), Some(60_000.0))
                .with_integer(true)
                .with_step(Some(10.0))
                .with_suffix("ms")
                .with_disabled(!has_doc)
        }

        ComposerScalarRole::MotionSpeed => PetalsScalarInputProps::from_number(
            f64::from(composer.motion_speed_val),
            true,
        )
        .with_bounds(Some(0.1), Some(3.0), Some(0.01), Some(16.0))
        .with_step(Some(0.05))
        .with_decimals(0, 2)
        .with_suffix("×")
        .with_disabled(!has_doc),

        ComposerScalarRole::TransEntryFadeMs => {
            let mut props = match composer.trans_entry_fade_val {
                Some(ms) => PetalsScalarInputProps::from_integer(i64::from(ms)),
                None => {
                    let mut p = PetalsScalarInputProps::new("", false);
                    p.placeholder = "auto".into();
                    p
                }
            };
            props = props
                .with_bounds(Some(0.0), Some(2_000.0), Some(0.0), Some(60_000.0))
                .with_integer(true)
                .with_step(Some(10.0))
                .with_suffix("ms")
                .with_disabled(!has_doc);
            props
        }

        ComposerScalarRole::TransExitFadeMs => {
            let mut props = match composer.trans_exit_fade_val {
                Some(ms) => PetalsScalarInputProps::from_integer(i64::from(ms)),
                None => {
                    let mut p = PetalsScalarInputProps::new("", false);
                    p.placeholder = "auto".into();
                    p
                }
            };
            props = props
                .with_bounds(Some(0.0), Some(2_000.0), Some(0.0), Some(60_000.0))
                .with_integer(true)
                .with_step(Some(10.0))
                .with_suffix("ms")
                .with_disabled(!has_doc);
            props
        }

        ComposerScalarRole::GltfCamDist => {
            let v = composer.gltf_cam_dist.trim().parse::<f64>().unwrap_or(2.2);
            PetalsScalarInputProps::from_number(v, true)
                .with_bounds(Some(0.5), Some(10.0), Some(0.05), Some(100.0))
                .with_step(Some(0.05))
                .with_decimals(0, 2)
                .with_suffix("m")
                .with_disabled(!has_doc)
        }

        ComposerScalarRole::GltfCamFov => {
            let v = composer.gltf_cam_fov.trim().parse::<f64>().unwrap_or(35.0);
            PetalsScalarInputProps::from_number(v, true)
                .with_bounds(Some(15.0), Some(90.0), Some(1.0), Some(175.0))
                .with_step(Some(0.5))
                .with_decimals(0, 1)
                .with_suffix("°")
                .with_disabled(!has_doc)
        }

        ComposerScalarRole::GltfCamLight => {
            let v = composer.gltf_cam_light.trim().parse::<f64>().unwrap_or(1.0);
            PetalsScalarInputProps::from_number(v, true)
                .with_bounds(Some(0.0), Some(5.0), Some(0.0), Some(100.0))
                .with_step(Some(0.05))
                .with_decimals(0, 2)
                .with_disabled(!has_doc)
        }

        ComposerScalarRole::GltfCamLookAxis(axis) => {
            let idx = usize::from((*axis).min(2));
            let raw = match idx {
                0 => &composer.gltf_cam_look_x,
                1 => &composer.gltf_cam_look_y,
                _ => &composer.gltf_cam_look_z,
            };
            let v = raw.trim().parse::<f64>().unwrap_or(if idx == 1 { 1.0 } else { 0.0 });
            let (lbl, accent) = match idx {
                0 => ("X", ScalarPrefixAccent::X.color()),
                1 => ("Y", ScalarPrefixAccent::Y.color()),
                _ => ("Z", ScalarPrefixAccent::Z.color()),
            };
            PetalsScalarInputProps::from_number(v, true)
                .with_bounds(Some(-10.0), Some(10.0), None, None)
                .with_step(Some(0.02))
                .with_decimals(0, 2)
                .with_prefix(lbl)
                .with_prefix_accent(Some(accent))
                .with_disabled(!has_doc)
        }

        ComposerScalarRole::GltfCamOffAxis(axis) => {
            let idx = usize::from((*axis).min(1));
            let raw = if idx == 0 {
                &composer.gltf_cam_off_x
            } else {
                &composer.gltf_cam_off_y
            };
            let v = raw.trim().parse::<f64>().unwrap_or(0.0);
            let (lbl, accent) = if idx == 0 {
                ("X", ScalarPrefixAccent::X.color())
            } else {
                ("Y", ScalarPrefixAccent::Y.color())
            };
            PetalsScalarInputProps::from_number(v, true)
                .with_bounds(Some(-2048.0), Some(2048.0), None, None)
                .with_step(Some(1.0))
                .with_decimals(0, 1)
                .with_prefix(lbl)
                .with_prefix_accent(Some(accent))
                .with_suffix("px")
                .with_disabled(!has_doc)
        }

        ComposerScalarRole::GltfCamResAxis(axis) => {
            let idx = usize::from((*axis).min(1));
            let raw = if idx == 0 {
                &composer.gltf_cam_res_w
            } else {
                &composer.gltf_cam_res_h
            };
            let v = raw.trim().parse::<i64>().unwrap_or(1024);
            let lbl = if idx == 0 { "W" } else { "H" };
            PetalsScalarInputProps::from_integer(v)
                .with_bounds(Some(256.0), Some(4_096.0), Some(16.0), Some(8_192.0))
                .with_integer(true)
                .with_step(Some(16.0))
                .with_prefix(lbl)
                .with_suffix("px")
                .with_disabled(!has_doc)
        }

        ComposerScalarRole::GltfToonOutline => PetalsScalarInputProps::from_number(
            f64::from(composer.gltf_toon_outline_val),
            true,
        )
        .with_bounds(Some(0.0), Some(4.0), Some(0.0), Some(32.0))
        .with_step(Some(0.05))
        .with_decimals(0, 2)
        .with_suffix("px")
        .with_disabled(!has_doc),

        ComposerScalarRole::GltfToonSoftness => PetalsScalarInputProps::from_number(
            f64::from(composer.gltf_toon_softness_val),
            true,
        )
        .with_bounds(Some(0.001), Some(0.25), Some(0.001), Some(1.0))
        .with_step(Some(0.005))
        .with_decimals(0, 3)
        .with_disabled(!has_doc),

        ComposerScalarRole::GltfMorphWeight { pose, morph } => {
            let w = composer
                .doc
                .as_ref()
                .and_then(|d| d.gltf.poses.get(pose))
                .and_then(|p| p.morphs.get(morph).copied())
                .unwrap_or(0.0);
            PetalsScalarInputProps::from_number(f64::from(w), true)
                .with_bounds(Some(0.0), Some(1.0), Some(0.0), Some(1.0))
                .with_step(Some(0.01))
                .with_decimals(0, 2)
                .with_disabled(!has_doc)
        }
    }
}

pub(super) fn color_swatch_params_for_role(
    composer: &CharacterComposerState,
    role: ComposerColorRole,
) -> ([f32; 4], bool, bool) {
    match role {
        ComposerColorRole::PartTintColor => {
            let c = composer.part_color_rgba;
            (
                [
                    f32::from(c[0]) / 255.0,
                    f32::from(c[1]) / 255.0,
                    f32::from(c[2]) / 255.0,
                    f32::from(c[3]) / 255.0,
                ],
                true,
                true,
            )
        }
        ComposerColorRole::GltfToonShadeColor => {
            let c = composer.gltf_toon_shade_rgb;
            ([c[0], c[1], c[2], 1.0], false, false)
        }
        ComposerColorRole::GltfToonOutlineColor => {
            let c = composer.gltf_toon_outline_rgb;
            ([c[0], c[1], c[2], 1.0], false, false)
        }
    }
}

/// Mounts or reconciles a [`PetalsScalarInput`] inside `slot_entity` without ever despawning an
/// existing control.
pub(super) fn mount_or_sync_scalar_slot(
    world: &mut World,
    slot_entity: Entity,
    role: ComposerScalarRole,
    props: PetalsScalarInputProps,
) {
    if let Some(existing) = world.get::<MountedComposerScalar>(slot_entity).copied()
        && world.get_entity(existing.scalar_root).is_ok()
    {
        sync_scalar_input(world, existing.scalar_root, &props);
        world.entity_mut(existing.scalar_root).insert(role);
        return;
    }

    let parts = spawn_scalar_input(world, slot_entity, props);
    world
        .entity_mut(parts.root)
        .insert(role)
        .observe(on_composer_scalar_value_change)
        .observe(on_composer_scalar_draft_changed)
        .observe(on_composer_scalar_cancelled);
    world.entity_mut(slot_entity).insert(MountedComposerScalar {
        scalar_root: parts.root,
    });
}

/// Mounts or reconciles a [`PetalsColorSwatch`] inside `slot_entity` without ever despawning an
/// existing swatch or closing an open [`ColorPanelPopover`].
pub(super) fn mount_or_sync_color_slot(
    world: &mut World,
    slot_entity: Entity,
    role: ComposerColorRole,
    rgba: [f32; 4],
    has_alpha: bool,
    disabled: bool,
) {
    let swatch_root = if let Some(existing) =
        world.get::<MountedComposerColorSwatch>(slot_entity).copied()
        && world.get_entity(existing.swatch_root).is_ok()
    {
        sync_color_swatch_with_driver(
            world,
            existing.swatch_root,
            rgba,
            has_alpha,
            false,
            false,
            disabled,
        );
        existing.swatch_root
    } else {
        let palette = world
            .get_resource::<PetalsPalette>()
            .copied()
            .unwrap_or_default();
        let parts = spawn_color_swatch(
            world,
            slot_entity,
            PetalsColorSwatchProps {
                rgba,
                has_alpha,
                show_hex: false,
                swatch_width: 24.0,
                swatch_height: 22.0,
                disabled,
                has_driven_channel: false,
            },
        );
        world
            .entity_mut(parts.root)
            .insert(role)
            .observe(on_composer_color_swatch_activate);
        paint_widget_styles(world, slot_entity, &palette);
        world
            .entity_mut(slot_entity)
            .insert(MountedComposerColorSwatch {
                swatch_root: parts.root,
            });
        parts.root
    };

    world.entity_mut(swatch_root).insert(role);

    // Keep any open ColorPanelPopover anchored to this swatch synced on external Undo/Redo.
    let ch_count = if has_alpha { 4 } else { 3 };
    let open_panels: Vec<Entity> = world
        .query::<&ColorPanelPopover>()
        .iter(world)
        .filter(|pop| pop.overlay.anchor == swatch_root)
        .map(|pop| pop.color_panel)
        .collect();
    for panel_root in open_panels {
        let differs = world
            .get::<PetalsColorPanelState>(panel_root)
            .is_some_and(|st| (0..ch_count).any(|i| (st.rgba[i] - rgba[i]).abs() > 0.008));
        if differs {
            sync_color_panel(world, panel_root, rgba);
        }
    }
}

/// Exclusive world system reconciling all static [`ComposerScalarSlot`]s, [`ComposerColorSlot`]s,
/// and 2px Unity-style Override bars + `↺` Revert buttons in-place.
pub(super) fn reconcile_composer_petals_controls(world: &mut World) {
    let any_new_slots = {
        let mut q_new_s = world.query_filtered::<Entity, Added<ComposerScalarSlot>>();
        let mut q_new_c = world.query_filtered::<Entity, Added<ComposerColorSlot>>();
        q_new_s.iter(world).next().is_some() || q_new_c.iter(world).next().is_some()
    };
    let dirty = world
        .get_resource::<CharacterComposerState>()
        .is_some_and(|c| c.controls_dirty);
    if !dirty && !any_new_slots {
        return;
    }

    if let Some(mut c) = world.get_resource_mut::<CharacterComposerState>() {
        c.controls_dirty = false;
    }

    let scalar_targets: Vec<(Entity, ComposerScalarRole, PetalsScalarInputProps)> = {
        if !world.contains_resource::<CharacterComposerState>() {
            return;
        }
        let slot_pairs: Vec<(Entity, ComposerScalarRole)> = world
            .query::<(Entity, &ComposerScalarSlot)>()
            .iter(world)
            .map(|(e, s)| (e, s.0.clone()))
            .collect();
        let composer = world.resource::<CharacterComposerState>();
        slot_pairs
            .into_iter()
            .map(|(e, role)| {
                let props = build_scalar_props_for_role(composer, &role);
                (e, role, props)
            })
            .collect()
    };

    for (slot_ent, role, props) in scalar_targets {
        if world.get_entity(slot_ent).is_ok() {
            mount_or_sync_scalar_slot(world, slot_ent, role, props);
        }
    }

    let color_targets: Vec<(Entity, ComposerColorRole, [f32; 4], bool, bool)> = {
        let slot_pairs: Vec<(Entity, ComposerColorRole)> = world
            .query::<(Entity, &ComposerColorSlot)>()
            .iter(world)
            .map(|(e, s)| (e, s.0))
            .collect();
        let composer = world.resource::<CharacterComposerState>();
        let disabled = composer.doc.is_none();
        slot_pairs
            .into_iter()
            .map(|(e, role)| {
                let (rgba, has_alpha, _) = color_swatch_params_for_role(composer, role);
                (e, role, rgba, has_alpha, disabled)
            })
            .collect()
    };

    for (slot_ent, role, rgba, has_alpha, disabled) in color_targets {
        if world.get_entity(slot_ent).is_ok() {
            mount_or_sync_color_slot(world, slot_ent, role, rgba, has_alpha, disabled);
        }
    }

    // Reconcile 2px Override indicator bars & `↺` Revert buttons.
    let overrides: Vec<(ComposerOverrideRole, bool)> = {
        let (Some(project), Some(composer)) = (
            world.get_resource::<EditorProject>(),
            world.get_resource::<CharacterComposerState>(),
        ) else {
            return;
        };
        [
            ComposerOverrideRole::CharScale,
            ComposerOverrideRole::CharOffset,
            ComposerOverrideRole::PartColor,
            ComposerOverrideRole::PartScale,
            ComposerOverrideRole::PartPivot,
            ComposerOverrideRole::DefaultFadeMs,
        ]
        .into_iter()
        .map(|r| (r, composer.is_role_overridden(project, r)))
        .collect()
    };

    let is_ov = |target: ComposerOverrideRole| -> bool {
        overrides
            .iter()
            .find_map(|(r, flag)| (*r == target).then_some(*flag))
            .unwrap_or(false)
    };

    let bar_entities: Vec<(Entity, ComposerOverrideRole)> = world
        .query::<(Entity, &ComposerOverrideBar)>()
        .iter(world)
        .map(|(e, b)| (e, b.0))
        .collect();
    for (ent, role) in bar_entities {
        let active = is_ov(role);
        if let Some(mut bg) = world.get_mut::<BackgroundColor>(ent) {
            bg.0 = if active {
                colors::TAB_ACTIVE_BORDER
            } else {
                Color::NONE
            };
        }
    }

    let rev_entities: Vec<(Entity, ComposerOverrideRole)> = world
        .query::<(Entity, &ComposerRevertButton)>()
        .iter(world)
        .map(|(e, b)| (e, b.0))
        .collect();
    for (ent, role) in rev_entities {
        let active = is_ov(role);
        if let Some(mut node) = world.get_mut::<Node>(ent) {
            node.display = if active { Display::Flex } else { Display::None };
        }
    }
}

// ---------------------------------------------------------------------------
// PetalsScalarInput & PetalsColorSwatch / ColorPanelPopover Observers
// ---------------------------------------------------------------------------

fn dispatch_composer_scalar_edit(
    role: &ComposerScalarRole,
    value: f64,
    raw_text: &str,
    committed: bool,
    project: &mut EditorProject,
    preview: &mut CharacterPreviewState,
    composer: &mut CharacterComposerState,
) {
    match role {
        ComposerScalarRole::CharScale => {
            let _ = composer.edit_character_scale(project, Some(preview), value, committed);
        }
        ComposerScalarRole::CharOffsetAxis(axis) => {
            let _ =
                composer.edit_character_offset_axis(project, Some(preview), *axis, value, committed);
        }
        ComposerScalarRole::PartOffsetAxis(axis) => {
            let _ = composer.edit_part_offset_axis(project, Some(preview), *axis, value, committed);
        }
        ComposerScalarRole::PartLayer => {
            let _ = composer.edit_part_layer(project, Some(preview), value, committed);
        }
        ComposerScalarRole::PartScale => {
            let _ = composer.edit_part_scale(project, Some(preview), value, committed);
        }
        ComposerScalarRole::PartPivotAxis(axis) => {
            let _ = composer.edit_part_pivot_axis(project, Some(preview), *axis, value, committed);
        }
        ComposerScalarRole::PartColorChannel(ch) => {
            let byte = value.round().clamp(0.0, 255.0) as u8;
            let mut next = composer.part_color_rgba;
            let idx = usize::from((*ch).min(3));
            next[idx] = byte;
            let _ = composer.edit_part_color_rgba(
                project,
                Some(preview),
                next,
                ChannelMask::for_channel(*ch),
                committed,
            );
        }
        ComposerScalarRole::PartRectChannel(ch) => {
            let _ = composer.edit_part_rect_channel(project, Some(preview), *ch, value, committed);
        }
        ComposerScalarRole::PartMaskRef => {
            let r = value.round().clamp(0.0, 255.0) as u8;
            let _ = composer.edit_part_mask_ref(project, Some(preview), r, committed);
        }
        ComposerScalarRole::DefaultFadeMs => {
            let ms = value.round().clamp(0.0, 60_000.0) as u32;
            let _ = composer.edit_default_fade_ms(project, Some(preview), ms, committed);
        }
        ComposerScalarRole::MotionSpeed => {
            let _ = composer.edit_motion_speed(project, Some(preview), value, committed);
        }
        ComposerScalarRole::TransEntryFadeMs => {
            composer.trans_entry_fade_val = if raw_text.trim().is_empty() {
                None
            } else {
                Some(value.round().clamp(0.0, 60_000.0) as u32)
            };
        }
        ComposerScalarRole::TransExitFadeMs => {
            composer.trans_exit_fade_val = if raw_text.trim().is_empty() {
                None
            } else {
                Some(value.round().clamp(0.0, 60_000.0) as u32)
            };
        }
        ComposerScalarRole::GltfCamDist => {
            let _ = composer.edit_gltf_camera_dist(project, Some(preview), value, committed);
        }
        ComposerScalarRole::GltfCamFov => {
            let _ = composer.edit_gltf_camera_fov(project, Some(preview), value, committed);
        }
        ComposerScalarRole::GltfCamLight => {
            let _ = composer.edit_gltf_camera_light(project, Some(preview), value, committed);
        }
        ComposerScalarRole::GltfCamLookAxis(axis) => {
            let _ =
                composer.edit_gltf_camera_look_axis(project, Some(preview), *axis, value, committed);
        }
        ComposerScalarRole::GltfCamOffAxis(axis) => {
            let _ = composer.edit_gltf_camera_offset_axis(
                project,
                Some(preview),
                *axis,
                value,
                committed,
            );
        }
        ComposerScalarRole::GltfCamResAxis(axis) => {
            let px_val = value.round().clamp(16.0, 8192.0) as u32;
            let _ = composer.edit_gltf_camera_resolution_axis(
                project,
                Some(preview),
                *axis,
                px_val,
                committed,
            );
        }
        ComposerScalarRole::GltfToonOutline => {
            let _ = composer.edit_gltf_toon_outline(project, Some(preview), value, committed);
        }
        ComposerScalarRole::GltfToonSoftness => {
            let _ = composer.edit_gltf_toon_softness(project, Some(preview), value, committed);
        }
        ComposerScalarRole::GltfMorphWeight { pose, morph } => {
            preview.selected_poses = vec![pose.clone()];
            let _ = composer.edit_gltf_morph_weight(
                project,
                Some(preview),
                pose,
                morph,
                value,
                committed,
            );
        }
    }
}

pub(super) fn on_composer_scalar_value_change(
    ev: On<ScalarValueChange>,
    q_roles: Query<&ComposerScalarRole, Without<InteractionDisabled>>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok(role) = q_roles.get(ev.entity) else {
        return;
    };
    let role = role.clone();
    dispatch_composer_scalar_edit(
        &role,
        ev.value,
        &ev.formatted,
        ev.committed,
        &mut project,
        &mut preview,
        &mut composer,
    );
    redraw.write(RequestRedraw);
}

pub(super) fn on_composer_scalar_draft_changed(
    ev: On<ScalarDraftChanged>,
    q_roles: Query<&ComposerScalarRole, Without<InteractionDisabled>>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if ev.validation != ValidationState::Valid {
        return;
    }
    let Ok(role) = q_roles.get(ev.entity) else {
        return;
    };
    if matches!(
        role,
        ComposerScalarRole::TransEntryFadeMs | ComposerScalarRole::TransExitFadeMs
    ) && ev.text.trim().is_empty()
    {
        let role = role.clone();
        dispatch_composer_scalar_edit(
            &role,
            0.0,
            "",
            false,
            &mut project,
            &mut preview,
            &mut composer,
        );
        return;
    }
    if let Ok(val) = ev.text.trim().parse::<f64>()
        && val.is_finite()
    {
        let role = role.clone();
        dispatch_composer_scalar_edit(
            &role,
            val,
            &ev.text,
            false,
            &mut project,
            &mut preview,
            &mut composer,
        );
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_composer_scalar_cancelled(
    ev: On<ScalarEditCancelled>,
    q_roles: Query<&ComposerScalarRole, Without<InteractionDisabled>>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if q_roles.get(ev.entity).is_ok() {
        composer.cancel_active_scrub(&mut project, Some(&mut preview));
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_composer_color_swatch_activate(
    ev: On<Activate>,
    q_swatches: Query<(&ComposerColorRole, &PetalsColorSwatchState), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    let swatch = ev.entity;
    let Ok((&role, state)) = q_swatches.get(swatch) else {
        return;
    };
    let initial_rgba = state.rgba;

    commands.queue(move |world: &mut World| {
        if world.get_entity(swatch).is_err() {
            return;
        }
        let existing_popovers: Vec<(Entity, Entity)> = world
            .query::<(Entity, &ColorPanelPopover)>()
            .iter(world)
            .map(|(ov_root, pop)| (ov_root, pop.overlay.anchor))
            .collect();
        let mut closed_same = false;
        for (ov_root, anchor) in existing_popovers {
            dismiss_overlay(world, ov_root, OverlayDismissReason::Programmatic);
            if anchor == swatch {
                closed_same = true;
            }
        }
        if closed_same {
            return;
        }

        let (rgba, has_alpha, is_byte_range) = world
            .get_resource::<CharacterComposerState>()
            .map(|c| color_swatch_params_for_role(c, role))
            .unwrap_or((initial_rgba, role == ComposerColorRole::PartTintColor, true));

        let popover = spawn_color_panel_popover(
            world,
            swatch,
            PetalsColorPanelProps {
                rgba,
                has_alpha,
                is_byte_range,
                locked_channels: [None, None, None, None],
            },
        );
        world
            .entity_mut(popover.color_panel)
            .insert(ActiveComposerColorPopover { swatch, role })
            .observe(on_composer_color_panel_change)
            .observe(on_composer_color_panel_cancelled);
    });
}

fn on_composer_color_panel_change(
    ev: On<ColorPanelChange>,
    q_popovers: Query<&ActiveComposerColorPopover>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok(link) = q_popovers.get(ev.entity) else {
        return;
    };
    let _ = link.swatch;
    let mask = ChannelMask::from_bits(ev.changed_mask);
    match link.role {
        ComposerColorRole::PartTintColor => {
            let bytes = [
                (ev.rgba[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                (ev.rgba[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                (ev.rgba[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                (ev.rgba[3].clamp(0.0, 1.0) * 255.0).round() as u8,
            ];
            let _ = composer.edit_part_color_rgba(
                &mut project,
                Some(&mut preview),
                bytes,
                mask,
                ev.committed,
            );
        }
        ComposerColorRole::GltfToonShadeColor => {
            let rgb = [
                ev.rgba[0].clamp(0.0, 1.0),
                ev.rgba[1].clamp(0.0, 1.0),
                ev.rgba[2].clamp(0.0, 1.0),
            ];
            let _ = composer.edit_gltf_toon_rgb_color(
                &mut project,
                Some(&mut preview),
                "shadeColor",
                rgb,
                mask,
                ev.committed,
            );
        }
        ComposerColorRole::GltfToonOutlineColor => {
            let rgb = [
                ev.rgba[0].clamp(0.0, 1.0),
                ev.rgba[1].clamp(0.0, 1.0),
                ev.rgba[2].clamp(0.0, 1.0),
            ];
            let _ = composer.edit_gltf_toon_rgb_color(
                &mut project,
                Some(&mut preview),
                "outlineColor",
                rgb,
                mask,
                ev.committed,
            );
        }
    }
    redraw.write(RequestRedraw);
}

fn on_composer_color_panel_cancelled(
    ev: On<ColorPanelCancelled>,
    q_popovers: Query<&ActiveComposerColorPopover>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if q_popovers.get(ev.entity).is_ok() {
        composer.cancel_active_scrub(&mut project, Some(&mut preview));
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_composer_revert_press(
    mut press: On<PointerPress>,
    q_rev: Query<&ComposerRevertButton>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(rev) = q_rev.get(press.event_target()) {
        let _ = composer.revert_override_role(&mut project, Some(&mut preview), rev.0);
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}
