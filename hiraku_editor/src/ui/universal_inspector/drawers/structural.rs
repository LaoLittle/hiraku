//! Tier-4 Recursive Structural Drawers (`Struct` / `LayoutHint::Inline`, `List` / `OrderedList`
//! with stable `StableItemId` & `EditAnchor` tokens, `Map`, `Optional` nullable toggle, and
//! polymorphic `Union` & payload `Enum` variant selectors preserving per-variant drafts in
//! `SessionDraftCache`).

use std::collections::HashMap;

use bevy::{
    prelude::*,
    text::EditableText,
    ui::InteractionDisabled,
    ui_widgets::Activate,
};
use hiraku_petals::{
    BorderToken, DropdownOption, DropdownSelected, DropdownSpec, Icon, Overlay,
    OverlayDismissReason, OverlayStack, PetalsPalette, RADIUS, SMALL_SIZE, SegmentOption,
    SegmentSelected, SurfaceToken, TextToken, WidgetStyle,
    controls::helpers::{
        button, column, frame, glyph, horizontal, label, set_disabled, widget_font,
    },
    dismiss_overlay, paint_widget_styles, set_segment_selection, spawn_dropdown_overlay,
    spawn_segmented_chips, spawn_text_field,
};
use hiraku_schema::{
    EnumSchemaRef, LayoutHint, PropertyLiteral, PropertySchema, StructSchemaRef, ValueDomain,
};

use crate::model::universal_inspector::{
    LeafWrite, PathSegment, PropertyAddress, ReadValue, StableItemId,
};

use super::super::context::{
    UniversalControlBinding, UniversalRowSpec, UniversalTooltip, default_literal_for_schema,
    select_active_union_member,
};
use super::super::reconcile::is_universal_row_active;
use super::super::registry::{DrawerMountContext, StructuralDrawerKind};
use super::super::row_shell::{PropertyRowShell, clear_children};

/// Marker component placed on the nested container of a `ValueDomain::Struct` drawer.
#[derive(Component, Clone, Debug)]
pub struct UniversalStructFieldsContainer {
    pub schema_ref: StructSchemaRef,
    pub inline: bool,
}

/// Marker component placed on a `List` or `FluentCardinality::OrderedList` collection widget.
#[derive(Component, Clone, Debug)]
pub struct UniversalOrderedListWidget {
    pub item_count: usize,
}

/// Marker component placed on each item row inside a [`UniversalOrderedListWidget`], carrying its
/// session-stable [`StableItemId`] so delayed UI events never target a shifted neighbour.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct UniversalOrderedListItemRow {
    pub index: usize,
    pub stable_item_id: Option<StableItemId>,
}

/// Marker component placed on the variant selector of a `Union` or payload `Enum` drawer.
#[derive(Component, Clone, Debug)]
pub struct UniversalVariantSelector {
    pub active_variant: String,
}

/// Marker component placed on the new-key text input of a `ValueDomain::Map` drawer.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct UniversalMapKeyInput;

/// Marker component placed on the `+ Add Entry` button of a `ValueDomain::Map` drawer.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct UniversalMapAddButton;

pub fn mount_or_reconcile_structural_drawer(
    world: &mut World,
    slot: Entity,
    kind: &StructuralDrawerKind,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    match kind {
        StructuralDrawerKind::Struct(struct_ref) => {
            mount_or_reconcile_struct_drawer(world, slot, struct_ref, spec, ctx);
        }
        StructuralDrawerKind::List => {
            mount_or_reconcile_list_drawer(world, slot, spec, binding, ctx);
        }
        StructuralDrawerKind::Map => {
            mount_or_reconcile_map_drawer(world, slot, spec, binding, ctx);
        }
        StructuralDrawerKind::Optional => {
            mount_or_reconcile_optional_drawer(world, slot, spec, binding, ctx);
        }
        StructuralDrawerKind::Union => {
            mount_or_reconcile_union_drawer(world, slot, spec, binding, ctx);
        }
        StructuralDrawerKind::PayloadEnum(enum_ref) => {
            mount_or_reconcile_payload_enum_drawer(world, slot, enum_ref, spec, binding, ctx);
        }
    }
}

// ============================================================================
// 1. Struct / LayoutHint::Inline Drawer
// ============================================================================

#[derive(Component, Default)]
struct MountedChildRowsState {
    container: Option<Entity>,
    inline: bool,
    rows: HashMap<PropertyAddress, Entity>,
}

fn mount_or_reconcile_struct_drawer(
    world: &mut World,
    slot: Entity,
    struct_ref: &StructSchemaRef,
    spec: &UniversalRowSpec,
    ctx: &mut DrawerMountContext<'_>,
) {
    let inline = spec.schema.meta.layout == LayoutHint::Inline;
    let Some(struct_schema) = ctx.schemas.resolve_struct(struct_ref).cloned() else {
        return;
    };

    let child_specs: Vec<UniversalRowSpec> = if !spec.child_rows.is_empty() {
        spec.child_rows.clone()
    } else {
        synthesize_struct_child_specs(spec, &struct_schema)
    };

    reconcile_nested_row_list(
        world,
        slot,
        inline,
        Some(UniversalStructFieldsContainer {
            schema_ref: struct_ref.clone(),
            inline,
        }),
        &child_specs,
        ctx,
    );
}

fn synthesize_struct_child_specs(
    parent_spec: &UniversalRowSpec,
    struct_schema: &hiraku_schema::StructSchema,
) -> Vec<UniversalRowSpec> {
    let record_map = match parent_spec.snapshot.value.effective_literal() {
        Some(PropertyLiteral::Record(map)) => Some(map),
        _ => None,
    };
    struct_schema
        .fields
        .iter()
        .map(|field| {
            let child_addr = parent_spec
                .address
                .child(PathSegment::Field(field.name.clone()));
            let mut snap = parent_spec.snapshot.clone();
            snap.anchor = None;
            snap.value = if let Some(val) = record_map.and_then(|m| m.get(&field.name)) {
                ReadValue::Literal {
                    value: val.clone(),
                    raw_spelling: None,
                }
            } else {
                ReadValue::Omitted {
                    effective_default: field.default_const.clone(),
                }
            };
            UniversalRowSpec::new(child_addr, field.property.clone(), snap)
                .with_token(parent_spec.token)
        })
        .collect()
}

fn reconcile_nested_row_list(
    world: &mut World,
    slot: Entity,
    inline: bool,
    marker: Option<UniversalStructFieldsContainer>,
    child_specs: &[UniversalRowSpec],
    ctx: &mut DrawerMountContext<'_>,
) {
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let mut old_state = world
        .entity_mut(slot)
        .take::<MountedChildRowsState>()
        .unwrap_or_default();

    let container = if let Some(c) = old_state.container
        && old_state.inline == inline
        && world.get_entity(c).is_ok()
    {
        c
    } else {
        clear_children(world, slot);
        old_state.rows.clear();
        let node = if inline {
            Node {
                flex_grow: 1.0,
                flex_wrap: FlexWrap::Wrap,
                ..horizontal()
            }
        } else {
            Node {
                width: percent(100.0),
                flex_grow: 1.0,
                padding: UiRect::all(px(6.0)),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(RADIUS)),
                ..column()
            }
        };
        let c = world.spawn((ChildOf(slot), node)).id();
        if !inline {
            world
                .entity_mut(c)
                .insert(WidgetStyle::frame(SurfaceToken::Card, BorderToken::Card));
        }
        c
    };

    if let Some(m) = marker {
        world.entity_mut(container).insert(m);
    }

    let mut next_rows = HashMap::with_capacity(child_specs.len());
    let mut ordered_entities = Vec::with_capacity(child_specs.len());
    for child in child_specs {
        let existing = old_state.rows.remove(&child.address);
        let active = existing.is_some_and(|e| is_universal_row_active(world, e));
        let row = PropertyRowShell::mount_or_reconcile(
            world,
            container,
            ctx.form_root,
            existing,
            child,
            ctx.registry,
            ctx.schemas,
            ctx.catalog,
            active,
        );
        ordered_entities.push(row.root);
        next_rows.insert(child.address.clone(), row.root);
    }

    for (_, orphan) in old_state.rows {
        if !is_universal_row_active(world, orphan) && world.get_entity(orphan).is_ok() {
            world.despawn(orphan);
        } else if world.get_entity(orphan).is_ok() {
            ordered_entities.push(orphan);
        }
    }

    if world
        .get::<Children>(container)
        .is_none_or(|cur| cur.as_ref() != ordered_entities.as_slice())
    {
        world
            .entity_mut(container)
            .replace_children(&ordered_entities);
    }

    paint_widget_styles(world, container, &palette);
    world.entity_mut(slot).insert(MountedChildRowsState {
        container: Some(container),
        inline,
        rows: next_rows,
    });
}

// ============================================================================
// 2. List & OrderedList Drawer (StableItemId & EditAnchor guarded)
// ============================================================================

#[derive(Component, Clone, Debug)]
struct ListItemMoveAction {
    binding: UniversalControlBinding,
    from: usize,
    to: usize,
    expected_item_id: Option<StableItemId>,
}

#[derive(Component, Clone, Debug)]
struct ListItemRemoveAction {
    binding: UniversalControlBinding,
    index: usize,
    expected_item_id: Option<StableItemId>,
}

#[derive(Component, Clone, Debug)]
struct ListAddItemAction {
    binding: UniversalControlBinding,
    default_item: PropertyLiteral,
}

pub(crate) fn mount_or_reconcile_list_drawer(
    world: &mut World,
    slot: Entity,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    let (item_schema, min_len, max_len) = match &spec.schema.domain {
        ValueDomain::List {
            item,
            min_len,
            max_len,
        } => ((**item).clone(), *min_len, *max_len),
        _ => (
            PropertySchema::new("item", ValueDomain::String),
            None,
            None,
        ),
    };

    // Build per-item specs from `ordered_list_items` (when supplied by `OrderedList` fluent
    // modifiers with `StableItemId`s) or from `child_rows` / `PropertyLiteral::List`.
    let items: Vec<(Option<StableItemId>, UniversalRowSpec)> =
        if !spec.ordered_list_items.is_empty() {
            spec.ordered_list_items
                .iter()
                .map(|oli| {
                    let mut item_prop = item_schema.clone();
                    item_prop.meta.layout = LayoutHint::FullWidthNoLabel;
                    let mut row_spec =
                        UniversalRowSpec::new(oli.address.clone(), item_prop, oli.snapshot.clone())
                            .with_token(spec.token);
                    row_spec.sibling_values.clone_from(&spec.sibling_values);
                    (Some(oli.item_id), row_spec)
                })
                .collect()
        } else if !spec.child_rows.is_empty() {
            spec.child_rows
                .iter()
                .cloned()
                .map(|mut r| {
                    r.schema.meta.layout = LayoutHint::FullWidthNoLabel;
                    let sid = r.snapshot.anchor.as_ref().and_then(|a| a.stable_item_id);
                    (sid, r)
                })
                .collect()
        } else if let Some(PropertyLiteral::List(list_vals)) =
            spec.snapshot.value.effective_literal()
        {
            list_vals
                .iter()
                .enumerate()
                .map(|(idx, val)| {
                    let mut item_prop = item_schema.clone();
                    item_prop.meta.layout = LayoutHint::FullWidthNoLabel;
                    let mut snap = spec.snapshot.clone();
                    snap.anchor = None;
                    snap.value = ReadValue::Literal {
                        value: val.clone(),
                        raw_spelling: None,
                    };
                    let child_addr = spec.address.child(PathSegment::ListIndex(idx));
                    (
                        None,
                        UniversalRowSpec::new(child_addr, item_prop, snap).with_token(spec.token),
                    )
                })
                .collect()
        } else {
            Vec::new()
        };

    // Guard against despawning any active input/dropdown inside existing list rows.
    if is_universal_row_active(world, slot) {
        return;
    }

    clear_children(world, slot);
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let count = items.len();
    let can_remove = ctx.controls_enabled && min_len.is_none_or(|min| count > min);
    let can_add = ctx.controls_enabled && max_len.is_none_or(|max| count < max);

    let root_col = world
        .spawn((
            ChildOf(slot),
            Node {
                width: percent(100.0),
                flex_grow: 1.0,
                ..column()
            },
            UniversalOrderedListWidget { item_count: count },
        ))
        .id();

    for (idx, (stable_id, item_spec)) in items.iter().enumerate() {
        let item_row = world
            .spawn((
                ChildOf(root_col),
                Node {
                    width: percent(100.0),
                    align_items: AlignItems::Center,
                    ..horizontal()
                },
                UniversalOrderedListItemRow {
                    index: idx,
                    stable_item_id: *stable_id,
                },
            ))
            .id();

        let idx_lbl = label(world, item_row, &format!("#{}", idx + 1), TextToken::Muted);
        let idx_font = widget_font(world, true, SMALL_SIZE);
        world.entity_mut(idx_lbl).insert(idx_font);

        let item_holder = world
            .spawn((
                ChildOf(item_row),
                Node {
                    flex_grow: 1.0,
                    min_width: px(0.0),
                    ..default()
                },
            ))
            .id();
        let _ = PropertyRowShell::mount_or_reconcile(
            world,
            item_holder,
            ctx.form_root,
            None,
            item_spec,
            ctx.registry,
            ctx.schemas,
            ctx.catalog,
            false,
        );

        let item_binding = UniversalControlBinding {
            form_root: binding.form_root,
            address: binding.address.clone(),
            schema: binding.schema.clone(),
            anchor: item_spec
                .snapshot
                .anchor
                .clone()
                .or_else(|| binding.anchor.clone()),
            token: binding.token,
        };

        // Move Up (`↑`)
        let up_btn = button(world, item_row, false, !ctx.controls_enabled || idx == 0);
        glyph(world, up_btn, Icon::ArrowUp, TextToken::Muted);
        if idx > 0 {
            world
                .entity_mut(up_btn)
                .insert((
                    ListItemMoveAction {
                        binding: item_binding.clone(),
                        from: idx,
                        to: idx - 1,
                        expected_item_id: *stable_id,
                    },
                    UniversalTooltip("Move item up".into()),
                ))
                .observe(on_list_item_move);
        }

        // Move Down (`↓`)
        let down_btn = button(
            world,
            item_row,
            false,
            !ctx.controls_enabled || idx + 1 >= count,
        );
        glyph(world, down_btn, Icon::ArrowDown, TextToken::Muted);
        if idx + 1 < count {
            world
                .entity_mut(down_btn)
                .insert((
                    ListItemMoveAction {
                        binding: item_binding.clone(),
                        from: idx,
                        to: idx + 1,
                        expected_item_id: *stable_id,
                    },
                    UniversalTooltip("Move item down".into()),
                ))
                .observe(on_list_item_move);
        }

        // Remove (`×`)
        let rm_btn = button(world, item_row, false, !can_remove);
        glyph(world, rm_btn, Icon::Trash2, TextToken::Error);
        world
            .entity_mut(rm_btn)
            .insert((
                ListItemRemoveAction {
                    binding: item_binding,
                    index: idx,
                    expected_item_id: *stable_id,
                },
                UniversalTooltip("Remove list item".into()),
            ))
            .observe(on_list_item_remove);
    }

    let default_item = default_literal_for_schema(&item_schema, ctx.schemas);
    let add_btn = button(world, root_col, false, !can_add);
    glyph(world, add_btn, Icon::Plus, TextToken::Accent);
    let add_lbl = label(world, add_btn, "Add Item", TextToken::Accent);
    let add_item_font = widget_font(world, false, SMALL_SIZE);
    world.entity_mut(add_lbl).insert(add_item_font);
    world
        .entity_mut(add_btn)
        .insert(ListAddItemAction {
            binding: binding.clone(),
            default_item,
        })
        .observe(
            |ev: On<Activate>,
             q: Query<&ListAddItemAction, Without<InteractionDisabled>>,
             mut commands: Commands| {
                if let Ok(act) = q.get(ev.entity) {
                    act.binding.emit_write(
                        &mut commands,
                        ev.entity,
                        LeafWrite::InsertListItem {
                            index: None,
                            value: act.default_item.clone(),
                        },
                        true,
                    );
                }
            },
        );

    paint_widget_styles(world, root_col, &palette);
}

fn on_list_item_move(
    ev: On<Activate>,
    q: Query<&ListItemMoveAction, Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok(act) = q.get(ev.entity) {
        act.binding.emit_write(
            &mut commands,
            ev.entity,
            LeafWrite::MoveListItem {
                from: act.from,
                to: act.to,
                expected_item_id: act.expected_item_id,
            },
            true,
        );
    }
}

fn on_list_item_remove(
    ev: On<Activate>,
    q: Query<&ListItemRemoveAction, Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    if let Ok(act) = q.get(ev.entity) {
        act.binding.emit_write(
            &mut commands,
            ev.entity,
            LeafWrite::RemoveListItem {
                index: act.index,
                expected_item_id: act.expected_item_id,
            },
            true,
        );
    }
}

// ============================================================================
// 3. Map Drawer (`ValueDomain::Map`)
// ============================================================================

#[derive(Component, Clone, Debug)]
struct MapRemoveEntryAction {
    binding: UniversalControlBinding,
    key: String,
}

#[derive(Component, Clone, Debug)]
struct MapAddEntryAction {
    binding: UniversalControlBinding,
    key_input: Entity,
    default_val: PropertyLiteral,
}

fn mount_or_reconcile_map_drawer(
    world: &mut World,
    slot: Entity,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    if is_universal_row_active(world, slot) {
        return;
    }
    let val_schema = match &spec.schema.domain {
        ValueDomain::Map { value, .. } => (**value).clone(),
        _ => PropertySchema::new("value", ValueDomain::String),
    };

    let entries: Vec<(String, UniversalRowSpec)> = if !spec.child_rows.is_empty() {
        spec.child_rows
            .iter()
            .cloned()
            .map(|mut r| {
                let key = r.schema.meta.label.clone();
                r.schema.meta.layout = LayoutHint::FullWidthNoLabel;
                (key, r)
            })
            .collect()
    } else if let Some(PropertyLiteral::Record(map)) = spec.snapshot.value.effective_literal() {
        map.iter()
            .map(|(k, v)| {
                let mut entry_prop = val_schema.clone();
                entry_prop.meta.layout = LayoutHint::FullWidthNoLabel;
                let mut snap = spec.snapshot.clone();
                snap.anchor = None;
                snap.value = ReadValue::Literal {
                    value: v.clone(),
                    raw_spelling: None,
                };
                (
                    k.clone(),
                    UniversalRowSpec::new(
                        spec.address.child(PathSegment::MapKey(k.clone())),
                        entry_prop,
                        snap,
                    )
                    .with_token(spec.token),
                )
            })
            .collect()
    } else {
        Vec::new()
    };

    clear_children(world, slot);
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let col = world
        .spawn((
            ChildOf(slot),
            Node {
                width: percent(100.0),
                flex_grow: 1.0,
                ..column()
            },
        ))
        .id();

    for (key, entry_spec) in &entries {
        let row_wrap = world
            .spawn((
                ChildOf(col),
                Node {
                    width: percent(100.0),
                    align_items: AlignItems::Center,
                    ..horizontal()
                },
            ))
            .id();
        let key_lbl = label(world, row_wrap, key, TextToken::Accent);
        let key_font = widget_font(world, true, SMALL_SIZE);
        world.entity_mut(key_lbl).insert(key_font);

        let holder = world
            .spawn((
                ChildOf(row_wrap),
                Node {
                    flex_grow: 1.0,
                    min_width: px(0.0),
                    ..default()
                },
            ))
            .id();
        let _ = PropertyRowShell::mount_or_reconcile(
            world,
            holder,
            ctx.form_root,
            None,
            entry_spec,
            ctx.registry,
            ctx.schemas,
            ctx.catalog,
            false,
        );

        let rm_btn = button(world, row_wrap, false, !ctx.controls_enabled);
        glyph(world, rm_btn, Icon::Trash2, TextToken::Error);
        world
            .entity_mut(rm_btn)
            .insert(MapRemoveEntryAction {
                binding: binding.clone(),
                key: key.clone(),
            })
            .observe(
                |ev: On<Activate>,
                 q: Query<&MapRemoveEntryAction, Without<InteractionDisabled>>,
                 mut commands: Commands| {
                    if let Ok(act) = q.get(ev.entity) {
                        act.binding.emit_write(
                            &mut commands,
                            ev.entity,
                            LeafWrite::RemoveMapEntry {
                                key: act.key.clone(),
                            },
                            true,
                        );
                    }
                },
            );
    }

    let add_bar = world
        .spawn((
            ChildOf(col),
            Node {
                width: percent(100.0),
                align_items: AlignItems::Center,
                ..horizontal()
            },
        ))
        .id();
    let key_input = spawn_text_field(world, add_bar, "", "New key…", true);
    world.entity_mut(key_input).insert(UniversalMapKeyInput);
    set_disabled(world, key_input, !ctx.controls_enabled);

    let add_btn = button(world, add_bar, false, !ctx.controls_enabled);
    world.entity_mut(add_btn).insert(UniversalMapAddButton);
    glyph(world, add_btn, Icon::Plus, TextToken::Accent);
    let add_lbl = label(world, add_btn, "Add Entry", TextToken::Accent);
    let add_entry_font = widget_font(world, false, SMALL_SIZE);
    world.entity_mut(add_lbl).insert(add_entry_font);
    let default_val = default_literal_for_schema(&val_schema, ctx.schemas);
    world
        .entity_mut(add_btn)
        .insert(MapAddEntryAction {
            binding: binding.clone(),
            key_input,
            default_val,
        })
        .observe(
            |ev: On<Activate>,
             q: Query<&MapAddEntryAction, Without<InteractionDisabled>>,
             q_inputs: Query<&EditableText>,
             mut commands: Commands| {
                let Ok(act) = q.get(ev.entity) else {
                    return;
                };
                let Ok(ed) = q_inputs.get(act.key_input) else {
                    return;
                };
                let key = ed.value().to_string().trim().to_owned();
                if key.is_empty() {
                    return;
                }
                act.binding.emit_write(
                    &mut commands,
                    ev.entity,
                    LeafWrite::SetMapEntry {
                        key,
                        value: act.default_val.clone(),
                    },
                    true,
                );
            },
        );

    paint_widget_styles(world, col, &palette);
}

// ============================================================================
// 4. Optional (`T?` / `null`) Nullable Toggle Drawer
// ============================================================================

#[derive(Component, Clone, Debug)]
struct OptionalToggleAction {
    binding: UniversalControlBinding,
    restore_value: PropertyLiteral,
}

fn mount_or_reconcile_optional_drawer(
    world: &mut World,
    slot: Entity,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    if is_universal_row_active(world, slot) {
        return;
    }
    let inner_schema = match &spec.schema.domain {
        ValueDomain::Optional(inner) => (**inner).clone(),
        _ => PropertySchema::new("inner", ValueDomain::String),
    };
    let is_null = matches!(
        spec.snapshot.value.effective_literal(),
        None | Some(PropertyLiteral::Null)
    );
    let selected_id = if is_null { "null" } else { "set" };
    let restore_value = spec
        .cached_pre_driver
        .clone()
        .unwrap_or_else(|| default_literal_for_schema(&inner_schema, ctx.schemas));

    clear_children(world, slot);
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let wrap = world
        .spawn((
            ChildOf(slot),
            Node {
                flex_grow: 1.0,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                ..horizontal()
            },
        ))
        .id();

    let seg = spawn_segmented_chips(
        world,
        wrap,
        selected_id,
        &[
            SegmentOption {
                id: "null".into(),
                label: "Null".into(),
                icon: None,
                disabled: !ctx.controls_enabled,
            },
            SegmentOption {
                id: "set".into(),
                label: "Set".into(),
                icon: None,
                disabled: !ctx.controls_enabled,
            },
        ],
    );
    set_segment_selection(world, seg, selected_id);
    world
        .entity_mut(seg)
        .insert(OptionalToggleAction {
            binding: binding.clone(),
            restore_value,
        })
        .observe(
            |ev: On<SegmentSelected>,
             q: Query<&OptionalToggleAction>,
             mut commands: Commands| {
                if let Ok(act) = q.get(ev.entity) {
                    let lit = if ev.selected_id == "null" {
                        PropertyLiteral::Null
                    } else {
                        act.restore_value.clone()
                    };
                    act.binding
                        .emit_write(&mut commands, ev.entity, LeafWrite::SetLiteral(lit), true);
                }
            },
        );

    if !is_null {
        let mut inner_spec = spec.child_rows.first().cloned().unwrap_or_else(|| {
            let mut inner_prop = inner_schema;
            inner_prop.meta.layout = LayoutHint::FullWidthNoLabel;
            UniversalRowSpec::new(spec.address.clone(), inner_prop, spec.snapshot.clone())
                .with_token(spec.token)
        });
        inner_spec.schema.meta.layout = LayoutHint::FullWidthNoLabel;

        let inner_holder = world
            .spawn((
                ChildOf(wrap),
                Node {
                    flex_grow: 1.0,
                    min_width: px(96.0),
                    ..default()
                },
            ))
            .id();
        let _ = PropertyRowShell::mount_or_reconcile(
            world,
            inner_holder,
            ctx.form_root,
            None,
            &inner_spec,
            ctx.registry,
            ctx.schemas,
            ctx.catalog,
            false,
        );
    }

    paint_widget_styles(world, wrap, &palette);
}

// ============================================================================
// 5. Polymorphic Union & Payload Enum Variant Drawers
// ============================================================================

#[derive(Clone, Debug)]
struct VariantChoice {
    id: String,
    label: String,
    write_on_select: LeafWrite,
}

#[derive(Component, Clone, Debug)]
struct VariantChoicesBinding {
    binding: UniversalControlBinding,
    choices: Vec<VariantChoice>,
}

fn mount_or_reconcile_union_drawer(
    world: &mut World,
    slot: Entity,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    if is_universal_row_active(world, slot) {
        return;
    }
    let ValueDomain::Union { members } = &spec.schema.domain else {
        return;
    };
    let Some(active_member) = select_active_union_member(members, &spec.snapshot.value) else {
        return;
    };

    let choices: Vec<VariantChoice> = members
        .iter()
        .map(|m| {
            let payload_lit = spec
                .cached_variant_payloads
                .get(&m.member_id)
                .and_then(|v| v.first())
                .cloned()
                .unwrap_or_else(|| default_literal_for_schema(&m.schema, ctx.schemas));
            VariantChoice {
                id: m.member_id.clone(),
                label: m.label.clone(),
                write_on_select: LeafWrite::SetLiteral(payload_lit),
            }
        })
        .collect();

    let payload_rows: Vec<UniversalRowSpec> = if !spec.child_rows.is_empty() {
        spec.child_rows.clone()
    } else {
        let mut child_prop = active_member.schema.clone();
        child_prop.meta.layout = LayoutHint::FullWidthNoLabel;
        vec![
            UniversalRowSpec::new(spec.address.clone(), child_prop, spec.snapshot.clone())
                .with_token(spec.token),
        ]
    };

    mount_variant_selector_and_payload(
        world,
        slot,
        &active_member.member_id,
        choices,
        &payload_rows,
        binding,
        ctx,
    );
}

fn mount_or_reconcile_payload_enum_drawer(
    world: &mut World,
    slot: Entity,
    enum_ref: &EnumSchemaRef,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    if is_universal_row_active(world, slot) {
        return;
    }
    let Some(enum_schema) = ctx.schemas.resolve_enum(enum_ref).cloned() else {
        return;
    };

    let (active_variant_name, active_payload_lits) = match spec.snapshot.value.effective_literal() {
        Some(PropertyLiteral::Enum {
            variant, payload, ..
        }) => (variant.trim_start_matches('.').to_owned(), payload.clone()),
        _ => (
            enum_schema
                .variants
                .first()
                .map(|v| v.name.clone())
                .unwrap_or_default(),
            Vec::new(),
        ),
    };

    let choices: Vec<VariantChoice> = enum_schema
        .variants
        .iter()
        .map(|v| {
            let payload: Vec<PropertyLiteral> = spec
                .cached_variant_payloads
                .get(&v.name)
                .filter(|cached| cached.len() == v.payload.len())
                .cloned()
                .unwrap_or_else(|| {
                    v.payload
                        .iter()
                        .map(|p| default_literal_for_schema(p, ctx.schemas))
                        .collect()
                });
            VariantChoice {
                id: v.name.clone(),
                label: v.label.clone(),
                write_on_select: LeafWrite::SelectVariant {
                    variant: v.name.clone(),
                    payload,
                },
            }
        })
        .collect();

    let payload_rows: Vec<UniversalRowSpec> = if !spec.child_rows.is_empty() {
        spec.child_rows.clone()
    } else if let Some(var_schema) = enum_schema.variant(&active_variant_name) {
        var_schema
            .payload
            .iter()
            .enumerate()
            .map(|(idx, payload_prop)| {
                let child_addr = spec.address.child(PathSegment::VariantPayload {
                    variant: var_schema.name.clone(),
                    prop: payload_prop.id.clone(),
                });
                let mut snap = spec.snapshot.clone();
                snap.anchor = None;
                snap.value = active_payload_lits
                    .get(idx)
                    .cloned()
                    .map(|lit| ReadValue::Literal {
                        value: lit,
                        raw_spelling: None,
                    })
                    .unwrap_or(ReadValue::Omitted {
                        effective_default: payload_prop.meta.suggested_value.clone(),
                    });
                UniversalRowSpec::new(child_addr, payload_prop.clone(), snap).with_token(spec.token)
            })
            .collect()
    } else {
        Vec::new()
    };

    mount_variant_selector_and_payload(
        world,
        slot,
        &active_variant_name,
        choices,
        &payload_rows,
        binding,
        ctx,
    );
}

fn mount_variant_selector_and_payload(
    world: &mut World,
    slot: Entity,
    active_variant: &str,
    choices: Vec<VariantChoice>,
    payload_rows: &[UniversalRowSpec],
    binding: &UniversalControlBinding,
    ctx: &mut DrawerMountContext<'_>,
) {
    clear_children(world, slot);
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let outer = world
        .spawn((
            ChildOf(slot),
            Node {
                width: percent(100.0),
                flex_grow: 1.0,
                ..column()
            },
            UniversalVariantSelector {
                active_variant: active_variant.to_owned(),
            },
        ))
        .id();

    if choices.len() <= 4 {
        let seg_opts: Vec<SegmentOption> = choices
            .iter()
            .map(|c| SegmentOption {
                id: c.id.clone(),
                label: c.label.clone(),
                icon: None,
                disabled: !ctx.controls_enabled,
            })
            .collect();
        let seg = spawn_segmented_chips(world, outer, active_variant, &seg_opts);
        world
            .entity_mut(seg)
            .insert(VariantChoicesBinding {
                binding: binding.clone(),
                choices,
            })
            .observe(
                |ev: On<SegmentSelected>,
                 q: Query<&VariantChoicesBinding>,
                 mut commands: Commands| {
                    if let Ok(vb) = q.get(ev.entity)
                        && let Some(ch) = vb.choices.iter().find(|c| c.id == ev.selected_id)
                    {
                        vb.binding.emit_write(
                            &mut commands,
                            ev.entity,
                            ch.write_on_select.clone(),
                            true,
                        );
                    }
                },
            );
    } else {
        let current_lbl = choices
            .iter()
            .find(|c| c.id == active_variant)
            .map(|c| c.label.clone())
            .unwrap_or_else(|| "Select variant…".into());
        let btn = button(world, outer, true, !ctx.controls_enabled);
        world.entity_mut(btn).insert(Node {
            min_height: px(26.0),
            justify_content: JustifyContent::SpaceBetween,
            align_items: AlignItems::Center,
            ..frame()
        });
        label(world, btn, &current_lbl, TextToken::Primary);
        glyph(world, btn, Icon::ChevronDown, TextToken::Muted);
        let active_id = active_variant.to_owned();
        world
            .entity_mut(btn)
            .insert(VariantChoicesBinding {
                binding: binding.clone(),
                choices,
            })
            .observe(
                move |ev: On<Activate>,
                      q: Query<&VariantChoicesBinding, Without<InteractionDisabled>>,
                      mut commands: Commands| {
                    let anchor = ev.entity;
                    let Ok(vb) = q.get(anchor) else {
                        return;
                    };
                    let vb = vb.clone();
                    let active_sel = active_id.clone();
                    commands.queue(move |world: &mut World| {
                        if world.get_entity(anchor).is_err() {
                            return;
                        }
                        let open: Vec<Entity> = world
                            .get_resource::<OverlayStack>()
                            .map(|s| {
                                s.entries
                                    .iter()
                                    .filter_map(|e| {
                                        let ov = world.get::<Overlay>(e.entity)?;
                                        (ov.anchor == anchor).then_some(e.entity)
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        if !open.is_empty() {
                            for ov in open {
                                dismiss_overlay(world, ov, OverlayDismissReason::Programmatic);
                            }
                            return;
                        }
                        let options = vb
                            .choices
                            .iter()
                            .map(|c| DropdownOption {
                                id: c.id.clone(),
                                label: c.label.clone(),
                                ..Default::default()
                            })
                            .collect();
                        let dropdown = spawn_dropdown_overlay(
                            world,
                            anchor,
                            DropdownSpec {
                                options,
                                selected: Some(active_sel),
                                width: 240.0,
                                max_height: 300.0,
                            },
                        );
                        world.entity_mut(dropdown.root).insert(vb).observe(
                            |sel: On<DropdownSelected>,
                             q_vb: Query<&VariantChoicesBinding>,
                             mut commands: Commands| {
                                if let Ok(v) = q_vb.get(sel.entity)
                                    && let Some(ch) =
                                        v.choices.iter().find(|c| c.id == sel.option_id)
                                {
                                    v.binding.emit_write(
                                        &mut commands,
                                        sel.entity,
                                        ch.write_on_select.clone(),
                                        true,
                                    );
                                }
                            },
                        );
                    });
                },
            );
    }

    if !payload_rows.is_empty() {
        let payload_box = world
            .spawn((
                ChildOf(outer),
                Node {
                    width: percent(100.0),
                    flex_wrap: FlexWrap::Wrap,
                    ..horizontal()
                },
            ))
            .id();
        for p_spec in payload_rows {
            let _ = PropertyRowShell::mount_or_reconcile(
                world,
                payload_box,
                ctx.form_root,
                None,
                p_spec,
                ctx.registry,
                ctx.schemas,
                ctx.catalog,
                false,
            );
        }
    }

    paint_widget_styles(world, outer, &palette);
}
