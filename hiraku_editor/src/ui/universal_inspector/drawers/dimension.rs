//! Tier-2 Single-Row Dimension Drawer (`ValueDomain::Dimension` and `Optional<Dimension>`).
//!
//! Renders Hiraku 0.5.0 `Dim = Int | Float | Length` properties (`.width`, `.height`, `.size`,
//! `.minSize`, `.maxSize`, `.position`) as a single-row `[number] [fit|fill|px|%|vw|vh]` control
//! backed by [`hiraku_petals::PetalsDimensionInput`]:
//! - Honors [`DimensionConstraints`] (filtering allowed units and non-negative hard bounds).
//! - Collapses the numeric scalar field cleanly when `.fit` or `.fill` is active while remembering
//!   the last numeric value across unit switches.
//! - Distinguishes omitted/unset `Optional<Dimension>` values (`assigned: false`, `"Auto"`
//!   placeholder) from explicit `.fit` (`assigned: true`, unit pill `"Fit"`).
//! - Preserves verbatim raw numeric spelling (`320` vs `320.0`, `.px(320)` vs bare `320`) across
//!   reconciliations and round-trip edits.
//! - Handles `ReadValue::Mixed`, live drag scrubbing (`committed: false`), atomic commit
//!   (`committed: true`), `Escape` cancel (`CancelScrub`), and `PropertyRowShell`'s `fx` Driver +
//!   Revert chrome seamlessly.

use bevy::{prelude::*, ui::InteractionDisabled};
use hiraku_petals::{
    DEFAULT_SCALAR_MAX_DECIMALS, DimensionEditCancelled, DimensionUnitSelectorMode,
    DimensionValueChange, PetalsDimensionInputProps, PetalsDimensionUnit, spawn_dimension_input,
    sync_dimension_input,
};
use hiraku_schema::{DimensionConstraints, DimensionUnit, DimensionValue, PropertyLiteral};

use crate::model::universal_inspector::{LeafWrite, Presence, ReadValue};

use super::super::context::{UniversalControlBinding, UniversalRowSpec};
use super::super::row_shell::clear_children;

#[derive(Component, Clone, Copy, Debug)]
struct MountedDimensionDrawer {
    dim_root: Entity,
}

#[derive(Component, Clone, Copy, Debug)]
struct DimensionDrawerRole {
    constraints: DimensionConstraints,
}

/// Converts a schema [`DimensionUnit`] into a domain-free [`PetalsDimensionUnit`].
pub const fn schema_unit_to_petals(unit: DimensionUnit) -> PetalsDimensionUnit {
    match unit {
        DimensionUnit::Fit => PetalsDimensionUnit::Fit,
        DimensionUnit::Fill => PetalsDimensionUnit::Fill,
        DimensionUnit::Px => PetalsDimensionUnit::Px,
        DimensionUnit::Pct => PetalsDimensionUnit::Pct,
        DimensionUnit::Vw => PetalsDimensionUnit::Vw,
        DimensionUnit::Vh => PetalsDimensionUnit::Vh,
    }
}

/// Converts a [`PetalsDimensionUnit`] back into a schema [`DimensionUnit`].
pub const fn petals_unit_to_schema(unit: PetalsDimensionUnit) -> DimensionUnit {
    match unit {
        PetalsDimensionUnit::Fit => DimensionUnit::Fit,
        PetalsDimensionUnit::Fill => DimensionUnit::Fill,
        PetalsDimensionUnit::Px => DimensionUnit::Px,
        PetalsDimensionUnit::Pct => DimensionUnit::Pct,
        PetalsDimensionUnit::Vw => DimensionUnit::Vw,
        PetalsDimensionUnit::Vh => DimensionUnit::Vh,
    }
}

/// Extracts the verbatim numeric substring from a raw HKS dimension argument so raw spelling
/// (`"320"`, `"320.00"`, `".px(12.5)"`, `"Length.pct(80.0)"`) is preserved in the scalar display.
fn extract_raw_numeric_display(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(open) = trimmed.find('(')
        && trimmed.ends_with(')')
    {
        let inner = trimmed[open + 1..trimmed.len() - 1].trim();
        return (!inner.is_empty()).then(|| inner.to_owned());
    }
    match DimensionValue::parse_hks(trimmed) {
        Some(DimensionValue::Px(_)) => Some(trimmed.to_owned()),
        _ => None,
    }
}

/// Mounts or reconciles a single-row [`PetalsDimensionInput`] inside `slot`.
pub fn mount_or_reconcile_dimension_drawer(
    world: &mut World,
    slot: Entity,
    constraints: DimensionConstraints,
    optional: bool,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    controls_enabled: bool,
) {
    let authoring = spec.schema.numeric.map(|n| n.authoring);
    let hard_min = authoring
        .and_then(|a| a.hard_min)
        .or_else(|| (!constraints.allow_negative).then_some(0.0));
    let hard_max = authoring.and_then(|a| a.hard_max);
    let soft_min = authoring.and_then(|a| a.soft_min).or(hard_min);
    let soft_max = authoring.and_then(|a| a.soft_max);
    let step = authoring.map(|a| a.step).unwrap_or(1.0);
    let max_decimals = authoring
        .and_then(|a| a.precision)
        .unwrap_or(DEFAULT_SCALAR_MAX_DECIMALS);

    let allowed_units: Vec<PetalsDimensionUnit> = constraints
        .allowed_units()
        .into_iter()
        .map(schema_unit_to_petals)
        .collect();

    let is_mixed = matches!(spec.snapshot.value, ReadValue::Mixed);
    let raw_spelling = spec.snapshot.value.raw_spelling().map(str::to_owned);
    let effective_dim = spec
        .snapshot
        .value
        .effective_literal()
        .and_then(DimensionValue::from_property_literal);
    let is_omitted = optional
        && (spec.snapshot.presence == Presence::Absent
            || matches!(
                spec.snapshot.value.effective_literal(),
                None | Some(PropertyLiteral::Null)
            ));

    let mut props = if is_mixed {
        PetalsDimensionInputProps::new(PetalsDimensionUnit::Px, "")
            .with_placeholder("—")
            .with_assigned(false)
    } else if is_omitted {
        // Distinguish omitted `Optional<Dimension>` from explicit `.fit`: keep numeric Px unit
        // ready for immediate typing with `"Auto"` placeholder and `assigned: false`.
        PetalsDimensionInputProps::new(PetalsDimensionUnit::Px, "")
            .with_placeholder("Auto")
            .with_assigned(false)
    } else if let Some(dim) = effective_dim {
        let petals_unit = schema_unit_to_petals(dim.unit());
        if let Some(num) = dim.numeric_value() {
            let raw_num = raw_spelling
                .as_deref()
                .and_then(extract_raw_numeric_display);
            PetalsDimensionInputProps::from_number(petals_unit, num)
                .with_decimals(0, max_decimals)
                .with_raw_display_text(raw_num)
                .with_assigned(true)
        } else {
            // Keyword unit (`.fit` / `.fill`): collapse scalar field while keeping fallback numeric.
            let fallback_num = world
                .get::<MountedDimensionDrawer>(slot)
                .and_then(|m| world.get::<hiraku_petals::DimensionInputState>(m.dim_root))
                .map_or(0.0, |s| s.last_numeric_value);
            PetalsDimensionInputProps::keyword(petals_unit, fallback_num).with_assigned(true)
        }
    } else {
        PetalsDimensionInputProps::from_number(PetalsDimensionUnit::Px, 0.0)
            .with_decimals(0, max_decimals)
            .with_assigned(false)
    };

    props = props
        .with_allowed_units(allowed_units)
        .with_selector_mode(DimensionUnitSelectorMode::Dropdown)
        .with_bounds(soft_min, soft_max, hard_min, hard_max)
        .with_step(Some(step))
        .with_disabled(!controls_enabled);

    let dim_root = if let Some(existing) = world.get::<MountedDimensionDrawer>(slot).copied()
        && world.get_entity(existing.dim_root).is_ok()
    {
        sync_dimension_input(world, existing.dim_root, &props);
        existing.dim_root
    } else {
        clear_children(world, slot);
        let parts = spawn_dimension_input(world, slot, props);
        world
            .entity_mut(parts.root)
            .observe(on_dimension_value_change)
            .observe(on_dimension_edit_cancelled);
        world.entity_mut(slot).insert(MountedDimensionDrawer {
            dim_root: parts.root,
        });
        parts.root
    };

    world
        .entity_mut(dim_root)
        .insert((binding.clone(), DimensionDrawerRole { constraints }));
}

fn on_dimension_value_change(
    ev: On<DimensionValueChange>,
    q: Query<(&UniversalControlBinding, &DimensionDrawerRole), Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    let Ok((binding, role)) = q.get(ev.entity) else {
        return;
    };
    let unit = petals_unit_to_schema(ev.unit);
    if !role.constraints.allows_unit(unit) {
        return;
    }
    let num = ev.value.unwrap_or(0.0);
    if !num.is_finite() {
        return;
    }
    if !role.constraints.allow_negative && num < 0.0 {
        return;
    }
    let dim = DimensionValue::from_unit(unit, num);
    if role.constraints.validate_value(dim).is_err() {
        return;
    }
    binding.emit_write(
        &mut commands,
        ev.entity,
        LeafWrite::SetLiteral(PropertyLiteral::Dimension(dim)),
        ev.committed,
    );
}

fn on_dimension_edit_cancelled(
    ev: On<DimensionEditCancelled>,
    q: Query<&UniversalControlBinding, Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok(binding) = q.get(ev.entity) {
        binding.emit_cancel(&mut commands, ev.entity);
    }
}
