//! Schema-driven UI Widget & Modifier Universal Inspector integration (`SchemaDomain::Ui`).
//!
//! Connects UI Editor widget & fluent modifier inspection directly to:
//! - `crate::model::ui_document::ui_universal_schema_bundle()` (`universal_schema_bundle(ScriptDomain::Ui)`),
//! - `crate::model::universal_inspector::{PropertySession, HksSourceBackend}`, and
//! - `crate::ui::universal_inspector::{StatementFrame, InvocationInspector, PropertyRowShell, PropertyDrawerRegistry}`
//! (Astra Architecture Review §6.1, §7.3, §8, §9.2, §12 Phase 5).

use std::collections::HashMap;

use bevy::feathers::constants::fonts;
use bevy::input_focus::InputFocus;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::{EditableText, FontSourceTemplate, TextEditChange};
use bevy::ui::InteractionDisabled;
use bevy::window::SystemCursorIcon;
use hiraku_petals::{
    PetalsColorSwatchState, PetalsTextInput, PetalsTextInputContainer, sync_color_swatch_with_driver,
};
use hiraku_schema::{
    ArgProjection, CallableKey, ColorEncoding, ExpressionMode, FluentCardinality, InvocationSchema,
    InvocationVariantSchema, NumericPolicy, NumericRange, ParameterOmission, PluginSchemaBundle,
    PropertyLiteral, PropertySchema, ScriptDomain, SignatureKey, ValueDomain,
};
use hiraku_script::{
    CallParamSpec, CallShapeSignature, ConstValue, Expr, ExprKind, ParameterOmission as CallOmission,
    Span, Stmt, bind_call_shape,
    cst::{SyntaxToken, SyntaxTree},
    lex::TokenKind,
    split_call_arguments,
};

use super::actions::ON_CHANGE_PRESETS;
use super::components::{
    AddUiModifierChip, QuickModifierPresetChip, RemoveUiModifierBtn, UiModifierValueInput,
};
use super::inspector::spawn_section_title;
use super::state::{UiEditorState, apply_ui_source_edit, quick_hash};
use crate::layout::Tooltip;
use crate::model::EditorProject;
use crate::model::command_list::{EditPlan, SourcePatch};
use crate::model::ui_document::{
    UiModuleOutline, UiWidgetKind, UiWidgetNode, encode_hks_ui_string_literal,
    harvest_ui_document_schema_bundle, hash_ui_document_schema_surface,
    parse_ui_document_entry_with_env,
    remove_widget_modifier_at, ui_modifier_applies_to_widget, ui_modifier_catalog,
    ui_modifier_color_encoding, ui_modifier_numeric_policy, ui_modifier_requires_trailing_block,
    ui_modifier_spec, ui_universal_schema_bundle, ui_widget_invocation_schema,
    upsert_widget_modifier, upsert_widget_modifier_at,
};
use crate::model::universal_inspector::{
    ChannelEdit, ChannelMask, EditAnchor, InteractionToken, LeafWrite, PathSegment, Presence,
    PropertyAddress, PropertyPath, PropertySession, ReadValue, TargetId,
};
use crate::theme::colors;
use crate::ui::universal_inspector::{
    ExecutionContractSpec, SchemaCatalog, StatementFrameSpec, UniversalAddModifierRequested,
    UniversalCatalogResolver, UniversalFormState, UniversalJumpToSourceRequested,
    UniversalOverloadSelected, UniversalPropertyAction, UniversalPropertyEdited,
    UniversalStatementAction, UniversalStatementActionRequested, build_invocation_inspector_spec,
    default_literal_for_schema, is_universal_row_active, mount_or_reconcile_invocation_inspector,
    mount_or_reconcile_statement_frame,
};
use crate::ui::widgets::{FieldSync, QuickPickActivated, should_emit_text_edit};

/// Returns the `ScriptDomain::Ui` [`ColorEncoding`] (specifically `ColorEncoding::Float01` for
/// `.surface`, `.hoveredSurface`, `.color`, `.overlay`, `.tint`) directly from
/// `universal_schema_bundle(ScriptDomain::Ui)`, with zero hardcoded method-name tables.
pub fn ui_color_encoding_for_modifier(method: &str) -> Option<ColorEncoding> {
    ui_modifier_color_encoding(method)
}

/// Returns the authoritative [`NumericPolicy`] (soft/hard [`NumericRange`] + optional
/// `NumericContract`) for `method` directly from `universal_schema_bundle(ScriptDomain::Ui)`.
pub fn ui_numeric_policy_for_modifier(method: &str) -> Option<NumericPolicy> {
    ui_modifier_numeric_policy(method)
}

/// Returns the authoring soft/hard [`NumericRange`] for `method` from `SchemaDomain::Ui`.
pub fn ui_numeric_range_for_modifier(method: &str) -> Option<NumericRange> {
    ui_numeric_policy_for_modifier(method).map(|p| p.authoring)
}

#[derive(Clone, Debug)]
struct PromotedEnumScrub {
    parent_address: PropertyAddress,
    parent_schema: PropertySchema,
    variant: String,
    payload: Vec<PropertyLiteral>,
}

/// Persistent Layer-2 [`PropertySession`] state backing the UI Editor Inspector.
#[derive(Resource)]
pub(crate) struct UiEditorInspectorSession {
    pub(crate) session: PropertySession,
    /// Explicit overload choices keyed by `(doc_path, anchor_start)` ->
    /// `((head_arg_count, has_trailing_block), SignatureKey)`, validated against the current
    /// parsed AST call shape so Undo/external source edits never display a stale signature.
    pub(crate) selected_overloads: HashMap<(String, usize), ((usize, bool), SignatureKey)>,
    /// Immutable `EditAnchor` captured at the exact moment each `InteractionToken` was minted.
    pub(crate) token_anchors: HashMap<InteractionToken, EditAnchor>,
    /// Effective `PropertyAddress` of any in-flight live scrub so `CancelScrub` validates both
    /// `InteractionToken` and target address ownership.
    pub(crate) active_scrub_address: Option<PropertyAddress>,
    synced_doc_key: Option<(String, u64)>,
    synced_catalog_key: Option<(usize, u64)>,
    promoted_enum_scrub: Option<PromotedEnumScrub>,
}

impl Default for UiEditorInspectorSession {
    fn default() -> Self {
        Self {
            session: PropertySession::new()
                .with_schema_bundles(vec![ui_universal_schema_bundle().clone()]),
            selected_overloads: HashMap::new(),
            token_anchors: HashMap::new(),
            active_scrub_address: None,
            synced_doc_key: None,
            synced_catalog_key: None,
            promoted_enum_scrub: None,
        }
    }
}

impl UiEditorInspectorSession {
    /// Refreshes the active UI `.hks` document's harvested helper/function/struct schemas whenever
    /// top-level declarations, `///` doc comments, `@:...` authoring attributes, or `= const`
    /// defaults change — while ignoring function body statement edits so `session.form_generation()`
    /// stays completely stable across widget property & modifier scrubs!
    pub(crate) fn sync_document_schemas(
        &mut self,
        doc_path: &str,
        source: &str,
        outline: &UiModuleOutline,
    ) {
        let sig_hash = hash_ui_document_schema_surface(source, outline);
        let key = (doc_path.to_owned(), sig_hash);
        if self.synced_doc_key.as_ref() == Some(&key) {
            return;
        }

        let mut base = ui_universal_schema_bundle().clone();
        // Alias `"scroll"` -> `"scrollable"` so legacy `scroll { ... }` widgets resolve directly
        // in `HksSourceBackend` without special cases.
        let scroll_key = CallableKey::global(ScriptDomain::Ui, "scroll");
        if base.invocation(&scroll_key).is_none()
            && let Some(scrollable) = base
                .invocation(&CallableKey::global(ScriptDomain::Ui, "scrollable"))
                .cloned()
        {
            let mut alias = scrollable;
            alias.callable = scroll_key;
            base.invocations.push(alias);
        }

        let doc_bundle = harvest_ui_document_schema_bundle(source, outline);
        self.session.set_schema_bundles(vec![base, doc_bundle]);
        self.token_anchors.clear();
        self.synced_doc_key = Some(key);
    }

    pub(crate) fn sync_catalog_resolver(&mut self, world: &mut World, project: &EditorProject) {
        let asset_sig = project.assets.engine_catalog.textures.len()
            ^ (project.assets.fonts.len() << 16)
            ^ (project.assets.engine_catalog.sfx.len() << 24);
        let key = (asset_sig, project.authoring_index.index_generation);
        if self.synced_catalog_key == Some(key) {
            return;
        }
        let resolver = UniversalCatalogResolver::from_editor_project(project);
        world.insert_resource(resolver);
        self.synced_catalog_key = Some(key);
    }
}

#[derive(Component, Clone)]
struct MountedUiUniversalInspectorHosts {
    block_wrapper_host: Entity,
    direct_invocation_host: Entity,
    mounted_target_key: Option<(String, Option<String>, usize, String)>,
}

/// Incrementally mounts or reconciles the `StatementFrame` (`BlockWrapper` for `ContentBuilder`
/// containers like `button(idx) { text(lbl) }.size(...)`, `canvas`, `column`, `row`, `toggle`,
/// `scrollable`, `choiceOptions`) or direct `InvocationInspector` (for leaf widgets `image`,
/// `text`, `slider`, `checkbox`, `progress`, `textInput`, `spacer`, `term`) onto `universal_slot`
/// without tearing down active focus, IME composition, drag scrubs, or open popovers!
pub(super) fn mount_or_reconcile_ui_widget_universal_inspector(
    world: &mut World,
    universal_slot: Entity,
    doc_path: &str,
    active_entry: Option<&str>,
    node: &UiWidgetNode,
) {
    world.init_resource::<UiEditorInspectorSession>();
    world.init_resource::<crate::ui::universal_inspector::PropertyDrawerRegistry>();
    world.init_resource::<UniversalCatalogResolver>();

    let hosts = if let Some(existing) = world
        .get::<MountedUiUniversalInspectorHosts>(universal_slot)
        .cloned()
        && world.get_entity(existing.block_wrapper_host).is_ok()
        && world.get_entity(existing.direct_invocation_host).is_ok()
    {
        existing
    } else {
        clear_entity_children(world, universal_slot);
        let block_wrapper_host = world
            .spawn((
                ChildOf(universal_slot),
                Node {
                    width: percent(100.0),
                    display: Display::None,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(6.0),
                    ..default()
                },
            ))
            .observe(on_ui_universal_property_edited)
            .observe(on_ui_universal_add_modifier_requested)
            .observe(on_ui_universal_overload_selected)
            .observe(on_ui_universal_jump_to_source)
            .observe(on_ui_universal_statement_action)
            .id();

        let direct_invocation_host = world
            .spawn((
                ChildOf(universal_slot),
                Node {
                    width: percent(100.0),
                    display: Display::None,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(6.0),
                    ..default()
                },
            ))
            .observe(on_ui_universal_property_edited)
            .observe(on_ui_universal_add_modifier_requested)
            .observe(on_ui_universal_overload_selected)
            .observe(on_ui_universal_jump_to_source)
            .id();

        let created = MountedUiUniversalInspectorHosts {
            block_wrapper_host,
            direct_invocation_host,
            mounted_target_key: None,
        };
        world.entity_mut(universal_slot).insert(created.clone());
        created
    };

    let next_target_key = (
        doc_path.to_owned(),
        active_entry.map(str::to_owned),
        node.id,
        node.callee_name.clone(),
    );
    let switched_widget = hosts.mounted_target_key.as_ref() != Some(&next_target_key);

    // Sync document schemas & catalog resolver, then build the `InvocationInspectorSpec` from
    // `PropertySession` without cloning `EditorProject`.
    let built = world.resource_scope(|world, project: Mut<EditorProject>| {
        let outline = world
            .get_resource::<UiEditorState>()
            .map(|s| s.model.outline.clone())
            .unwrap_or_default();
        let (doc_source, doc_generation) = project
            .documents
            .get(doc_path)
            .map(|d| (d.source.as_str(), d.source_generation))
            .unwrap_or(("", 0));

        world.resource_scope(
            |world, mut insp_session: Mut<UiEditorInspectorSession>| {
                if switched_widget {
                    insp_session.promoted_enum_scrub = None;
                    insp_session.active_scrub_address = None;
                }
                insp_session.sync_document_schemas(doc_path, doc_source, &outline);
                insp_session.sync_catalog_resolver(world, &project);

                let callable = CallableKey::global(ScriptDomain::Ui, node.callee_name.clone());
                let resolved_inv = insp_session
                    .session
                    .resolve_invocation_schema(&callable)
                    .cloned()
                    .or_else(|| {
                        let mut fallback =
                            ui_widget_invocation_schema(&node.callee_name)?.clone();
                        fallback.callable = callable.clone();
                        Some(fallback)
                    })?;

                // Exclude trailing-block event/content-builder modifiers from `InvocationInspector`
                // (handled by `button_action_slot` and `block_modifiers_slot`).
                let mut inv_for_inspector = resolved_inv;
                inv_for_inspector
                    .fluent_modifiers
                    .retain(|fm| !ui_modifier_requires_trailing_block(&fm.method_name));

                let anchor_start = node.invocation_span.start;
                let current_shape = (node.head_arg_count, node.block_span.is_some());
                let cached_valid_sig = insp_session
                    .selected_overloads
                    .get(&(doc_path.to_owned(), anchor_start))
                    .and_then(|(cached_shape, cached_sig)| {
                        if *cached_shape == current_shape
                            && let Some(ov) = inv_for_inspector.overload(cached_sig)
                            && root_call_binds_to_overload(
                                doc_source,
                                anchor_start,
                                &node.callee_name,
                                ov,
                            )
                        {
                            Some(cached_sig.clone())
                        } else {
                            None
                        }
                    });
                if cached_valid_sig.is_none() {
                    insp_session
                        .selected_overloads
                        .remove(&(doc_path.to_owned(), anchor_start));
                }
                let active_sig = cached_valid_sig
                    .or_else(|| detect_active_overload_signature(&inv_for_inspector, node));

                let anchor_span = Span::new(
                    node.invocation_span.start,
                    node.invocation_span
                        .end
                        .saturating_sub(node.invocation_span.start) as u32,
                );

                let target = TargetId::hks_invocation(callable, anchor_start..anchor_start);
                let base_address = PropertyAddress::new(doc_path, target, PropertyPath::root());

                let inv_spec = build_invocation_inspector_spec(
                    &project,
                    &mut insp_session.session,
                    base_address,
                    &inv_for_inspector,
                    active_sig.as_ref(),
                    ExecutionContractSpec::default(),
                );
                let immutable_anchor = EditAnchor::new(
                    doc_generation,
                    inv_spec.active_signature.clone(),
                    anchor_span,
                );
                if insp_session.token_anchors.len() > 256 {
                    let cur_form_gen = insp_session.session.form_generation();
                    insp_session
                        .token_anchors
                        .retain(|tok, _| tok.form_generation == cur_form_gen);
                }
                insp_session
                    .token_anchors
                    .insert(inv_spec.token, immutable_anchor);

                let is_block_wrapper = StatementFrameSpec::invocation_is_block_wrapper(
                    &inv_for_inspector,
                    active_sig.as_ref(),
                );
                Some((inv_spec, is_block_wrapper))
            },
        )
    });

    let Some((inv_spec, is_block_wrapper)) = built else {
        return;
    };

    if switched_widget {
        if !is_universal_row_active(world, hosts.block_wrapper_host) {
            reset_nested_universal_forms(world, hosts.block_wrapper_host);
        }
        if !is_universal_row_active(world, hosts.direct_invocation_host) {
            reset_nested_universal_forms(world, hosts.direct_invocation_host);
        }
    }

    if is_block_wrapper {
        if let Some(mut n) = world.get_mut::<Node>(hosts.block_wrapper_host) {
            n.display = Display::Flex;
        }
        if let Some(mut n) = world.get_mut::<Node>(hosts.direct_invocation_host) {
            n.display = Display::None;
        }
        let frame_spec = StatementFrameSpec::block_wrapper(inv_spec, node.body_stmt_count);
        mount_or_reconcile_statement_frame(world, hosts.block_wrapper_host, frame_spec);
    } else {
        if let Some(mut n) = world.get_mut::<Node>(hosts.direct_invocation_host) {
            n.display = Display::Flex;
        }
        if let Some(mut n) = world.get_mut::<Node>(hosts.block_wrapper_host) {
            n.display = Display::None;
        }
        mount_or_reconcile_invocation_inspector(world, hosts.direct_invocation_host, inv_spec);
    }

    if let Some(mut h) = world.get_mut::<MountedUiUniversalInspectorHosts>(universal_slot) {
        h.mounted_target_key = Some(next_target_key);
    }
}

fn detect_active_overload_signature(
    inv: &InvocationSchema,
    node: &UiWidgetNode,
) -> Option<SignatureKey> {
    if inv.overloads.len() <= 1 {
        return inv.overloads.first().map(|ov| ov.signature.clone());
    }
    inv.overloads
        .iter()
        .find(|ov| {
            ov.params.iter().filter(|p| !p.is_trailing_callable).count() == node.head_arg_count
        })
        .or_else(|| inv.overloads.first())
        .map(|ov| ov.signature.clone())
}

fn reset_nested_universal_forms(world: &mut World, root: Entity) {
    let mut stack = vec![root];
    let mut form_entities = Vec::new();
    while let Some(ent) = stack.pop() {
        if let Some(children) = world.get::<Children>(ent) {
            stack.extend(children.iter());
        }
        if world.get::<UniversalFormState>(ent).is_some() {
            form_entities.push(ent);
        }
    }
    for form_ent in form_entities {
        world.entity_mut(form_ent).remove::<UniversalFormState>();
        clear_entity_children(world, form_ent);
    }
}

pub(super) fn clear_entity_children(world: &mut World, parent: Entity) {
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

// ---------------------------------------------------------------------------
// Universal Inspector Event Observers (`PropertySession` + `HksSourceBackend`)
// ---------------------------------------------------------------------------

fn is_hks_static_literal_expr(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Null
        | ExprKind::Bool(_)
        | ExprKind::Integer(_)
        | ExprKind::Duration(_)
        | ExprKind::Number { .. }
        | ExprKind::Symbol(_) => true,
        ExprKind::String {
            env,
            interpolations,
            ..
        } => env.is_empty() && interpolations.is_empty(),
        ExprKind::UnaryMinus(inner) => matches!(
            inner.kind,
            ExprKind::Integer(_) | ExprKind::Duration(_) | ExprKind::Number { .. }
        ),
        ExprKind::Tuple(items) | ExprKind::List(items) => {
            items.iter().all(is_hks_static_literal_expr)
        }
        ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => {
            fields.iter().all(|f| is_hks_static_literal_expr(&f.value))
        }
        ExprKind::Call {
            callee,
            arguments,
            trailing_block: None,
            ..
        } if matches!(callee.kind, ExprKind::Symbol(_)) => {
            arguments.iter().all(|a| is_hks_static_literal_expr(&a.value))
        }
        _ => false,
    }
}

fn is_hks_static_literal_snippet(snippet: &str) -> bool {
    let trimmed = snippet.trim();
    if trimmed.is_empty() {
        return false;
    }
    let probe = format!("__probe({trimmed})\n");
    let Ok(prog) = hiraku_script::parse_program(&probe) else {
        return false;
    };
    let [Stmt::Expr(call_expr)] = prog.statements.as_slice() else {
        return false;
    };
    let ExprKind::Call {
        arguments,
        trailing_block: None,
        ..
    } = &call_expr.kind
    else {
        return false;
    };
    arguments.len() == 1 && is_hks_static_literal_expr(&arguments[0].value)
}

fn normalize_ui_driver_write(schema: &PropertySchema, write: &LeafWrite) -> LeafWrite {
    let LeafWrite::SetDriverExpr {
        channel,
        expr_source,
        mode,
    } = write
    else {
        return write.clone();
    };
    let trimmed = expr_source.trim();
    if matches!(
        *mode,
        ExpressionMode::Immediate | ExpressionMode::ReactiveBinding
    ) && trimmed.starts_with('{')
        && trimmed.ends_with('}')
        && trimmed.len() >= 2
    {
        let inner = trimmed[1..trimmed.len() - 1].trim();
        if !inner.is_empty() && !is_hks_static_literal_snippet(inner) {
            return LeafWrite::SetDriverExpr {
                channel: *channel,
                expr_source: inner.to_owned(),
                mode: *mode,
            };
        }
    }
    if channel.is_none()
        && *mode == ExpressionMode::Immediate
        && is_hks_static_literal_snippet(trimmed)
        && schema
            .meta
            .expression_modes
            .contains(&ExpressionMode::ReactiveGetter)
    {
        return LeafWrite::SetDriverExpr {
            channel: None,
            expr_source: trimmed.to_owned(),
            mode: ExpressionMode::ReactiveGetter,
        };
    }
    write.clone()
}

fn is_zero_arg_flag_modifier_off(address: &PropertyAddress, write: &LeafWrite) -> bool {
    matches!(
        (address.path.segments(), write),
        (
            [PathSegment::Modifier(method)],
            LeafWrite::SetLiteral(PropertyLiteral::Bool(false))
        ) if ui_modifier_spec(method).is_some_and(|s| s.is_zero_arg)
    )
}

fn resolve_promoted_payload_enum_write(
    project: &EditorProject,
    insp_session: &mut UiEditorInspectorSession,
    address: &PropertyAddress,
    write: &LeafWrite,
    committed: bool,
) -> Option<(PropertyAddress, PropertySchema, LeafWrite)> {
    let LeafWrite::SetLiteral(lit) = write else {
        return None;
    };
    let [
        PathSegment::Modifier(method),
        PathSegment::VariantPayload { variant, prop },
    ] = address.path.segments()
    else {
        return None;
    };

    let parent_addr = address.with_path(PropertyPath::modifier(method.clone()));

    if let Some(active) = &mut insp_session.promoted_enum_scrub
        && active.parent_address == parent_addr
        && active.variant == *variant
    {
        if let ValueDomain::Enum(eref) = &active.parent_schema.domain
            && let Some(es) = insp_session.session.resolve_enum_schema(eref)
            && let Some(vs) = es.variant(variant)
            && let Some(slot_idx) = vs.payload.iter().position(|p| p.id == *prop)
            && slot_idx < active.payload.len()
        {
            active.payload[slot_idx] = lit.clone();
        }
        let out = (
            active.parent_address.clone(),
            active.parent_schema.clone(),
            LeafWrite::SelectVariant {
                variant: active.variant.clone(),
                payload: active.payload.clone(),
            },
        );
        if committed {
            insp_session.promoted_enum_scrub = None;
        }
        return Some(out);
    }

    // Check if the parent `PayloadEnum` modifier is currently omitted (`Presence::Absent`).
    let TargetId::HksInvocation { callable, .. } = &address.target else {
        return None;
    };
    let fm = insp_session
        .session
        .resolve_invocation_schema(callable)
        .and_then(|inv| inv.fluent_modifier(method))?;
    let parent_schema = fm.overloads.first()?.projections.first()?.property.clone();
    let ValueDomain::Enum(eref) = &parent_schema.domain else {
        return None;
    };

    let snap = insp_session.session.read(project, &parent_addr, &parent_schema);
    if snap.presence != Presence::Absent {
        return None;
    }

    let es = insp_session.session.resolve_enum_schema(eref)?.clone();
    let vs = es.variant(variant)?;
    let schemas = SchemaCatalog::from_session(&insp_session.session);
    let mut payload: Vec<PropertyLiteral> = vs
        .payload
        .iter()
        .map(|p| {
            p.meta
                .suggested_value
                .clone()
                .unwrap_or_else(|| default_literal_for_schema(p, &schemas))
        })
        .collect();
    let slot_idx = vs.payload.iter().position(|p| p.id == *prop)?;
    payload[slot_idx] = lit.clone();

    if !committed {
        insp_session.promoted_enum_scrub = Some(PromotedEnumScrub {
            parent_address: parent_addr.clone(),
            parent_schema: parent_schema.clone(),
            variant: variant.clone(),
            payload: payload.clone(),
        });
    }

    Some((
        parent_addr,
        parent_schema,
        LeafWrite::SelectVariant {
            variant: variant.clone(),
            payload,
        },
    ))
}

fn sync_ui_editor_after_session_mutation(
    project: &mut EditorProject,
    state: &mut UiEditorState,
    doc_path: &str,
    finalized: bool,
) {
    if let Some(current_src) = project.documents.get(doc_path).map(|d| d.source.clone()) {
        let env = state.build_preview_environment(project, &current_src);
        state.model = parse_ui_document_entry_with_env(
            &current_src,
            &env,
            state.active_entry.as_deref(),
        );
        state.last_doc_source_hash = quick_hash(&current_src);
        state.last_active_doc = state.active_doc.clone();
        state.last_active_entry = state.active_entry.clone();
    }
    if finalized {
        project.sync_authoring_index();
        state.authoring_index.sync_project(project);
        state.left_dirty = true;
        state.diag_dirty = true;
        state.inspector_dirty = true;
    }
    state.last_project_revision = project.revision;
    state.canvas_dirty = true;
}

fn on_ui_universal_property_edited(
    ev: On<UniversalPropertyEdited>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut insp_session: ResMut<UiEditorInspectorSession>,
    mut commands: Commands,
) {
    let doc_path = ev.address.document.as_str().to_owned();

    match &ev.action {
        UniversalPropertyAction::Write(write) => {
            if is_zero_arg_flag_modifier_off(&ev.address, write) {
                insp_session.promoted_enum_scrub = None;
                if insp_session
                    .session
                    .revert_to_default(
                        &mut project,
                        &ev.address,
                        &ev.schema,
                        ev.anchor.as_ref(),
                        Some(ev.token),
                    )
                    .is_ok()
                {
                    sync_ui_editor_after_session_mutation(&mut project, &mut state, &doc_path, true);
                }
                return;
            }

            let (eff_addr, eff_schema, eff_write, eff_anchor) =
                if let Some((p_addr, p_schema, p_write)) = resolve_promoted_payload_enum_write(
                    &project,
                    &mut insp_session,
                    &ev.address,
                    write,
                    ev.committed,
                ) {
                    (p_addr, p_schema, p_write, None)
                } else {
                    (
                        ev.address.clone(),
                        ev.schema.clone(),
                        normalize_ui_driver_write(&ev.schema, write),
                        ev.anchor.clone(),
                    )
                };

            let res = if ev.committed {
                insp_session.session.commit(
                    &mut project,
                    &eff_addr,
                    &eff_schema,
                    eff_write.clone(),
                    eff_anchor.as_ref(),
                    Some(ev.token),
                )
            } else {
                insp_session.session.scrub_preview(
                    &mut project,
                    &eff_addr,
                    &eff_schema,
                    eff_write.clone(),
                    eff_anchor.as_ref(),
                    Some(ev.token),
                )
            };

            if res.is_ok() {
                if ev.committed {
                    insp_session.active_scrub_address = None;
                } else {
                    insp_session.active_scrub_address = Some(ev.address.clone());
                }
                sync_ui_editor_after_session_mutation(
                    &mut project,
                    &mut state,
                    &doc_path,
                    ev.committed,
                );

                // Keep mounted color swatch live-previewing during open ColorPanelPopover drags
                // without tearing down the open popover.
                if !ev.committed
                    && let LeafWrite::SetChannels(_) = &eff_write
                {
                    let snap = insp_session.session.read(&project, &eff_addr, &eff_schema);
                    let source_ctrl = ev.source_control;
                    let has_driven = snap.value.has_driven_channel();
                    if let crate::model::universal_inspector::ReadValue::Composite { channels } =
                        &snap.value
                    {
                        let has_alpha = channels.len() >= 4;
                        let mut rgba = [1.0_f32; 4];
                        for (idx, ch) in channels.iter().take(4).enumerate() {
                            if let Some(v) = ch.to_lossy_f64() {
                                rgba[idx] = (v as f32).clamp(0.0, 1.0);
                            }
                        }
                        commands.queue(move |world: &mut World| {
                            if world.get::<PetalsColorSwatchState>(source_ctrl).is_some() {
                                sync_color_swatch_with_driver(
                                    world,
                                    source_ctrl,
                                    rgba,
                                    has_alpha,
                                    false,
                                    has_driven,
                                    false,
                                );
                            }
                        });
                    }
                }
            }
        }
        UniversalPropertyAction::RevertToDefault => {
            insp_session.promoted_enum_scrub = None;
            insp_session.active_scrub_address = None;
            if insp_session
                .session
                .revert_to_default(
                    &mut project,
                    &ev.address,
                    &ev.schema,
                    ev.anchor.as_ref(),
                    Some(ev.token),
                )
                .is_ok()
            {
                sync_ui_editor_after_session_mutation(&mut project, &mut state, &doc_path, true);
            }
        }
        UniversalPropertyAction::CancelScrub => {
            if insp_session.session.validate_interaction_token(&ev.token).is_err() {
                return;
            }
            if let Some(active_addr) = &insp_session.active_scrub_address
                && *active_addr != ev.address
            {
                return;
            }
            insp_session.promoted_enum_scrub = None;
            insp_session.active_scrub_address = None;
            if insp_session.session.cancel_scrub(&mut project) {
                sync_ui_editor_after_session_mutation(&mut project, &mut state, &doc_path, true);
            }
        }
    }
}

fn on_ui_universal_add_modifier_requested(
    ev: On<UniversalAddModifierRequested>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut insp_session: ResMut<UiEditorInspectorSession>,
) {
    let TargetId::HksInvocation { callable, .. } = &ev.target_address.target else {
        return;
    };
    let Some(inv) = insp_session
        .session
        .resolve_invocation_schema(callable)
        .cloned()
    else {
        return;
    };
    let Some(fm) = inv.fluent_modifier(&ev.method_name) else {
        return;
    };
    let Some(ov) = fm.overloads.first() else {
        return;
    };

    let mod_addr = ev
        .target_address
        .with_path(PropertyPath::modifier(ev.method_name.clone()));
    let (prop_schema, write) = if ov.params.is_empty() {
        (
            PropertySchema::new(ev.method_name.clone(), ValueDomain::Bool),
            LeafWrite::SetLiteral(PropertyLiteral::Bool(true)),
        )
    } else if let Some(proj) = ov.projections.first() {
        match &proj.projection {
            ArgProjection::Composite { channels } => {
                let mut rgba = [1.0_f32; 4];
                for (i, ch) in channels.iter().take(4).enumerate() {
                    rgba[i] = (ch.suggested_seed as f32).clamp(0.0, 1.0);
                }
                let mask = ChannelMask::first_n(channels.len()).bits();
                let encoding = ui_color_encoding_for_modifier(&ev.method_name)
                    .unwrap_or(ColorEncoding::Float01);
                (
                    proj.property.clone(),
                    LeafWrite::SetChannels(ChannelEdit::from_rgba_f32(rgba, mask, encoding)),
                )
            }
            ArgProjection::Single { .. } => {
                if ev.method_name == "size"
                    && let Some(sel) = state.selected_widget
                    && let Some(node) = state.model.node(sel)
                {
                    let w = f64::from(node.resolved_rect[2].round().max(8.0));
                    (
                        proj.property.clone(),
                        LeafWrite::SetLiteral(PropertyLiteral::dim_px(w)),
                    )
                } else if let Some(PropertyLiteral::Enum {
                    variant, payload, ..
                }) = proj.property.meta.suggested_value.clone()
                    && !payload.is_empty()
                {
                    (
                        proj.property.clone(),
                        LeafWrite::SelectVariant { variant, payload },
                    )
                } else {
                    let schemas = SchemaCatalog::from_session(&insp_session.session);
                    let mut seed = proj
                        .property
                        .meta
                        .suggested_value
                        .clone()
                        .unwrap_or_else(|| default_literal_for_schema(&proj.property, &schemas));
                    if matches!(&seed, PropertyLiteral::String(s) if s.is_empty())
                        && let Some(default_tex) = project.assets.default_background_id()
                        && matches!(
                            proj.property.subtype,
                            hiraku_schema::PropertySubType::AssetPath(
                                hiraku_schema::AssetKind::Texture
                            )
                        )
                    {
                        seed = PropertyLiteral::string(default_tex);
                    }
                    (proj.property.clone(), LeafWrite::SetLiteral(seed))
                }
            }
            ArgProjection::RecordExpand { .. } => return,
        }
    } else {
        return;
    };

    let final_write = if fm.cardinality == FluentCardinality::Sequential {
        LeafWrite::AppendSequentialModifier(Box::new(write))
    } else {
        write
    };

    if insp_session
        .session
        .validate_interaction_token(&ev.token)
        .is_err()
    {
        return;
    }
    let Some(origin_anchor) = insp_session.token_anchors.get(&ev.token).cloned() else {
        return;
    };
    let doc_path = ev.target_address.document.as_str().to_owned();
    let Some(cur_gen) = project.documents.get(&doc_path).map(|d| d.source_generation) else {
        return;
    };
    if origin_anchor.source_generation != cur_gen {
        return;
    }

    if insp_session
        .session
        .commit(
            &mut project,
            &mod_addr,
            &prop_schema,
            final_write,
            Some(&origin_anchor),
            Some(ev.token),
        )
        .is_ok()
    {
        insp_session.token_anchors.remove(&ev.token);
        insp_session.session.bump_form_generation();
        sync_ui_editor_after_session_mutation(&mut project, &mut state, &doc_path, true);
    }
}

fn on_ui_universal_overload_selected(
    ev: On<UniversalOverloadSelected>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut insp_session: ResMut<UiEditorInspectorSession>,
) {
    if insp_session
        .session
        .validate_interaction_token(&ev.token)
        .is_err()
    {
        return;
    }
    let Some(origin_anchor) = insp_session.token_anchors.get(&ev.token).cloned() else {
        return;
    };

    let doc_path = ev.target_address.document.as_str().to_owned();
    let TargetId::HksInvocation {
        callable,
        expr_range,
    } = &ev.target_address.target
    else {
        return;
    };
    let anchor_start = expr_range.0;
    let Some((source, generation)) = project
        .documents
        .get(&doc_path)
        .map(|d| (d.source.clone(), d.source_generation))
    else {
        return;
    };
    if origin_anchor.source_generation != generation {
        return;
    }

    let Some(inv) = insp_session
        .session
        .resolve_invocation_schema(callable)
        .cloned()
    else {
        return;
    };
    let Some(target_ov) = inv.overload(&ev.signature).cloned() else {
        return;
    };
    let target_head_count = target_ov
        .params
        .iter()
        .filter(|p| !p.is_trailing_callable)
        .count();

    if let Some((next_src, has_trailing_block)) = apply_validated_ui_overload_switch(
        &source,
        generation,
        anchor_start,
        &callable.public_name,
        &target_ov,
    ) {
        if project.apply_hks_source_edit(&doc_path, next_src) {
            insp_session.token_anchors.clear();
            insp_session.session.bump_form_generation();
            insp_session.selected_overloads.insert(
                (doc_path.clone(), anchor_start),
                ((target_head_count, has_trailing_block), ev.signature.clone()),
            );
            sync_ui_editor_after_session_mutation(&mut project, &mut state, &doc_path, true);
        }
        return;
    }

    if let Some(has_trailing_block) =
        root_call_overload_trailing_shape(&source, anchor_start, &callable.public_name, &target_ov)
    {
        insp_session.token_anchors.clear();
        insp_session.session.bump_form_generation();
        insp_session.selected_overloads.insert(
            (doc_path, anchor_start),
            ((target_head_count, has_trailing_block), ev.signature.clone()),
        );
        state.inspector_dirty = true;
    }
}

fn build_overload_call_shape_signature(variant: &InvocationVariantSchema) -> CallShapeSignature {
    let params = variant
        .params
        .iter()
        .map(|param| {
            let omission = match &param.omission {
                ParameterOmission::Required => CallOmission::Required,
                ParameterOmission::DefaultConst(_) => CallOmission::DefaultConst(ConstValue::Null),
                ParameterOmission::ImplicitNone => CallOmission::ImplicitNone,
                ParameterOmission::NativeOmission => CallOmission::NativeOmission,
            };
            let accepts_callable = param.is_trailing_callable
                || param.type_name.contains("->")
                || param.type_name.contains("Function")
                || param.type_name == "Any";
            CallParamSpec {
                label: Some(param.names.external_label.clone()),
                omission,
                accepts_trailing_callable: accepts_callable,
            }
        })
        .collect();
    CallShapeSignature {
        params,
        is_variadic: false,
        variadic_accepts_callable: false,
        allow_labels: true,
    }
}

fn find_call_head_parens(
    tokens: &[SyntaxToken],
    region_start: usize,
    region_end: usize,
) -> Option<(Span, Span)> {
    let mut depth = 0usize;
    let mut open_span: Option<Span> = None;
    for tok in tokens {
        if tok.span.start < region_start || tok.span.end > region_end {
            continue;
        }
        match tok.kind {
            TokenKind::OpenParen => {
                if depth == 0 {
                    open_span = Some(tok.span);
                }
                depth += 1;
            }
            TokenKind::CloseParen => {
                if depth == 1 {
                    return Some((open_span?, tok.span));
                }
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    None
}

fn has_comment_token_in_range(tokens: &[SyntaxToken], start: usize, end: usize) -> bool {
    tokens.iter().any(|t| {
        matches!(
            t.kind,
            TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
        ) && t.span.start >= start
            && t.span.end <= end
    })
}

fn root_call_binds_to_overload(
    source: &str,
    anchor_start: usize,
    callee_name: &str,
    target_ov: &InvocationVariantSchema,
) -> bool {
    root_call_overload_trailing_shape(source, anchor_start, callee_name, target_ov).is_some()
}

fn root_call_overload_trailing_shape(
    source: &str,
    anchor_start: usize,
    callee_name: &str,
    target_ov: &InvocationVariantSchema,
) -> Option<bool> {
    let tree = SyntaxTree::parse(source);
    if !tree.errors.is_empty() {
        return None;
    }
    let program = tree.ast.as_ref()?;
    let root_call = find_root_widget_call_at(program, anchor_start, callee_name)?;
    let ExprKind::Call {
        arguments,
        trailing_block,
        ..
    } = &root_call.kind
    else {
        return None;
    };
    let sig = build_overload_call_shape_signature(target_ov);
    let (paren_args, trailing_syntax) = split_call_arguments(arguments, trailing_block.as_ref());
    bind_call_shape(&sig, paren_args, trailing_syntax)
        .ok()
        .map(|_| trailing_block.is_some())
}

fn apply_validated_ui_overload_switch(
    source: &str,
    generation: u64,
    anchor_start: usize,
    callee_name: &str,
    target_ov: &InvocationVariantSchema,
) -> Option<(String, bool)> {
    let tree = SyntaxTree::parse(source);
    let program = tree.ast.as_ref()?;
    let root_call = find_root_widget_call_at(program, anchor_start, callee_name)?;
    let ExprKind::Call {
        callee,
        arguments,
        trailing_block,
        ..
    } = &root_call.kind
    else {
        return None;
    };

    let paren_region_end = trailing_block
        .as_ref()
        .map(|b| b.span.start)
        .unwrap_or(root_call.span.end);
    let head_parens = find_call_head_parens(&tree.tokens, callee.span.end, paren_region_end);
    let target_head_param_count = target_ov
        .params
        .iter()
        .filter(|p| !p.is_trailing_callable)
        .count();

    let patches = if target_head_param_count == 1 && arguments.is_empty() {
        let seed_src = target_ov
            .projections
            .first()
            .and_then(|p| p.property.meta.suggested_value.as_ref())
            .map(|lit| match lit {
                PropertyLiteral::Bool(b) => b.to_string(),
                PropertyLiteral::Number(n) => format!("{}", n.to_lossy_f64()),
                PropertyLiteral::String(s) => encode_hks_ui_string_literal(s),
                _ => "0".to_owned(),
            })
            .unwrap_or_else(|| "0".to_owned());

        if let Some((lparen, rparen)) = head_parens {
            if has_comment_token_in_range(&tree.tokens, lparen.end, rparen.start) {
                let needs_space = source[lparen.end..rparen.start]
                    .chars()
                    .last()
                    .is_some_and(|c| !c.is_whitespace());
                let insertion = if needs_space {
                    format!(" {seed_src}")
                } else {
                    seed_src
                };
                vec![SourcePatch::insert(rparen.start, insertion)]
            } else {
                vec![SourcePatch::replace(lparen.end..rparen.start, seed_src)]
            }
        } else {
            vec![SourcePatch::insert(callee.span.end, format!("({seed_src})"))]
        }
    } else if target_head_param_count == 0 && arguments.len() == 1 {
        let (lparen, rparen) = head_parens?;
        let arg_span = arguments[0].span;
        if has_comment_token_in_range(&tree.tokens, lparen.end, rparen.start) {
            let trailing_comma = tree
                .tokens
                .iter()
                .find(|tok| {
                    tok.kind == TokenKind::Comma
                        && tok.span.start >= arg_span.end
                        && tok.span.end <= rparen.start
                })
                .map(|tok| tok.span);

            let mut del_start = arg_span.start;
            let mut del_end = arg_span.end;
            let mut extra_patch = None;

            if let Some(comma_span) = trailing_comma {
                if !has_comment_token_in_range(&tree.tokens, arg_span.end, comma_span.start) {
                    del_end = comma_span.end;
                } else {
                    let mut c_end = comma_span.end;
                    if c_end < rparen.start && source.as_bytes().get(c_end) == Some(&b' ') {
                        c_end += 1;
                    }
                    extra_patch = Some(SourcePatch::replace(
                        comma_span.start..c_end,
                        String::new(),
                    ));
                }
            }

            if del_start > lparen.end && source.as_bytes().get(del_start - 1) == Some(&b' ') {
                del_start -= 1;
            } else if del_end < rparen.start && source.as_bytes().get(del_end) == Some(&b' ') {
                del_end += 1;
            }

            let mut ps = vec![SourcePatch::replace(del_start..del_end, String::new())];
            if let Some(ep) = extra_patch {
                ps.push(ep);
            }
            ps
        } else {
            let needs_space_before_block = trailing_block.as_ref().is_some_and(|tb| {
                callee.span.end == lparen.start && rparen.end == tb.span.start
            });
            let replacement = if needs_space_before_block {
                " ".to_owned()
            } else {
                String::new()
            };
            vec![SourcePatch::replace(lparen.start..rparen.end, replacement)]
        }
    } else {
        return None;
    };

    let plan = EditPlan::new(patches).with_expected_generation(generation);
    let next_src = plan.apply_validated(source).ok()?;
    let has_tb =
        root_call_overload_trailing_shape(&next_src, anchor_start, callee_name, target_ov)?;
    Some((next_src, has_tb))
}

#[derive(Clone, Debug)]
pub(super) struct UiQuickTextureTargetInfo {
    pub(super) doc_path: String,
    pub(super) widget_id: usize,
    pub(super) address: PropertyAddress,
    pub(super) schema: PropertySchema,
    pub(super) anchor: EditAnchor,
    pub(super) doc_generation: u64,
    pub(super) form_generation: u64,
    pub(super) current_literal: Option<String>,
    pub(super) is_driven: bool,
    pub(super) driven_expression: Option<String>,
}

/// Immutable session-backed binding attached to a mounted Quick Texture chip group (`P0-02`).
#[derive(Component, Clone, Debug)]
pub(crate) struct UiQuickTextureBinding {
    pub(crate) doc_path: String,
    pub(crate) widget_id: usize,
    pub(crate) address: PropertyAddress,
    pub(crate) schema: PropertySchema,
    pub(crate) token: InteractionToken,
    pub(crate) is_driven: bool,
}

pub(super) fn inspect_ui_quick_texture_target(
    world: &mut World,
    doc_path: &str,
    node: &UiWidgetNode,
) -> Option<UiQuickTextureTargetInfo> {
    world.init_resource::<UiEditorInspectorSession>();
    world.resource_scope(|world, project: Mut<EditorProject>| {
        let outline = world
            .get_resource::<UiEditorState>()
            .map(|s| s.model.outline.clone())
            .unwrap_or_default();
        let (doc_source, doc_generation) = project
            .documents
            .get(doc_path)
            .map(|d| (d.source.as_str(), d.source_generation))
            .unwrap_or(("", 0));

        world.resource_scope(|_world, mut insp_session: Mut<UiEditorInspectorSession>| {
            insp_session.sync_document_schemas(doc_path, doc_source, &outline);

            let callable = CallableKey::global(ScriptDomain::Ui, node.callee_name.clone());
            let resolved_inv = insp_session
                .session
                .resolve_invocation_schema(&callable)
                .cloned()
                .or_else(|| {
                    let mut fallback = ui_widget_invocation_schema(&node.callee_name)?.clone();
                    fallback.callable = callable.clone();
                    Some(fallback)
                })?;

            let anchor_start = node.invocation_span.start;
            let anchor_span = Span::new(
                anchor_start,
                node.invocation_span.end.saturating_sub(anchor_start) as u32,
            );
            let active_sig = detect_active_overload_signature(&resolved_inv, node)
                .or_else(|| resolved_inv.overloads.first().map(|ov| ov.signature.clone()))?;

            let target = TargetId::hks_invocation(callable, anchor_start..anchor_start);
            let base_address = PropertyAddress::new(doc_path, target, PropertyPath::root());

            let (address, schema, ast_driven_fallback) = match node.kind {
                UiWidgetKind::Button => {
                    let fm = resolved_inv.fluent_modifier("buttonImage")?;
                    let proj = fm.overloads.first()?.projections.first()?;
                    let ast_non_lit = node
                        .button_image
                        .as_ref()
                        .and_then(|p| (p.literal.is_none() && !p.raw.trim().is_empty()).then(|| p.raw.trim().to_owned()));
                    (
                        base_address.with_path(PropertyPath::modifier("buttonImage")),
                        proj.property.clone(),
                        ast_non_lit,
                    )
                }
                _ => {
                    let ov = resolved_inv
                        .overload(&active_sig)
                        .or_else(|| resolved_inv.overloads.first())?;
                    let proj = ov.projections.first()?;
                    let ast_non_lit = node.content_raw.as_deref().and_then(|raw| {
                        (node.content_literal.is_none() && !raw.trim().is_empty())
                            .then(|| raw.trim().to_owned())
                    });
                    (
                        base_address.with_path(PropertyPath::root_prop(&proj.property.id)),
                        proj.property.clone(),
                        ast_non_lit,
                    )
                }
            };

            let snap = insp_session.session.read(&project, &address, &schema);
            let (current_literal, is_driven, driven_expression) = match &snap.value {
                ReadValue::Driven { expr_source, .. } => (None, true, Some(expr_source.clone())),
                ReadValue::Literal {
                    value: PropertyLiteral::String(s),
                    ..
                } => (Some(s.clone()), false, None),
                _ => {
                    if let Some(expr) = ast_driven_fallback {
                        (None, true, Some(expr))
                    } else if snap.presence != Presence::Absent && !snap.capabilities.can_write {
                        (None, true, Some("<expression>".to_owned()))
                    } else {
                        (None, false, None)
                    }
                }
            };

            Some(UiQuickTextureTargetInfo {
                doc_path: doc_path.to_owned(),
                widget_id: node.id,
                address,
                schema,
                anchor: EditAnchor::new(doc_generation, active_sig, anchor_span),
                doc_generation,
                form_generation: insp_session.session.form_generation(),
                current_literal,
                is_driven,
                driven_expression,
            })
        })
    })
}

pub(super) fn mint_ui_quick_texture_binding(
    world: &mut World,
    target: &UiQuickTextureTargetInfo,
) -> UiQuickTextureBinding {
    let mut insp_session = world.resource_mut::<UiEditorInspectorSession>();
    let token = insp_session.session.mint_interaction_token();
    if insp_session.token_anchors.len() > 256 {
        let cur_form_gen = insp_session.session.form_generation();
        insp_session
            .token_anchors
            .retain(|tok, _| tok.form_generation == cur_form_gen);
    }
    insp_session
        .token_anchors
        .insert(token, target.anchor.clone());
    UiQuickTextureBinding {
        doc_path: target.doc_path.clone(),
        widget_id: target.widget_id,
        address: target.address.clone(),
        schema: target.schema.clone(),
        token,
        is_driven: target.is_driven,
    }
}

pub(super) fn on_quick_texture_activated(
    ev: On<QuickPickActivated>,
    q_bindings: Query<&UiQuickTextureBinding>,
    q_disabled: Query<(), With<InteractionDisabled>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut insp_session: ResMut<UiEditorInspectorSession>,
) {
    let Ok(binding) = q_bindings.get(ev.entity) else {
        return;
    };
    if binding.is_driven || q_disabled.contains(ev.entity) {
        return;
    }
    if state.active_doc.as_deref() != Some(binding.doc_path.as_str())
        || state.selected_widget != Some(binding.widget_id)
    {
        return;
    }
    if insp_session
        .session
        .validate_interaction_token(&binding.token)
        .is_err()
    {
        return;
    }
    let Some(origin_anchor) = insp_session.token_anchors.get(&binding.token).cloned() else {
        return;
    };

    let snap = insp_session
        .session
        .read(&project, &binding.address, &binding.schema);
    if matches!(snap.value, ReadValue::Driven { .. })
        || (snap.presence != Presence::Absent && !snap.capabilities.can_write)
    {
        return;
    }

    if let Ok(report) = insp_session.session.commit(
        &mut project,
        &binding.address,
        &binding.schema,
        LeafWrite::SetLiteral(PropertyLiteral::String(ev.value.clone())),
        Some(&origin_anchor),
        Some(binding.token),
    ) && report.changed
    {
        insp_session.promoted_enum_scrub = None;
        insp_session.active_scrub_address = None;
        insp_session.session.bump_form_generation();
        insp_session.token_anchors.clear();
        sync_ui_editor_after_session_mutation(&mut project, &mut state, &binding.doc_path, true);
    }
}

fn find_root_widget_call_at<'a>(
    program: &'a hiraku_script::Program,
    anchor_start: usize,
    expected_callee: &str,
) -> Option<&'a Expr> {
    let mut found: Option<&'a Expr> = None;
    fn visit_stmt<'a>(
        stmt: &'a Stmt,
        anchor_start: usize,
        expected_callee: &str,
        found: &mut Option<&'a Expr>,
    ) {
        if found.is_some() {
            return;
        }
        stmt.visit_expressions(|e| visit_expr(e, anchor_start, expected_callee, found));
        stmt.visit_blocks(|b, _| {
            for s in &b.statements {
                visit_stmt(s, anchor_start, expected_callee, found);
            }
        });
    }
    fn visit_expr<'a>(
        expr: &'a Expr,
        anchor_start: usize,
        expected_callee: &str,
        found: &mut Option<&'a Expr>,
    ) {
        if found.is_some() {
            return;
        }
        if expr.span.start == anchor_start
            && let ExprKind::Call { callee, .. } = &expr.kind
            && matches!(&callee.kind, ExprKind::Ident(name) if name == expected_callee)
        {
            *found = Some(expr);
            return;
        }
        expr.visit_operands(|child| visit_expr(child, anchor_start, expected_callee, found));
        match &expr.kind {
            ExprKind::Call {
                trailing_block: Some(block),
                ..
            }
            | ExprKind::Lambda { body: block, .. }
            | ExprKind::Block(block) => {
                for s in &block.statements {
                    visit_stmt(s, anchor_start, expected_callee, found);
                }
            }
            ExprKind::If {
                then_block,
                else_block,
                ..
            }
            | ExprKind::IfLet {
                then_block,
                else_block,
                ..
            } => {
                for s in &then_block.statements {
                    visit_stmt(s, anchor_start, expected_callee, found);
                }
                if let Some(eb) = else_block {
                    for s in &eb.statements {
                        visit_stmt(s, anchor_start, expected_callee, found);
                    }
                }
            }
            ExprKind::When { arms, .. } => {
                for arm in arms {
                    for s in &arm.body.statements {
                        visit_stmt(s, anchor_start, expected_callee, found);
                    }
                }
            }
            _ => {}
        }
    }
    for s in &program.statements {
        visit_stmt(s, anchor_start, expected_callee, &mut found);
    }
    found
}

fn on_ui_universal_jump_to_source(
    _: On<UniversalJumpToSourceRequested>,
    mut state: ResMut<UiEditorState>,
) {
    if !state.code_mode {
        state.code_mode = true;
        state.pending_code_seed = true;
        state.canvas_dirty = true;
    }
}

fn on_ui_universal_statement_action(
    ev: On<UniversalStatementActionRequested>,
    mut state: ResMut<UiEditorState>,
) {
    if ev.action == UniversalStatementAction::JumpToBody {
        if let Some(sel) = state.selected_widget
            && let Some(first_child) = state
                .model
                .node(sel)
                .and_then(|n| n.children.first().copied())
        {
            state.selected_widget = Some(first_child);
            state.left_dirty = true;
            state.canvas_dirty = true;
            state.inspector_dirty = true;
        } else if !state.code_mode {
            state.code_mode = true;
            state.pending_code_seed = true;
            state.canvas_dirty = true;
        }
    }
}

// ---------------------------------------------------------------------------
// Focus-Safe Trailing-Block Callback & State Content Modifiers Section
// ---------------------------------------------------------------------------

pub(super) fn on_add_modifier_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&AddUiModifierChip>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(node) = state.model.node(sel_id).cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let default_val = ui_modifier_spec(&chip.0)
        .map(|s| s.default_syntax)
        .unwrap_or("{ () }");
    let updated = upsert_widget_modifier(&source, &node, &chip.0, default_val);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_remove_modifier_press(
    mut press: On<PointerPress>,
    q_btns: Query<&RemoveUiModifierBtn>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(modifier) = state
        .model
        .node(sel_id)
        .and_then(|n| n.modifiers.get(btn.0))
        .cloned()
    else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = remove_widget_modifier_at(&source, &modifier);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_quick_modifier_preset_press(
    mut press: On<PointerPress>,
    q_chips: Query<&QuickModifierPresetChip>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(modifier) = state
        .model
        .node(sel_id)
        .and_then(|n| n.modifiers.get(chip.modifier_index))
        .cloned()
    else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = upsert_widget_modifier_at(&source, &modifier, &chip.value);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_ui_modifier_value_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    mut q_inputs: Query<(&UiModifierValueInput, &EditableText, &mut FieldSync)>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let target = change.event_target();
    let Ok((input, editable, mut sync)) = q_inputs.get_mut(target) else {
        return;
    };
    let Some(val) = should_emit_text_edit(target, editable, &mut sync, &focus) else {
        return;
    };
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(modifier) = state
        .model
        .node(sel_id)
        .and_then(|n| n.modifiers.get(input.0))
        .cloned()
    else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = upsert_widget_modifier_at(&source, &modifier, &val);
    if updated != source && hiraku_script::parse_program(&updated).is_ok() {
        let env = state.build_preview_environment(&project, &updated);
        state.model = parse_ui_document_entry_with_env(
            &updated,
            &env,
            state.active_entry.as_deref(),
        );
        state.last_doc_source_hash = quick_hash(&updated);
        project.update_raw_source(&path, updated);
        project.sync_authoring_index();
        state.authoring_index.sync_project(&project);
        state.last_project_revision = project.revision;
        state.canvas_dirty = true;
        state.diag_dirty = true;
    }
}

pub(super) fn spawn_trailing_block_modifiers_section(
    commands: &mut Commands,
    slot_ent: Entity,
    node: &UiWidgetNode,
    modal_param: Option<&str>,
    close_return_type: Option<&str>,
) {
    let skip_onclick = node.kind == UiWidgetKind::Button || node.on_click_raw.is_some();
    let block_mods: Vec<(usize, &crate::model::ui_document::UiModifier)> = node
        .modifiers
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            (m.block_raw.is_some() || ui_modifier_requires_trailing_block(&m.method))
                && !(skip_onclick && m.method == "onClick")
        })
        .collect();

    let applicable_specs: Vec<_> = ui_modifier_catalog()
        .iter()
        .filter(|s| {
            s.is_block
                && !(skip_onclick && s.method == "onClick")
                && ui_modifier_applies_to_widget(&node.callee_name, s.method)
        })
        .collect();

    if block_mods.is_empty() && applicable_specs.is_empty() {
        return;
    }

    let hdr = spawn_section_title(
        commands,
        &format!("CALLBACKS & STATE BLOCKS ({})", block_mods.len()),
    );
    commands.entity(slot_ent).add_child(hdr);

    for (mod_idx, m) in block_mods {
        let spec = ui_modifier_spec(&m.method);
        let method_lbl = format!(".{}", m.method);
        let cat_lbl = spec.map_or(m.category.label(), |s| s.group);
        let edit_seed = m.edit_value();

        let rm_btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(5), px(1)),
                    border_radius: BorderRadius::all(px(2)),
                }
                RemoveUiModifierBtn(mod_idx)
                Tooltip("Remove Block Modifier")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_remove_modifier_press)
                Children [
                    Text("↺")
                    TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.5) }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            })
            .id();

        let header_row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                }
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(5),
                    }
                    Children [
                        Text({method_lbl})
                        TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.5) }
                        TextColor({colors::CALL_CYAN})
                        --
                        Text({cat_lbl.to_string()})
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.0) }
                        TextColor({colors::TEXT_MUTED})
                    ]
                ]
            })
            .add_child(rm_btn)
            .id();

        let control_host = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                ..default()
            })
            .id();
        commands.queue(move |world: &mut World| {
            if world.get_entity(control_host).is_err() {
                return;
            }
            if world.contains_resource::<AssetServer>()
                && world.contains_resource::<Assets<bevy::scene::ScenePatch>>()
            {
                let mod_input_box = world
                    .spawn_scene(bsn! {
                        @PetalsTextInputContainer
                        Node {
                            width: percent(100),
                            height: px(23),
                            align_items: AlignItems::Center,
                        }
                        Children [
                            @PetalsTextInput
                            UiModifierValueInput(mod_idx)
                            on(on_ui_modifier_value_changed)
                        ]
                    })
                    .expect("spawn block modifier text input")
                    .id();
                world.entity_mut(mod_input_box).insert(ChildOf(control_host));
                if let Some(children) = world.get::<Children>(mod_input_box).map(|c| c.to_vec()) {
                    for child in children {
                        if let Some(mut editable) = world.get_mut::<EditableText>(child) {
                            editable.pending_edits.clear();
                            editable.pending_paste = None;
                            editable.editor_mut().set_text(&edit_seed);
                            world.entity_mut(child).insert(FieldSync {
                                last_committed: edit_seed.clone(),
                                pending_seed: None,
                            });
                        }
                    }
                }
            } else {
                let text_ent = crate::ui::widgets::spawn_text_field(
                    world,
                    control_host,
                    &edit_seed,
                    "",
                    true,
                );
                world
                    .entity_mut(text_ent)
                    .insert(UiModifierValueInput(mod_idx))
                    .observe(on_ui_modifier_value_changed);
            }
        });

        let mod_card = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                    padding: UiRect::all(px(5)),
                    border: UiRect:: left(px(2)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_BG})
                BorderColor::all(colors::ROW_SELECTED_BORDER)
            })
            .add_children(&[header_row, control_host])
            .id();

        let presets = build_trailing_block_presets(&m.method, modal_param, close_return_type);
        if !presets.is_empty() {
            let p_row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: px(3),
                        row_gap: px(3),
                    }
                })
                .id();
            for (p_label, p_val) in presets {
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(5), px(1)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        BackgroundColor({colors::GRAPH_PORT_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        QuickModifierPresetChip {
                            modifier_index: {mod_idx},
                            value: {p_val},
                        }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_quick_modifier_preset_press)
                        Children [
                            Text({p_label})
                            TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.0) }
                            TextColor({colors::TEXT_MUTED})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(p_row).add_child(chip);
            }
            commands.entity(mod_card).add_child(p_row);
        }

        commands.entity(slot_ent).add_child(mod_card);
    }

    if !applicable_specs.is_empty() {
        let chips_wrap = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(4),
                    row_gap: px(4),
                }
            })
            .id();
        for spec in applicable_specs {
            let present = node.modifiers.iter().any(|m| m.method == spec.method);
            let lbl = format!("+ .{}", spec.method);
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({if present { colors::ROW_SELECTED_BG } else { colors::TOOLBAR_BG }})
                    BorderColor::all(if present { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                    AddUiModifierChip({spec.method.to_string()})
                    Tooltip({spec.description})
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_add_modifier_chip_press)
                    Children [
                        Text({lbl})
                        TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                        TextColor({if present { colors::TEXT_PRIMARY } else { colors::CALL_CYAN }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(chips_wrap).add_child(chip);
        }
        commands.entity(slot_ent).add_child(chips_wrap);
    }
}

/// Builds signature-aware quick presets for trailing-block UI modifiers (`onBack`, `onShortcut`,
/// `after`, etc.), preserving any legal modal context name (including `close`) and omitting
/// Unit `{mp}.close(())` presets whenever the active screen is non-modal or has a non-Unit result
/// type (R2-P2-10).
pub(crate) fn build_trailing_block_presets(
    method: &str,
    modal_param: Option<&str>,
    close_return_type: Option<&str>,
) -> Vec<(String, String)> {
    let mp = modal_param
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("modal");
    let allows_unit_close = matches!(
        close_return_type.map(str::trim),
        Some("Unit" | "()")
    );
    match method {
        "onBack" => {
            let mut out = Vec::new();
            if allows_unit_close {
                out.push((format!("{mp}.close(())"), format!("{{ {mp}.close(()) }}")));
            }
            out.push(("Hide UI".into(), "{ story.hideInterface() }".into()));
            out
        }
        "onShortcut" => {
            let mut out = Vec::new();
            if allows_unit_close {
                out.push((
                    "Esc -> close".into(),
                    format!("(\"Escape\") {{ {mp}.close(()) }}"),
                ));
                out.push((
                    "RightClick".into(),
                    format!("(\"MouseRight\") {{ {mp}.close(()) }}"),
                ));
            }
            out.push((
                "H -> History".into(),
                "(\"KeyH\") { ui.openRole(roles.history, ()) }".into(),
            ));
            out
        }
        "onHoverChange" => vec![("No-op".into(), "{ h: Bool -> () }".into())],
        "onChange" => ON_CHANGE_PRESETS
            .iter()
            .map(|(l, v)| ((*l).to_string(), (*v).to_string()))
            .collect(),
        "onCommit" => vec![
            ("Float".into(), "{ v: Float -> () }".into()),
            ("String".into(), "{ v: String -> () }".into()),
        ],
        "after" => {
            if allows_unit_close {
                vec![(format!("{mp}.close(())"), format!("{{ {mp}.close(()) }}"))]
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

#[allow(dead_code)]
fn _keep_schema_bundle_type(_: &PluginSchemaBundle) {}
