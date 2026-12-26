//! Layer 4B `InvocationInspector` — 100% schema-driven inspector for any `InvocationSchema`
//! (Story constructor/action/fluent chain, UI widget/modifier chain, user `global fn`, or
//! external plugin command; Astra Architecture Review §2.4, §9.2–9.3).
//!
//! Features:
//! - Root projected properties (`ArgProjection::Single`, `Composite`, and `RecordExpand` inline
//!   record flattening replacing legacy `InputPatchModel`);
//! - Grouped Fluent modifiers (`pinned` placeholders, `ExclusiveGroup` segmented selectors,
//!   `OrderedList` unified inline collection row so adding a 2nd `.pose(...)` **never** mutates
//!   panel layout, and a searchable `+ Add Property` dropdown menu);
//! - Unified `ExecutionContract` / `Await` toggle footer.

use std::collections::BTreeSet;

use bevy::{
    prelude::*,
    ui::{Checked, InteractionDisabled},
    ui_widgets::{Activate, Checkbox, ValueChange},
};
use hiraku_petals::{
    BorderToken, Dropdown, DropdownOption, DropdownSelected, DropdownSpec, Icon, Overlay,
    OverlayDismissReason, OverlayStack, PetalsPalette, PetalsSwitch, PillBadgeSpec, PillTone,
    RADIUS, SMALL_SIZE, SegmentOption, SegmentSelected, SurfaceToken, TextToken, WidgetStyle,
    controls::helpers::{
        button, column, glyph, horizontal, label, set_disabled, visible, widget_font,
    },
    dismiss_overlay, paint_widget_styles, set_segment_selection, spawn_dropdown_overlay,
    spawn_pill_badge, spawn_segmented_chips,
};
use hiraku_schema::{
    ArgProjection, ConditionExpr, EnumSchema, EnumSchemaRef, EnumVariantSchema, FluentCardinality,
    FluentModifierSchema, InvocationSchema, PropertyLiteral, PropertySchema, PropertySubType,
    ScopedCatalogQuery, SignatureKey, ValueDomain,
};

use crate::model::EditorProject;
use crate::model::universal_inspector::{
    InteractionToken, OverrideState, PathSegment, Presence, PropertyAddress, PropertyCapabilities,
    PropertyPath, PropertySession, PropertySnapshot, ReadValue, RevertSemantics, SessionId,
};

use super::context::{
    SchemaCatalog, UniversalAddModifierRequested, UniversalAwaitToggled, UniversalOverloadSelected,
    UniversalRowSpec, UniversalTooltip,
};
use super::reconcile::{
    UniversalFormSpec, UniversalSectionSpec, mount_or_reconcile_universal_form_with_target,
};
use super::row_shell::{evaluate_row_conditions, evaluate_row_conditions_with_parent};

/// Execution contract & async `Await` state rendered in the footer of an [`InvocationInspectorSpec`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecutionContractSpec {
    pub show_await_toggle: bool,
    pub awaited: bool,
    pub result_binding: Option<String>,
    pub anchor: Option<crate::model::universal_inspector::EditAnchor>,
}

/// One fluent modifier candidate offered in the searchable `+ Add Property` dropdown menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddableModifierOption {
    pub method_name: String,
    pub label: String,
    pub group: String,
    pub doc: Option<String>,
    pub repeatable: bool,
}

/// Pure-data specification for mounting or reconciling an `InvocationInspector`.
#[derive(Clone, Debug)]
pub struct InvocationInspectorSpec {
    pub target_address: PropertyAddress,
    pub invocation: InvocationSchema,
    pub active_signature: SignatureKey,
    pub form: UniversalFormSpec,
    pub addable_modifiers: Vec<AddableModifierOption>,
    pub execution: ExecutionContractSpec,
    pub token: InteractionToken,
}

/// Marker component placed on the header card of a mounted `InvocationInspector`.
#[derive(Component, Clone, Debug)]
pub struct UniversalInvocationHeader {
    pub qualified_name: String,
    pub display_name: String,
}

/// Marker component placed on the searchable `+ Add Property` trigger button.
#[derive(Component, Clone, Debug)]
pub struct UniversalAddPropertyButton {
    pub event_target: Entity,
    pub target_address: PropertyAddress,
    pub options: Vec<DropdownOption>,
    pub token: InteractionToken,
}

/// Marker component placed on the unified `Await` execution contract switch.
#[derive(Component, Clone, Debug)]
pub struct UniversalAwaitToggle {
    pub event_target: Entity,
    pub target_address: PropertyAddress,
    pub awaited: bool,
    pub anchor: Option<crate::model::universal_inspector::EditAnchor>,
    pub token: InteractionToken,
}

#[derive(Component, Clone, Debug)]
struct OverloadSelectorBinding {
    inspector_root: Entity,
    target_address: PropertyAddress,
    token: InteractionToken,
}

#[derive(Component, Clone, Copy, Debug)]
struct MountedInvocationInspector {
    header_card: Entity,
    title_text: Entity,
    callable_badge: Entity,
    doc_text: Entity,
    overload_slot: Entity,
    form_root: Entity,
    footer_row: Entity,
    add_prop_btn: Entity,
    execution_card: Entity,
    await_switch: Entity,
    binding_badge_slot: Entity,
}

/// Builds a complete [`InvocationInspectorSpec`] from a live [`PropertySession`] and
/// [`EditorProject`].
pub fn build_invocation_inspector_spec(
    project: &EditorProject,
    session: &mut PropertySession,
    base_address: PropertyAddress,
    invocation: &InvocationSchema,
    active_signature: Option<&SignatureKey>,
    execution: ExecutionContractSpec,
) -> InvocationInspectorSpec {
    let mut schemas = SchemaCatalog::from_session(session);
    let chosen_overload = active_signature
        .and_then(|sig| invocation.overload(sig))
        .or_else(|| invocation.overloads.first());
    let resolved_sig = chosen_overload
        .map(|ov| ov.signature.clone())
        .unwrap_or_else(|| SignatureKey::new("default"));

    let mut sections: Vec<UniversalSectionSpec> = Vec::new();

    // 1. Root Projected Properties (`Single`, `Composite`, and `RecordExpand` inline struct fields).
    if let Some(overload) = chosen_overload {
        let mut root_rows = Vec::new();
        for projected in &overload.projections {
            match &projected.projection {
                ArgProjection::Single { .. } | ArgProjection::Composite { .. } => {
                    let addr = base_address.with_path(PropertyPath::root_prop(&projected.property.id));
                    root_rows.push(UniversalRowSpec::from_session(
                        project,
                        session,
                        addr,
                        projected.property.clone(),
                    ));
                }
                ArgProjection::RecordExpand {
                    schema: struct_ref, ..
                } => {
                    if let Some(struct_schema) = session.resolve_struct_schema(struct_ref).cloned()
                    {
                        for field in &struct_schema.fields {
                            let path = PropertyPath::new(vec![
                                PathSegment::RootProp(projected.property.id.clone()),
                                PathSegment::Field(field.name.clone()),
                            ]);
                            let addr = base_address.with_path(path);
                            root_rows.push(UniversalRowSpec::from_session(
                                project,
                                session,
                                addr,
                                field.property.clone(),
                            ));
                        }
                    } else {
                        let addr =
                            base_address.with_path(PropertyPath::root_prop(&projected.property.id));
                        root_rows.push(UniversalRowSpec::from_session(
                            project,
                            session,
                            addr,
                            projected.property.clone(),
                        ));
                    }
                }
            }
        }
        if !root_rows.is_empty() {
            sections.push(UniversalSectionSpec::collapsible(
                "root_parameters",
                "Parameters",
                true,
                root_rows,
            ));
        }
    }

    // 2. Grouped Fluent Modifiers (`Singleton`, `OrderedList`, `ExclusiveGroup`, `Sequential`).
    let mut non_terminal_modifiers: Vec<&FluentModifierSchema> = invocation
        .fluent_modifiers
        .iter()
        .filter(|m| !m.is_terminal && !matches!(m.method_name.as_str(), "await" | "commit"))
        .collect();
    non_terminal_modifiers.sort_by(|a, b| {
        let ga = a.group.as_deref().unwrap_or("Properties");
        let gb = b.group.as_deref().unwrap_or("Properties");
        fluent_group_rank(ga)
            .cmp(&fluent_group_rank(gb))
            .then_with(|| ga.cmp(gb))
            .then_with(|| a.order.cmp(&b.order))
            .then_with(|| a.method_name.cmp(&b.method_name))
    });

    let mut grouped_rows: Vec<(String, Vec<UniversalRowSpec>)> = Vec::new();
    let mut addable_modifiers: Vec<AddableModifierOption> = Vec::new();
    let mut handled_exclusive_groups: BTreeSet<String> = BTreeSet::new();

    for modifier in &non_terminal_modifiers {
        let group_name = modifier
            .group
            .clone()
            .unwrap_or_else(|| "Properties".to_string());

        match &modifier.cardinality {
            FluentCardinality::OrderedList => {
                let item_prop = extract_modifier_primary_property(modifier);
                let mod_addr =
                    base_address.with_path(PropertyPath::modifier(&modifier.method_name));
                let items = session.read_ordered_list_items(
                    project,
                    &base_address,
                    &modifier.method_name,
                    &item_prop,
                );

                // Repeatable OrderedList modifiers can always have another occurrence added.
                addable_modifiers.push(AddableModifierOption {
                    method_name: modifier.method_name.clone(),
                    label: modifier.label.clone(),
                    group: group_name.clone(),
                    doc: modifier.doc.clone(),
                    repeatable: true,
                });

                if modifier.pinned || !items.is_empty() {
                    let mut list_schema = PropertySchema::new(
                        modifier.method_name.clone(),
                        ValueDomain::List {
                            item: Box::new(item_prop.clone()),
                            min_len: None,
                            max_len: None,
                        },
                    );
                    list_schema.meta.label = modifier.label.clone();
                    list_schema.meta.tooltip = modifier.doc.clone();
                    list_schema.meta.pinned = modifier.pinned;
                    list_schema.meta.order = modifier.order;

                    let has_items = !items.is_empty();
                    let list_lits: Vec<PropertyLiteral> = items
                        .iter()
                        .filter_map(|it| it.snapshot.value.effective_literal().cloned())
                        .collect();
                    let snap = PropertySnapshot {
                        value: ReadValue::Literal {
                            value: PropertyLiteral::List(list_lits),
                            raw_spelling: None,
                        },
                        presence: if has_items {
                            Presence::Explicit
                        } else {
                            Presence::Absent
                        },
                        override_state: if has_items {
                            OverrideState::ExplicitOverride {
                                revert: RevertSemantics::RemoveFluentModifier {
                                    method: modifier.method_name.clone(),
                                },
                            }
                        } else {
                            OverrideState::DefaultImplicit
                        },
                        capabilities: PropertyCapabilities {
                            can_write: true,
                            can_revert: has_items,
                            allow_driver: false,
                            ..Default::default()
                        },
                        diagnostics: Vec::new(),
                        anchor: None,
                    };

                    let mod_conds = evaluate_modifier_conditions(project, session, &mod_addr, modifier);
                    let mut row_spec = UniversalRowSpec::new(mod_addr.clone(), list_schema, snap)
                        .with_conditions(mod_conds)
                        .with_token(session.mint_interaction_token());

                    // Resolve sibling values for `ScopedCatalog` item schemas (e.g. `.pose(...)` -> `../name`).
                    if let PropertySubType::ScopedCatalog(query) = &item_prop.subtype {
                        let rel = match query {
                            ScopedCatalogQuery::CharacterPose { actor_source }
                            | ScopedCatalogQuery::CharacterMotion { actor_source } => actor_source,
                            ScopedCatalogQuery::StageElement { stage_source, .. } => stage_source,
                        };
                        if let Some(sib_path) = mod_addr.path.resolve_relative(rel) {
                            let probe = PropertySchema::new("__probe", ValueDomain::String);
                            let sib_snap =
                                session.read(project, &base_address.with_path(sib_path), &probe);
                            if let Some(lit) = sib_snap.value.effective_literal().cloned() {
                                row_spec.sibling_values.insert(rel.clone(), lit);
                            }
                        }
                    }

                    row_spec.ordered_list_items = items;
                    push_grouped_row(&mut grouped_rows, &group_name, row_spec);
                }
            }
            FluentCardinality::ExclusiveGroup(excl_group) => {
                if !handled_exclusive_groups.insert(excl_group.clone()) {
                    continue;
                }
                let members: Vec<&FluentModifierSchema> = non_terminal_modifiers
                    .iter()
                    .copied()
                    .filter(
                        |m| matches!(&m.cardinality, FluentCardinality::ExclusiveGroup(g) if g == excl_group),
                    )
                    .collect();

                let any_pinned = members.iter().any(|m| m.pinned);
                let addr =
                    base_address.with_path(PropertyPath::exclusive_group(excl_group.as_str()));
                let probe_prop = PropertySchema::new(excl_group.clone(), ValueDomain::String);
                let backend_snap = session.read(project, &addr, &probe_prop);
                let active_method: Option<String> = if backend_snap.presence == Presence::Explicit {
                    match backend_snap.value.effective_literal() {
                        Some(PropertyLiteral::Enum { variant, .. }) => Some(variant.clone()),
                        Some(PropertyLiteral::String(s)) => Some(s.clone()),
                        _ => None,
                    }
                } else {
                    None
                };

                if active_method.is_none() && !any_pinned {
                    for m in &members {
                        addable_modifiers.push(AddableModifierOption {
                            method_name: m.method_name.clone(),
                            label: m.label.clone(),
                            group: group_name.clone(),
                            doc: m.doc.clone(),
                            repeatable: false,
                        });
                    }
                    continue;
                }

                let synthetic_enum_id = format!("__exclusive_group_{excl_group}");
                let mut variants = vec![EnumVariantSchema::unit("none", "Default")];
                for m in &members {
                    variants.push(EnumVariantSchema::unit(
                        m.method_name.clone(),
                        m.label.clone(),
                    ));
                }
                let mut synth_bundle =
                    hiraku_schema::PluginSchemaBundle::new("__synthetic_excl", "1.0.0");
                synth_bundle.enums.insert(
                    EnumSchemaRef::new(synthetic_enum_id.clone()),
                    EnumSchema {
                        id: EnumSchemaRef::new(synthetic_enum_id.clone()),
                        public_name: excl_group.clone(),
                        domain: invocation.callable.domain,
                        module: None,
                        doc: None,
                        variants,
                    },
                );
                schemas.bundles.push(synth_bundle);

                let mut prop = PropertySchema::new(
                    excl_group.clone(),
                    ValueDomain::Enum(EnumSchemaRef::new(synthetic_enum_id)),
                );
                prop.meta.label = capitalize_ascii(excl_group);
                let selected_var = active_method.clone().unwrap_or_else(|| "none".into());
                let is_set = active_method.is_some();
                let snap = PropertySnapshot {
                    value: ReadValue::Literal {
                        value: PropertyLiteral::unit_enum(selected_var),
                        raw_spelling: None,
                    },
                    presence: if is_set {
                        Presence::Explicit
                    } else {
                        Presence::Absent
                    },
                    override_state: if let Some(ref m_name) = active_method {
                        OverrideState::ExplicitOverride {
                            revert: RevertSemantics::RemoveFluentModifier {
                                method: m_name.clone(),
                            },
                        }
                    } else {
                        OverrideState::DefaultImplicit
                    },
                    capabilities: PropertyCapabilities {
                        can_write: true,
                        can_revert: is_set,
                        allow_driver: false,
                        ..Default::default()
                    },
                    diagnostics: Vec::new(),
                    anchor: backend_snap.anchor,
                };
                let row_spec = UniversalRowSpec::new(addr, prop, snap)
                    .with_token(session.mint_interaction_token());
                push_grouped_row(&mut grouped_rows, &group_name, row_spec);
            }
            FluentCardinality::Sequential => {
                let all_projs = extract_modifier_all_properties(modifier);
                let mut primary_prop = all_projs[0].clone();
                if primary_prop.meta.tooltip.is_none() {
                    primary_prop.meta.tooltip.clone_from(&modifier.doc);
                }
                primary_prop.meta.pinned = modifier.pinned;
                primary_prop.meta.order = modifier.order;

                addable_modifiers.push(AddableModifierOption {
                    method_name: modifier.method_name.clone(),
                    label: modifier.label.clone(),
                    group: group_name.clone(),
                    doc: modifier.doc.clone(),
                    repeatable: true,
                });

                let occurrences = session.read_ordered_list_items(
                    project,
                    &base_address,
                    &modifier.method_name,
                    &primary_prop,
                );

                if occurrences.is_empty() {
                    if modifier.pinned {
                        let mod_addr =
                            base_address.with_path(PropertyPath::modifier(&modifier.method_name));
                        let mut row_spec = UniversalRowSpec::from_session(
                            project,
                            session,
                            mod_addr.clone(),
                            primary_prop,
                        );
                        let mod_conds =
                            evaluate_modifier_conditions(project, session, &mod_addr, modifier);
                        row_spec.conditions =
                            evaluate_row_conditions_with_parent(mod_conds, row_spec.conditions);
                        push_grouped_row(&mut grouped_rows, &group_name, row_spec);
                    }
                } else {
                    let multi_occ = occurrences.len() > 1;
                    for occ in occurrences {
                        let mut occ_primary = primary_prop.clone();
                        if multi_occ {
                            occ_primary.meta.label =
                                format!("{} #{}", modifier.label, occ.occurrence + 1);
                        }
                        let mod_conds =
                            evaluate_modifier_conditions(project, session, &occ.address, modifier);
                        let mut row_spec = UniversalRowSpec::from_session(
                            project,
                            session,
                            occ.address.clone(),
                            occ_primary,
                        );
                        row_spec.snapshot = occ.snapshot;
                        row_spec.conditions =
                            evaluate_row_conditions_with_parent(mod_conds, row_spec.conditions);
                        push_grouped_row(&mut grouped_rows, &group_name, row_spec);

                        for extra_prop in all_projs.iter().skip(1) {
                            let mut sub_prop = extra_prop.clone();
                            let base_lbl = if multi_occ {
                                format!("{} #{}", modifier.label, occ.occurrence + 1)
                            } else {
                                modifier.label.clone()
                            };
                            if !sub_prop.meta.label.starts_with(&base_lbl) {
                                sub_prop.meta.label =
                                    format!("{base_lbl} · {}", sub_prop.meta.label);
                            }
                            let sub_addr = occ.address.child(PathSegment::Field(sub_prop.id.clone()));
                            let mut sub_row = UniversalRowSpec::from_session(
                                project,
                                session,
                                sub_addr,
                                sub_prop,
                            );
                            sub_row.conditions =
                                evaluate_row_conditions_with_parent(mod_conds, sub_row.conditions);
                            push_grouped_row(&mut grouped_rows, &group_name, sub_row);
                        }
                    }
                }
            }
            FluentCardinality::Singleton => {
                let all_projs = extract_modifier_all_properties(modifier);
                let mut mod_prop = all_projs[0].clone();
                if mod_prop.meta.tooltip.is_none() {
                    mod_prop.meta.tooltip.clone_from(&modifier.doc);
                }
                mod_prop.meta.pinned = modifier.pinned;
                mod_prop.meta.order = modifier.order;

                let mod_addr =
                    base_address.with_path(PropertyPath::modifier(&modifier.method_name));
                let mut row_spec =
                    UniversalRowSpec::from_session(project, session, mod_addr.clone(), mod_prop);
                let mod_conds = evaluate_modifier_conditions(project, session, &mod_addr, modifier);
                row_spec.conditions =
                    evaluate_row_conditions_with_parent(mod_conds, row_spec.conditions);

                let is_present = row_spec.snapshot.presence != Presence::Absent;
                if !is_present {
                    addable_modifiers.push(AddableModifierOption {
                        method_name: modifier.method_name.clone(),
                        label: modifier.label.clone(),
                        group: group_name.clone(),
                        doc: modifier.doc.clone(),
                        repeatable: false,
                    });
                }

                if modifier.pinned || is_present {
                    push_grouped_row(&mut grouped_rows, &group_name, row_spec);
                    if is_present {
                        for extra_prop in all_projs.iter().skip(1) {
                            let mut sub_prop = extra_prop.clone();
                            if !sub_prop.meta.label.starts_with(&modifier.label) {
                                sub_prop.meta.label =
                                    format!("{} · {}", modifier.label, sub_prop.meta.label);
                            }
                            sub_prop.meta.order = modifier.order;
                            let sub_addr = base_address.with_path(
                                PropertyPath::modifier(&modifier.method_name)
                                    .child_field(&sub_prop.id),
                            );
                            let mut sub_row = UniversalRowSpec::from_session(
                                project,
                                session,
                                sub_addr,
                                sub_prop,
                            );
                            sub_row.conditions =
                                evaluate_row_conditions_with_parent(mod_conds, sub_row.conditions);
                            push_grouped_row(&mut grouped_rows, &group_name, sub_row);
                        }
                    }
                }
            }
        }
    }

    for (group_title, rows) in grouped_rows {
        let sec_id = format!("fluent_{}", group_title.to_ascii_lowercase().replace(' ', "_"));
        sections.push(UniversalSectionSpec::collapsible(
            sec_id,
            group_title,
            true,
            rows,
        ));
    }

    let token = session.mint_interaction_token();
    InvocationInspectorSpec {
        target_address: base_address,
        invocation: invocation.clone(),
        active_signature: resolved_sig,
        form: UniversalFormSpec {
            form_generation: session.form_generation(),
            sections,
            schemas,
        },
        addable_modifiers,
        execution,
        token,
    }
}

/// Convenience helper building and mounting an `InvocationInspector` directly from a
/// [`PropertySession`] and [`EditorProject`].
pub fn mount_or_reconcile_invocation_inspector_from_session(
    world: &mut World,
    inspector_root: Entity,
    project: &EditorProject,
    session: &mut PropertySession,
    base_address: PropertyAddress,
    invocation: &InvocationSchema,
    active_signature: Option<&SignatureKey>,
    execution: ExecutionContractSpec,
) {
    let spec = build_invocation_inspector_spec(
        project,
        session,
        base_address,
        invocation,
        active_signature,
        execution,
    );
    mount_or_reconcile_invocation_inspector(world, inspector_root, spec);
}

/// Incrementally mounts or reconciles `spec` onto `inspector_root`.
pub fn mount_or_reconcile_invocation_inspector(
    world: &mut World,
    inspector_root: Entity,
    spec: InvocationInspectorSpec,
) {
    mount_or_reconcile_invocation_inspector_with_target(
        world,
        inspector_root,
        inspector_root,
        spec,
    );
}

/// Incrementally mounts or reconciles `spec` onto `inspector_root`, routing all emitted entity
/// events to `event_target`.
pub fn mount_or_reconcile_invocation_inspector_with_target(
    world: &mut World,
    inspector_root: Entity,
    event_target: Entity,
    spec: InvocationInspectorSpec,
) {
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let mounted = if let Some(existing) = world
        .get::<MountedInvocationInspector>(inspector_root)
        .copied()
        && world.get_entity(existing.form_root).is_ok()
    {
        existing
    } else {
        super::row_shell::clear_children(world, inspector_root);

        let header_card = world
            .spawn((
                ChildOf(inspector_root),
                Node {
                    width: percent(100.0),
                    padding: UiRect::all(px(8.0)),
                    border: UiRect::all(px(1.0)),
                    border_radius: BorderRadius::all(px(RADIUS)),
                    ..column()
                },
                WidgetStyle::frame(SurfaceToken::Card, BorderToken::Card),
            ))
            .id();

        let title_row = world
            .spawn((
                ChildOf(header_card),
                Node {
                    width: percent(100.0),
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Center,
                    ..horizontal()
                },
            ))
            .id();
        let title_text = label(world, title_row, &spec.invocation.display_name, TextToken::Primary);
        let callable_badge = spawn_pill_badge(
            world,
            title_row,
            PillBadgeSpec {
                label: spec.invocation.callable.qualified_name(),
                icon: None,
                tone: PillTone::Accent,
                mono: true,
            },
        );
        let doc_text = label(
            world,
            header_card,
            spec.invocation.doc.as_deref().unwrap_or(""),
            TextToken::Muted,
        );
        let doc_font = widget_font(world, false, SMALL_SIZE);
        world.entity_mut(doc_text).insert(doc_font);
        let overload_slot = world.spawn((ChildOf(header_card), horizontal())).id();

        let form_root = world
            .spawn((
                ChildOf(inspector_root),
                Node {
                    width: percent(100.0),
                    ..column()
                },
            ))
            .id();

        let footer_row = world
            .spawn((
                ChildOf(inspector_root),
                Node {
                    width: percent(100.0),
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    ..horizontal()
                },
            ))
            .id();
        let add_prop_btn = button(world, footer_row, false, false);
        glyph(world, add_prop_btn, Icon::Plus, TextToken::Accent);
        let add_lbl = label(world, add_prop_btn, "Add Property", TextToken::Accent);
        let add_font = widget_font(world, false, SMALL_SIZE);
        world.entity_mut(add_lbl).insert(add_font);
        world
            .entity_mut(add_prop_btn)
            .observe(on_add_property_dropdown_trigger);

        let execution_card = world
            .spawn((
                ChildOf(inspector_root),
                Node {
                    width: percent(100.0),
                    padding: UiRect::axes(px(8.0), px(6.0)),
                    border: UiRect::all(px(1.0)),
                    border_radius: BorderRadius::all(px(RADIUS)),
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Center,
                    ..horizontal()
                },
                WidgetStyle::frame(SurfaceToken::Card, BorderToken::Card),
            ))
            .id();
        let exec_left = world.spawn((ChildOf(execution_card), horizontal())).id();
        glyph(world, exec_left, Icon::Timer, TextToken::Muted);
        label(world, exec_left, "Await Completion", TextToken::Primary);
        let binding_badge_slot = world.spawn((ChildOf(exec_left), horizontal())).id();

        let await_switch = spawn_headless_safe_await_switch(world, execution_card);

        let parts = MountedInvocationInspector {
            header_card,
            title_text,
            callable_badge,
            doc_text,
            overload_slot,
            form_root,
            footer_row,
            add_prop_btn,
            execution_card,
            await_switch,
            binding_badge_slot,
        };
        world.entity_mut(inspector_root).insert(parts);
        parts
    };

    // Update header metadata.
    let qualified = spec.invocation.callable.qualified_name();
    world
        .entity_mut(mounted.header_card)
        .insert(UniversalInvocationHeader {
            qualified_name: qualified.clone(),
            display_name: spec.invocation.display_name.clone(),
        });
    if let Some(mut t) = world.get_mut::<Text>(mounted.title_text) {
        t.0.clone_from(&spec.invocation.display_name);
    }
    if let Some(children) = world.get::<Children>(mounted.callable_badge).map(|c| c.to_vec()) {
        for ch in children {
            if let Some(mut t) = world.get_mut::<Text>(ch) {
                t.0.clone_from(&qualified);
            }
        }
    }
    let doc_str = spec.invocation.doc.as_deref().unwrap_or("");
    if let Some(mut t) = world.get_mut::<Text>(mounted.doc_text) {
        t.0 = doc_str.to_owned();
    }
    if let Some(mut n) = world.get_mut::<Node>(mounted.doc_text) {
        n.display = visible(!doc_str.trim().is_empty());
    }

    // Overload selector when `overloads.len() > 1`.
    super::row_shell::clear_children(world, mounted.overload_slot);
    if let Some(mut n) = world.get_mut::<Node>(mounted.overload_slot) {
        n.display = visible(spec.invocation.overloads.len() > 1);
    }
    if spec.invocation.overloads.len() > 1 {
        let opts: Vec<SegmentOption> = spec
            .invocation
            .overloads
            .iter()
            .map(|ov| SegmentOption {
                id: ov.signature.0.clone(),
                label: ov.signature.0.clone(),
                icon: None,
                disabled: false,
            })
            .collect();
        let seg = spawn_segmented_chips(
            world,
            mounted.overload_slot,
            spec.active_signature.as_str(),
            &opts,
        );
        set_segment_selection(world, seg, spec.active_signature.as_str());
        world
            .entity_mut(seg)
            .insert(OverloadSelectorBinding {
                inspector_root: event_target,
                target_address: spec.target_address.clone(),
                token: spec.token,
            })
            .observe(
                |ev: On<SegmentSelected>,
                 q: Query<&OverloadSelectorBinding>,
                 mut commands: Commands| {
                    if let Ok(ob) = q.get(ev.entity) {
                        commands.trigger(UniversalOverloadSelected {
                            entity: ob.inspector_root,
                            target_address: ob.target_address.clone(),
                            signature: SignatureKey::new(ev.selected_id.clone()),
                            token: ob.token,
                        });
                    }
                },
            );
    }

    // Reconcile the core form sections & rows (focus/IME/scrub/popover-safe!).
    mount_or_reconcile_universal_form_with_target(
        world,
        mounted.form_root,
        event_target,
        spec.form,
    );

    // Searchable `+ Add Property` button.
    let dropdown_opts: Vec<DropdownOption> = spec
        .addable_modifiers
        .iter()
        .map(|m| DropdownOption {
            id: m.method_name.clone(),
            label: m.label.clone(),
            subtitle: m.doc.clone(),
            group: Some(m.group.clone()),
            badge: Some(if m.repeatable {
                format!(".{}(…)+", m.method_name)
            } else {
                format!(".{}(…)", m.method_name)
            }),
            disabled: false,
        })
        .collect();
    let has_addable = !dropdown_opts.is_empty();
    if let Some(mut footer_node) = world.get_mut::<Node>(mounted.footer_row) {
        footer_node.display = visible(has_addable);
    }
    set_disabled(world, mounted.add_prop_btn, !has_addable);
    world.entity_mut(mounted.add_prop_btn).insert((
        UniversalAddPropertyButton {
            event_target,
            target_address: spec.target_address.clone(),
            options: dropdown_opts,
            token: spec.token,
        },
        UniversalTooltip("Add a fluent modifier property to this invocation".into()),
    ));

    // Unified `ExecutionContract` / `Await` toggle card.
    let show_exec = spec.invocation.is_awaitable || spec.execution.show_await_toggle;
    if let Some(mut exec_node) = world.get_mut::<Node>(mounted.execution_card) {
        exec_node.display = visible(show_exec);
    }
    if spec.execution.awaited {
        world.entity_mut(mounted.await_switch).insert(Checked);
    } else {
        world.entity_mut(mounted.await_switch).remove::<Checked>();
    }
    world
        .entity_mut(mounted.await_switch)
        .insert(UniversalAwaitToggle {
            event_target,
            target_address: spec.target_address,
            awaited: spec.execution.awaited,
            anchor: spec.execution.anchor,
            token: spec.token,
        });

    super::row_shell::clear_children(world, mounted.binding_badge_slot);
    if let Some(handle_name) = &spec.execution.result_binding {
        spawn_pill_badge(
            world,
            mounted.binding_badge_slot,
            PillBadgeSpec {
                label: format!("let {handle_name}"),
                icon: None,
                tone: PillTone::Driver,
                mono: true,
            },
        );
    }

    paint_widget_styles(world, inspector_root, &palette);
}

fn spawn_headless_safe_await_switch(world: &mut World, parent: Entity) -> Entity {
    let can_scene = world.contains_resource::<AssetServer>()
        && world.contains_resource::<Assets<bevy::scene::ScenePatch>>();
    let sw = if can_scene {
        let e = world
            .spawn_scene(bsn! { @PetalsSwitch })
            .expect("spawn PetalsSwitch")
            .id();
        world.entity_mut(e).insert(ChildOf(parent));
        e
    } else {
        let palette = world
            .get_resource::<PetalsPalette>()
            .copied()
            .unwrap_or_default();
        let e = world
            .spawn((
                ChildOf(parent),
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

    world
        .entity_mut(sw)
        .observe(
            move |ev: On<ValueChange<bool>>,
                  q: Query<&UniversalAwaitToggle, Without<InteractionDisabled>>,
                  mut commands: Commands| {
                if let Ok(tog) = q.get(ev.source) {
                    commands.trigger(UniversalAwaitToggled {
                        entity: tog.event_target,
                        target_address: tog.target_address.clone(),
                        awaited: ev.value,
                        anchor: tog.anchor.clone(),
                        token: tog.token,
                    });
                }
            },
        )
        .observe(
            move |ev: On<Activate>,
                  q: Query<(&UniversalAwaitToggle, Has<Checked>), Without<InteractionDisabled>>,
                  mut commands: Commands| {
                if let Ok((tog, checked)) = q.get(ev.entity) {
                    commands.trigger(UniversalAwaitToggled {
                        entity: tog.event_target,
                        target_address: tog.target_address.clone(),
                        awaited: !checked,
                        anchor: tog.anchor.clone(),
                        token: tog.token,
                    });
                }
            },
        );
    sw
}

fn on_add_property_dropdown_trigger(
    ev: On<Activate>,
    q_btn: Query<&UniversalAddPropertyButton, Without<InteractionDisabled>>,
    mut commands: Commands,
) {
    let anchor = ev.entity;
    let Ok(btn) = q_btn.get(anchor) else {
        return;
    };
    let inspector_root = btn.event_target;
    let target_address = btn.target_address.clone();
    let options = btn.options.clone();
    let token = btn.token;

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
        let mut closed_same = false;
        for (ov_root, ov_anchor) in open {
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
                selected: None,
                width: 280.0,
                max_height: 340.0,
            },
        );
        world.entity_mut(dropdown.root).observe(
            move |sel: On<DropdownSelected>, mut commands: Commands| {
                commands.trigger(UniversalAddModifierRequested {
                    entity: inspector_root,
                    target_address: target_address.clone(),
                    method_name: sel.option_id.clone(),
                    token,
                });
            },
        );
    });
}

fn extract_modifier_primary_property(modifier: &FluentModifierSchema) -> PropertySchema {
    extract_modifier_all_properties(modifier)
        .into_iter()
        .next()
        .unwrap_or_else(|| {
            let mut fallback = PropertySchema::new(modifier.method_name.clone(), ValueDomain::String);
            fallback.meta.label = modifier.label.clone();
            fallback
        })
}

fn extract_modifier_all_properties(modifier: &FluentModifierSchema) -> Vec<PropertySchema> {
    if let Some(ov) = modifier.overloads.first() {
        if !ov.projections.is_empty() {
            let mut out: Vec<PropertySchema> =
                ov.projections.iter().map(|p| p.property.clone()).collect();
            if !modifier.label.trim().is_empty()
                || out[0].meta.label.trim().is_empty()
                || out[0].meta.label == out[0].id
            {
                out[0].meta.label = modifier.label.clone();
            }
            return out;
        }
        if ov.params.is_empty() {
            // Zero-arg flag modifier (e.g. `.loop()`, `.show()`): represent as Bool flag.
            let mut flag = PropertySchema::new(modifier.method_name.clone(), ValueDomain::Bool);
            flag.meta.label = modifier.label.clone();
            return vec![flag];
        }
    }
    let mut fallback = PropertySchema::new(modifier.method_name.clone(), ValueDomain::String);
    fallback.meta.label = modifier.label.clone();
    vec![fallback]
}

fn evaluate_modifier_conditions(
    project: &EditorProject,
    session: &PropertySession,
    address: &PropertyAddress,
    modifier: &FluentModifierSchema,
) -> super::row_shell::RowConditionState {
    let mut meta = hiraku_schema::UiMeta::default();
    meta.visible_when.clone_from(&modifier.visible_when);
    meta.enabled_when.clone_from(&modifier.enabled_when);
    meta.active_when.clone_from(&modifier.active_when);
    evaluate_row_conditions(&meta, &|expr: &ConditionExpr| {
        session.eval_condition_at(project, address, expr)
    })
}

fn push_grouped_row(
    groups: &mut Vec<(String, Vec<UniversalRowSpec>)>,
    group_name: &str,
    row: UniversalRowSpec,
) {
    if let Some((_, list)) = groups.iter_mut().find(|(g, _)| g == group_name) {
        list.push(row);
    } else {
        groups.push((group_name.to_owned(), vec![row]));
    }
}

const fn fluent_group_rank(group: &str) -> u16 {
    if eq_bytes(group.as_bytes(), b"Character") {
        10
    } else if eq_bytes(group.as_bytes(), b"Transform") || eq_bytes(group.as_bytes(), b"Layout") {
        20
    } else if eq_bytes(group.as_bytes(), b"Appearance") {
        30
    } else if eq_bytes(group.as_bytes(), b"Audio") {
        40
    } else if eq_bytes(group.as_bytes(), b"Playback") {
        45
    } else if eq_bytes(group.as_bytes(), b"Timing") {
        50
    } else if eq_bytes(group.as_bytes(), b"Motion") {
        60
    } else if eq_bytes(group.as_bytes(), b"Options") {
        70
    } else if eq_bytes(group.as_bytes(), b"Properties") {
        80
    } else if eq_bytes(group.as_bytes(), b"Actions") {
        90
    } else {
        100
    }
}

const fn eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

fn capitalize_ascii(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

impl Default for InteractionToken {
    fn default() -> Self {
        Self {
            session_id: SessionId::new(1),
            form_generation: 1,
            interaction_id: 1,
        }
    }
}
