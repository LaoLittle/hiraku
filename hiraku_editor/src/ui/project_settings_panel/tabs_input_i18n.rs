//! Focus-safe Tier-1 custom drawers for `settings.hson` `gamepadNavigation`
//! (`Disabled` / `Enabled (Default)` / `Custom Table`) and `localization`
//! (`Disabled` / `Enabled` + `original` & `languages`).

use std::collections::HashMap;

use hiraku_petals::{
    BorderToken, PetalsPalette, RADIUS, SurfaceToken, WidgetStyle,
    controls::helpers::{column, set_disabled, visible},
    paint_widget_styles,
};
use hiraku_schema::PropertyLiteral;

use super::*;
use crate::ui::universal_inspector::{
    DrawerMountContext, PropertyRowShell, is_universal_row_active,
};

// ============================================================================
// 1. `gamepadNavigation` Custom Drawer (`Disabled` | `Enabled` | `Custom`)
// ============================================================================

#[derive(Component)]
struct MountedGamepadNavDrawer {
    mode_chips: Entity,
    custom_box: Entity,
    child_rows: HashMap<PropertyAddress, Entity>,
}

#[derive(Component, Clone)]
struct GamepadModeBinding {
    binding: UniversalControlBinding,
    is_explicit: bool,
}

pub(super) fn default_gamepad_record_literal() -> PropertyLiteral {
    let mut rec = hiraku_script::IndexMap::new();
    rec.insert("nintendoConfirmEast".into(), PropertyLiteral::bool(false));
    rec.insert("leftTriggerConfirms".into(), PropertyLiteral::bool(false));
    rec.insert("rightTriggerSkips".into(), PropertyLiteral::bool(false));
    rec.insert("cardinalNavigation".into(), PropertyLiteral::bool(false));
    rec.insert("stickThreshold".into(), PropertyLiteral::float(0.95));
    rec.insert("repeatIntervalMs".into(), PropertyLiteral::int(70));
    PropertyLiteral::Record(rec)
}

pub(super) fn mount_or_reconcile_gamepad_navigation_drawer(
    world: &mut World,
    slot: Entity,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    let active_mode = match spec.snapshot.value.effective_literal() {
        Some(PropertyLiteral::Record(_)) if spec.snapshot.presence == Presence::Explicit => {
            "custom"
        }
        Some(PropertyLiteral::Bool(true)) => "default",
        _ => "disabled",
    };

    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let mut mounted = if let Some(existing) = world
        .entity_mut(slot)
        .take::<MountedGamepadNavDrawer>()
        && world.get_entity(existing.mode_chips).is_ok()
        && world.get_entity(existing.custom_box).is_ok()
    {
        existing
    } else {
        clear_slot_children(world, slot);
        let outer = world
            .spawn((
                ChildOf(slot),
                Node {
                    width: percent(100.0),
                    flex_grow: 1.0,
                    ..column()
                },
            ))
            .id();
        let options = [
            SegmentOption {
                id: "disabled".into(),
                label: "Disabled".into(),
                icon: None,
                disabled: !ctx.controls_enabled,
            },
            SegmentOption {
                id: "default".into(),
                label: "Enabled (Default)".into(),
                icon: None,
                disabled: !ctx.controls_enabled,
            },
            SegmentOption {
                id: "custom".into(),
                label: "Custom Table".into(),
                icon: None,
                disabled: !ctx.controls_enabled,
            },
        ];
        let mode_chips = spawn_segmented_chips(world, outer, active_mode, &options);
        world.entity_mut(mode_chips).observe(
            |ev: On<SegmentSelected>,
             q: Query<&GamepadModeBinding>,
             mut commands: Commands| {
                let Ok(gb) = q.get(ev.entity) else {
                    return;
                };
                match ev.selected_id.as_str() {
                    "disabled" => {
                        if gb.is_explicit {
                            gb.binding.emit_revert(&mut commands, ev.entity);
                        }
                    }
                    "default" => {
                        gb.binding.emit_write(
                            &mut commands,
                            ev.entity,
                            LeafWrite::SetLiteral(PropertyLiteral::bool(true)),
                            true,
                        );
                    }
                    "custom" => {
                        gb.binding.emit_write(
                            &mut commands,
                            ev.entity,
                            LeafWrite::SetLiteral(default_gamepad_record_literal()),
                            true,
                        );
                    }
                    _ => {}
                }
            },
        );
        let custom_box = world
            .spawn((
                ChildOf(outer),
                Node {
                    width: percent(100.0),
                    padding: UiRect::all(px(6.0)),
                    border: UiRect::all(px(1.0)),
                    border_radius: BorderRadius::all(px(RADIUS)),
                    ..column()
                },
                WidgetStyle::frame(SurfaceToken::Card, BorderToken::Card),
            ))
            .id();
        MountedGamepadNavDrawer {
            mode_chips,
            custom_box,
            child_rows: HashMap::new(),
        }
    };

    set_segment_selection(world, mounted.mode_chips, active_mode);
    if let Some(children) = world
        .get::<Children>(mounted.mode_chips)
        .map(|c| c.to_vec())
    {
        for chip in children {
            set_disabled(world, chip, !ctx.controls_enabled);
        }
    }
    world.entity_mut(mounted.mode_chips).insert(GamepadModeBinding {
        binding: binding.clone(),
        is_explicit: spec.snapshot.presence == Presence::Explicit,
    });

    let show_custom = active_mode == "custom";
    if let Some(mut box_node) = world.get_mut::<Node>(mounted.custom_box) {
        box_node.display = visible(show_custom);
    }
    reconcile_child_rows_into(
        world,
        mounted.custom_box,
        if show_custom { &spec.child_rows } else { &[] },
        &mut mounted.child_rows,
        ctx,
    );

    paint_widget_styles(world, slot, &palette);
    world.entity_mut(slot).insert(mounted);
}

// ============================================================================
// 2. `localization` Custom Drawer (`Disabled` | `Enabled` + `original` & `languages`)
// ============================================================================

#[derive(Component)]
struct MountedLocalizationDrawer {
    mode_chips: Entity,
    fields_box: Entity,
    child_rows: HashMap<PropertyAddress, Entity>,
}

#[derive(Component, Clone)]
struct LocalizationModeBinding {
    binding: UniversalControlBinding,
    currently_enabled: bool,
}

pub(super) fn default_localization_record_literal() -> PropertyLiteral {
    let mut en = hiraku_script::IndexMap::new();
    en.insert("id".into(), PropertyLiteral::string("en"));
    en.insert("name".into(), PropertyLiteral::string("English"));

    let mut loc = hiraku_script::IndexMap::new();
    loc.insert("original".into(), PropertyLiteral::string("en"));
    loc.insert(
        "languages".into(),
        PropertyLiteral::List(vec![PropertyLiteral::Record(en)]),
    );
    PropertyLiteral::Record(loc)
}

pub(super) fn mount_or_reconcile_localization_drawer(
    world: &mut World,
    slot: Entity,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    let enabled = spec.snapshot.presence == Presence::Explicit
        && matches!(
            spec.snapshot.value.effective_literal(),
            Some(PropertyLiteral::Record(_))
        );
    let active_mode = if enabled { "enabled" } else { "disabled" };

    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let mut mounted = if let Some(existing) = world
        .entity_mut(slot)
        .take::<MountedLocalizationDrawer>()
        && world.get_entity(existing.mode_chips).is_ok()
        && world.get_entity(existing.fields_box).is_ok()
    {
        existing
    } else {
        clear_slot_children(world, slot);
        let outer = world
            .spawn((
                ChildOf(slot),
                Node {
                    width: percent(100.0),
                    flex_grow: 1.0,
                    ..column()
                },
            ))
            .id();
        let options = [
            SegmentOption {
                id: "disabled".into(),
                label: "Disabled".into(),
                icon: None,
                disabled: !ctx.controls_enabled,
            },
            SegmentOption {
                id: "enabled".into(),
                label: "Enabled".into(),
                icon: None,
                disabled: !ctx.controls_enabled,
            },
        ];
        let mode_chips = spawn_segmented_chips(world, outer, active_mode, &options);
        world.entity_mut(mode_chips).observe(
            |ev: On<SegmentSelected>,
             q: Query<&LocalizationModeBinding>,
             mut commands: Commands| {
                let Ok(lb) = q.get(ev.entity) else {
                    return;
                };
                match ev.selected_id.as_str() {
                    "disabled" if lb.currently_enabled => {
                        lb.binding.emit_revert(&mut commands, ev.entity);
                    }
                    "enabled" if !lb.currently_enabled => {
                        lb.binding.emit_write(
                            &mut commands,
                            ev.entity,
                            LeafWrite::SetLiteral(default_localization_record_literal()),
                            true,
                        );
                    }
                    _ => {}
                }
            },
        );
        let fields_box = world
            .spawn((
                ChildOf(outer),
                Node {
                    width: percent(100.0),
                    padding: UiRect::all(px(6.0)),
                    border: UiRect::all(px(1.0)),
                    border_radius: BorderRadius::all(px(RADIUS)),
                    ..column()
                },
                WidgetStyle::frame(SurfaceToken::Card, BorderToken::Card),
            ))
            .id();
        MountedLocalizationDrawer {
            mode_chips,
            fields_box,
            child_rows: HashMap::new(),
        }
    };

    set_segment_selection(world, mounted.mode_chips, active_mode);
    if let Some(children) = world
        .get::<Children>(mounted.mode_chips)
        .map(|c| c.to_vec())
    {
        for chip in children {
            set_disabled(world, chip, !ctx.controls_enabled);
        }
    }
    world
        .entity_mut(mounted.mode_chips)
        .insert(LocalizationModeBinding {
            binding: binding.clone(),
            currently_enabled: enabled,
        });

    if let Some(mut box_node) = world.get_mut::<Node>(mounted.fields_box) {
        box_node.display = visible(enabled);
    }
    reconcile_child_rows_into(
        world,
        mounted.fields_box,
        if enabled { &spec.child_rows } else { &[] },
        &mut mounted.child_rows,
        ctx,
    );

    paint_widget_styles(world, slot, &palette);
    world.entity_mut(slot).insert(mounted);
}

fn clear_slot_children(world: &mut World, parent: Entity) {
    let children = world
        .get::<Children>(parent)
        .map(|c| c.to_vec())
        .unwrap_or_default();
    for ch in children {
        if world.get_entity(ch).is_ok() {
            world.despawn(ch);
        }
    }
}

fn reconcile_child_rows_into(
    world: &mut World,
    container: Entity,
    specs: &[UniversalRowSpec],
    existing_map: &mut HashMap<PropertyAddress, Entity>,
    ctx: &mut DrawerMountContext<'_>,
) {
    let mut old_rows = std::mem::take(existing_map);
    let mut ordered = Vec::with_capacity(specs.len());

    for child_spec in specs {
        let prev = old_rows.remove(&child_spec.address);
        let active = prev.is_some_and(|e| is_universal_row_active(world, e));
        let row = PropertyRowShell::mount_or_reconcile(
            world,
            container,
            ctx.form_root,
            prev,
            child_spec,
            ctx.registry,
            ctx.schemas,
            ctx.catalog,
            active,
        );
        ordered.push(row.root);
        existing_map.insert(child_spec.address.clone(), row.root);
    }

    for (addr, orphan) in old_rows {
        if is_universal_row_active(world, orphan) {
            ordered.push(orphan);
            existing_map.insert(addr, orphan);
        } else if world.get_entity(orphan).is_ok() {
            world.despawn(orphan);
        }
    }

    if world
        .get::<Children>(container)
        .is_none_or(|cur| cur.as_ref() != ordered.as_slice())
    {
        world.entity_mut(container).replace_children(&ordered);
    }
}
