//! Focus-, IME-, Drag-Scrub-, and Popover-safe incremental form reconciler for Universal
//! Inspector surfaces (Astra Architecture Review §7.1, §9.1).
//!
//! Guarantees:
//! - Active [`EditableText`] inputs (focused or mid-IME composition `is_composing()`),
//! - Active [`PetalsScalarInput`] controls (`PressPending` / `Scrubbing` / `Editing`), and
//! - Anchor controls owning an open [`OverlayStack`] popover (`PetalsColorPanel`, `Dropdown`)
//!
//! are **never** despawned or re-seeded mid-interaction; instead their [`InteractionToken`]
//! (`form_generation`) and row chrome update in-place while structural replacement defers cleanly
//! to [`PendingUniversalReconcile`] until focus/scrub/popover finishes!

use std::collections::HashMap;

use bevy::{input_focus::InputFocus, prelude::*, text::EditableText};
use hiraku_petals::{
    CollapsibleSection, Overlay, OverlayStack, PetalsDimensionParts, PetalsScalarParts,
    SectionParts,
    controls::helpers::{is_within, set_disabled, visible},
    is_dimension_input_active, is_scalar_input_active, spawn_collapsible_section,
};

use crate::model::universal_inspector::PropertyAddress;

use super::context::{SchemaCatalog, UniversalCatalogResolver, UniversalRowSpec};
use super::registry::PropertyDrawerRegistry;
use super::row_shell::PropertyRowShell;

/// One categorized section inside a [`UniversalFormSpec`].
#[derive(Clone, Debug)]
pub struct UniversalSectionSpec {
    pub id: String,
    pub title: Option<String>,
    /// `None` means non-collapsible headerless section; `Some(default_expanded)` makes it
    /// collapsible with that initial expansion state.
    pub collapsible: Option<bool>,
    pub rows: Vec<UniversalRowSpec>,
}

impl UniversalSectionSpec {
    pub fn flat(id: impl Into<String>, rows: Vec<UniversalRowSpec>) -> Self {
        Self {
            id: id.into(),
            title: None,
            collapsible: None,
            rows,
        }
    }

    pub fn collapsible(
        id: impl Into<String>,
        title: impl Into<String>,
        default_expanded: bool,
        rows: Vec<UniversalRowSpec>,
    ) -> Self {
        Self {
            id: id.into(),
            title: Some(title.into()),
            collapsible: Some(default_expanded),
            rows,
        }
    }
}

/// Complete multi-section form specification reconciled onto a single `form_root` entity.
#[derive(Clone, Debug, Default)]
pub struct UniversalFormSpec {
    pub form_generation: u64,
    pub sections: Vec<UniversalSectionSpec>,
    pub schemas: SchemaCatalog,
}

/// Persistent reconciliation state stored on a `form_root` entity across incremental updates.
#[derive(Component, Default)]
pub struct UniversalFormState {
    pub form_generation: u64,
    pub sections: HashMap<String, SectionParts>,
    pub rows: HashMap<PropertyAddress, Entity>,
}

/// Deferred reconciliation queued on `form_root` whenever an active text edit, IME composition,
/// scalar scrub, or open popover temporarily protected a row from structural replacement.
#[derive(Component)]
pub struct PendingUniversalReconcile {
    pub blocking_row: Entity,
    pub event_target: Entity,
    pub pending_spec: UniversalFormSpec,
}

/// Returns `true` if `row_entity` currently contains:
/// 1. The focused [`EditableText`] entity,
/// 2. Any [`EditableText`] currently composing IME text (`is_composing()`),
/// 3. Any [`PetalsScalarInput`] actively pressed, scrubbing, or editing (`is_scalar_input_active`),
/// 4. Any control anchoring an open [`Overlay`] in [`OverlayStack`].
pub fn is_universal_row_active(world: &World, row_entity: Entity) -> bool {
    if world.get_entity(row_entity).is_err() {
        return false;
    }

    if let Some(focused) = world.get_resource::<InputFocus>().and_then(InputFocus::get)
        && world.get::<EditableText>(focused).is_some()
        && is_within(world, focused, row_entity)
    {
        return true;
    }

    if let Some(stack) = world.get_resource::<OverlayStack>() {
        for entry in &stack.entries {
            if let Some(ov) = world.get::<Overlay>(entry.entity)
                && world.get_entity(ov.anchor).is_ok()
                && is_within(world, ov.anchor, row_entity)
            {
                return true;
            }
        }
    }

    let mut subtree = vec![row_entity];
    while let Some(ent) = subtree.pop() {
        if let Some(children) = world.get::<Children>(ent) {
            subtree.extend(children.iter());
        }
        if let Some(ed) = world.get::<EditableText>(ent)
            && ed.is_composing()
        {
            return true;
        }
        if world.get::<PetalsScalarParts>(ent).is_some() && is_scalar_input_active(world, ent) {
            return true;
        }
        if world.get::<PetalsDimensionParts>(ent).is_some() && is_dimension_input_active(world, ent)
        {
            return true;
        }
    }

    false
}

/// Incrementally mounts or reconciles `form` onto `form_root` while preserving focus, IME state,
/// active drag scrubs, open popovers, and collapsible section expansion states.
pub fn mount_or_reconcile_universal_form(
    world: &mut World,
    form_root: Entity,
    form: UniversalFormSpec,
) {
    mount_or_reconcile_universal_form_with_target(world, form_root, form_root, form);
}

/// Incrementally mounts or reconciles `form` onto `form_root`, targeting emitted
/// [`super::UniversalPropertyEdited`] and [`super::UniversalJumpToSourceRequested`] entity events
/// at `event_target` (so enclosing Layer-4 `InvocationInspector`, `StructInspector`, and
/// `StatementFrame` roots receive all child row events directly).
pub fn mount_or_reconcile_universal_form_with_target(
    world: &mut World,
    form_root: Entity,
    event_target: Entity,
    form: UniversalFormSpec,
) {
    let registry = world
        .get_resource::<PropertyDrawerRegistry>()
        .cloned()
        .unwrap_or_default();
    let catalog = world
        .get_resource::<UniversalCatalogResolver>()
        .cloned()
        .unwrap_or_default();

    let mut old = world
        .entity_mut(form_root)
        .take::<UniversalFormState>()
        .unwrap_or_default();
    world
        .entity_mut(form_root)
        .remove::<PendingUniversalReconcile>();

    let mut next_state = UniversalFormState {
        form_generation: form.form_generation,
        ..Default::default()
    };
    let mut section_roots = Vec::with_capacity(form.sections.len());
    let mut deferred_blocking_row: Option<Entity> = None;

    for section in &form.sections {
        let parts = old.sections.remove(&section.id).unwrap_or_else(|| {
            spawn_collapsible_section(
                world,
                form_root,
                &section.id,
                section.title.as_deref().unwrap_or(""),
                section.collapsible.unwrap_or(true),
            )
        });

        if let Some(mut title_txt) = world.get_mut::<Text>(parts.title) {
            title_txt.0 = section.title.clone().unwrap_or_default();
        }
        let is_collapsible = section.collapsible.is_some();
        if let Some(mut header_node) = world.get_mut::<Node>(parts.header) {
            header_node.display = visible(is_collapsible || section.title.is_some());
        }
        if let Some(mut arrow_node) = world.get_mut::<Node>(parts.arrow) {
            arrow_node.display = visible(is_collapsible);
        }
        set_disabled(world, parts.header, !is_collapsible);
        if !is_collapsible {
            if let Some(mut cs) = world.get_mut::<CollapsibleSection>(parts.root) {
                cs.expanded = true;
            }
            if let Some(mut body_node) = world.get_mut::<Node>(parts.body) {
                body_node.display = Display::Flex;
            }
        }

        let mut body_rows = Vec::with_capacity(section.rows.len());
        for row_spec in &section.rows {
            let existing = old.rows.remove(&row_spec.address);
            let resolved_tier =
                registry.resolve(&row_spec.schema, &row_spec.snapshot, &form.schemas);
            let is_tier5 =
                matches!(resolved_tier, super::registry::DrawerTier::Tier5SafeFallback { .. });
            let row_can_edit = !is_tier5
                && row_spec.conditions.are_controls_enabled()
                && row_spec.snapshot.capabilities.can_write;
            let active = row_can_edit && existing.is_some_and(|e| is_universal_row_active(world, e));
            if active && let Some(e) = existing {
                deferred_blocking_row = Some(e);
            }
            let mounted_row = PropertyRowShell::mount_or_reconcile(
                world,
                parts.body,
                event_target,
                existing,
                row_spec,
                &registry,
                &form.schemas,
                &catalog,
                active,
            );
            body_rows.push(mounted_row.root);
            next_state
                .rows
                .insert(row_spec.address.clone(), mounted_row.root);
        }

        sync_child_order(world, parts.body, &body_rows);
        section_roots.push(parts.root);
        next_state.sections.insert(section.id.clone(), parts);
    }

    // Any removed row that is still actively focused/scrubbing stays alive temporarily until idle.
    for (addr, orphan_row) in old.rows {
        if is_universal_row_active(world, orphan_row) {
            deferred_blocking_row = Some(orphan_row);
            world.entity_mut(form_root).add_child(orphan_row);
            section_roots.push(orphan_row);
            next_state.rows.insert(addr, orphan_row);
        } else if world.get_entity(orphan_row).is_ok() {
            world.despawn(orphan_row);
        }
    }

    for (_, orphan_section) in old.sections {
        if world.get_entity(orphan_section.root).is_ok() {
            world.despawn(orphan_section.root);
        }
    }

    sync_child_order(world, form_root, &section_roots);
    world.entity_mut(form_root).insert(next_state);

    if let Some(blocking_row) = deferred_blocking_row {
        world
            .entity_mut(form_root)
            .insert(PendingUniversalReconcile {
                blocking_row,
                event_target,
                pending_spec: form,
            });
    }
}

fn sync_child_order(world: &mut World, parent: Entity, desired: &[Entity]) {
    if world
        .get::<Children>(parent)
        .is_none_or(|cur| cur.as_ref() != desired)
    {
        world.entity_mut(parent).replace_children(desired);
    }
}

/// System registered by [`super::UniversalInspectorPlugin`] that replays deferred reconciliations
/// as soon as the blocking focus, IME composition, drag scrub, or anchored popover finishes.
pub fn retry_pending_universal_forms(
    q_pending: Query<(Entity, &PendingUniversalReconcile)>,
    mut commands: Commands,
) {
    let candidates: Vec<(Entity, Entity)> = q_pending
        .iter()
        .map(|(root, p)| (root, p.blocking_row))
        .collect();
    for (form_root, blocking_row) in candidates {
        commands.queue(move |world: &mut World| {
            if world.get_entity(form_root).is_err() {
                return;
            }
            if is_universal_row_active(world, blocking_row) {
                return;
            }
            if let Ok(mut ent) = world.get_entity_mut(form_root)
                && let Some(pending) = ent.take::<PendingUniversalReconcile>()
            {
                mount_or_reconcile_universal_form_with_target(
                    world,
                    form_root,
                    pending.event_target,
                    pending.pending_spec,
                );
            }
        });
    }
}
