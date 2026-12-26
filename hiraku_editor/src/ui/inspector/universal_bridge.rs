//! Live Command Inspector <-> Layer-2 `PropertySession` / `HksSourceBackend` & Layer-3/4
//! `ui::universal_inspector` bridge (Astra Architecture Review §4.6–4.7, §5.5, §7.3, §9.2–9.3).
//!
//! Responsibilities:
//! 1. 100% schema-driven color composite resolution (`ArgProjection::Composite` + `ColorSrgb` /
//!    `ColorLinear` + `ColorEncoding`) from `VersionedResolvedCatalog` (`universal_schema_bundle`
//!    + harvested project `global fn` / `fn` / `extend` declarations) — retiring all hardcoded
//!    `rgba_channel_spec` method-name string matching.
//! 2. Live mounting & incremental focus/scrub/popover-safe reconciliation of `InvocationInspector`
//!    and `StatementFrame` (`BlockWrapper` for `CallableRole::TrailingBody` such as
//!    `story.withInput(.{ ... }) { ... }`) on [`super::state::InspectorUniversalRoot`].
//! 3. Live `PropertySession` / `HksSourceBackend` execution of `UniversalPropertyEdited`
//!    (`Write` scrub/commit, `RevertToDefault`, `CancelScrub`), `UniversalAddModifierRequested`,
//!    `UniversalAwaitToggled`, `UniversalOverloadSelected`, and `UniversalJumpToSourceRequested`.

use std::ops::Range;

use bevy::prelude::*;
use hiraku_schema::{
    ArgProjection, AssetKind, CallableKey, ColorEncoding, FluentCardinality, FluentModifierSchema,
    InvocationSchema, InvocationVariantSchema, NumericLiteral, PluginSchemaBundle, PropertyLiteral,
    PropertySchema, PropertySubType, ScopedCatalogQuery, ScriptDomain as SchemaDomain, ValueDomain,
};

use crate::model::authoring::{ScriptDomain, engine_catalog};
use crate::model::command_list::semantic::{
    BoundInvocation, CompletionMode, EditPlan, Operation, ScopedCommand, SemanticStatement,
    SourcePatch, StoryCommand, semantic_statement_at,
};
use crate::model::universal_inspector::{
    ChannelEdit, ChannelMask, DocumentId, LeafWrite, PathSegment, PropertyAddress, PropertyPath,
    TargetId,
};
use crate::model::{CommandFields, CommandItem, EditorProject};
use crate::ui::universal_inspector::{
    ExecutionContractSpec, InvocationInspectorSpec, StatementFrameSpec,
    UniversalAddModifierRequested, UniversalAwaitToggled, UniversalJumpToSourceRequested,
    UniversalOverloadSelected, UniversalPropertyAction, UniversalPropertyEdited,
    UniversalStatementAction, UniversalStatementActionRequested, build_invocation_inspector_spec,
    default_literal_for_schema, mount_or_reconcile_invocation_inspector,
    mount_or_reconcile_statement_frame,
};
use crate::ui::widgets::{PropertyForm, ValidationState, validate_number_raw};

use super::operations::resolve_invocation_with_project;
use super::panel::truncate_multiline;
use super::schema::{RgbaChannelKind, RgbaChannelSpec, classify_rgba_channel_arg};
use super::state::{
    InputPatchField, InspectorField, InspectorSourcePreview, InspectorState,
    InspectorUniversalRoot,
};

/// Resolves a color composite specification (`ArgProjection::Composite` + `ValueDomain::Color`)
/// purely from `InvocationSchema` / `FluentModifierSchema` metadata in `VersionedResolvedCatalog`
/// and shared `hiraku_script::bind_call_shape` argument binding — zero hardcoded method-name
/// string tables or positional heuristics (Astra §4.6, §7.3).
pub(super) fn schema_color_composite_spec(
    project: Option<&EditorProject>,
    receiver_type: Option<&str>,
    callee_or_method: &str,
    args: &[String],
) -> Option<RgbaChannelSpec> {
    let candidates = collect_candidate_overloads(project, receiver_type, callee_or_method);
    if candidates.is_empty() {
        return None;
    }

    let parsed_probe_args = parse_probe_call_arguments(args);

    let mut has_float_literal = false;
    let mut has_byte_only_int_literal = false;
    for a in args {
        if let RgbaChannelKind::Literal {
            value,
            is_float_syntax,
        } = classify_rgba_channel_arg(a)
        {
            if is_float_syntax {
                has_float_literal = true;
            } else if value > 1.0 {
                has_byte_only_int_literal = true;
            }
        }
    }

    let mut best: Option<(u8, RgbaChannelSpec)> = None;
    for variant in candidates {
        let bound_opt = parsed_probe_args.as_ref().and_then(|pargs| {
            let shape = crate::model::authoring::call_shape_for_variant(&variant);
            hiraku_script::bind_call_shape(&shape, pargs, None).ok()
        });
        let Some(spec) =
            extract_color_spec_from_variant(&variant, bound_opt.as_ref(), args.len())
        else {
            continue;
        };
        let bound_score = if bound_opt.is_some() { 4 } else { 0 };
        let encoding_score = if has_byte_only_int_literal {
            if spec.is_byte_range { 8 } else { 0 }
        } else if has_float_literal {
            if !spec.is_byte_range { 8 } else { 0 }
        } else if spec.is_byte_range {
            2
        } else {
            0
        };
        let score = encoding_score + bound_score;
        if best.is_none_or(|(prev_score, _)| score > prev_score) {
            best = Some((score, spec));
        }
    }

    best.map(|(_, spec)| spec)
}

/// Resolves the numeric `(min, max, allow_float)` bounds for `arg_index` on `callee_or_method`
/// directly from `NumericPolicy` (`runtime_contract` / `authoring` hard bounds) on its schema.
pub(super) fn schema_scalar_bounds_for_call(
    project: Option<&EditorProject>,
    receiver_type: Option<&str>,
    callee_or_method: &str,
    arg_index: usize,
) -> Option<(Option<f64>, Option<f64>, bool)> {
    let candidates = collect_candidate_overloads(project, receiver_type, callee_or_method);
    for variant in candidates {
        for proj in &variant.projections {
            if let ArgProjection::Single { param } = &proj.projection
                && param.index() == arg_index
                && let Some(policy) = &proj.property.numeric
            {
                let min = policy
                    .authoring
                    .hard_min
                    .or_else(|| policy.runtime_contract.as_ref().and_then(|c| c.min));
                let max = policy
                    .authoring
                    .hard_max
                    .or_else(|| policy.runtime_contract.as_ref().and_then(|c| c.max));
                let allow_float = !proj.property.domain.is_integer_only();
                if min.is_some() || max.is_some() {
                    return Some((min, max, allow_float));
                }
            }
        }
    }
    None
}

fn parse_probe_call_arguments(args: &[String]) -> Option<Vec<hiraku_script::ast::Argument>> {
    let joined = args
        .iter()
        .map(|a| {
            let t = a.trim();
            if t.is_empty() { "null" } else { t }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let probe = format!("__hiraku_probe({joined})\n");
    let program = hiraku_script::parse_program(&probe).ok()?;
    let Some(hiraku_script::ast::Stmt::Expr(call_expr)) = program.statements.first() else {
        return None;
    };
    let hiraku_script::ast::ExprKind::Call {
        arguments,
        trailing_block: None,
        ..
    } = &call_expr.kind
    else {
        return None;
    };
    Some(arguments.clone())
}

fn extract_color_spec_from_variant(
    variant: &InvocationVariantSchema,
    bound_opt: Option<&hiraku_script::BoundCall>,
    arg_count: usize,
) -> Option<RgbaChannelSpec> {
    for proj in &variant.projections {
        let ArgProjection::Composite { channels } = &proj.projection else {
            continue;
        };
        if proj.property.domain != ValueDomain::Color || channels.len() < 3 {
            continue;
        }
        let (schema_alpha, encoding) = match &proj.property.subtype {
            PropertySubType::ColorSrgb { alpha, encoding } => (*alpha, *encoding),
            PropertySubType::ColorLinear {
                alpha, encoding, ..
            } => (*alpha, *encoding),
            _ => (channels.len() >= 4, ColorEncoding::Byte255),
        };
        if let Some(bound) = bound_opt {
            let hiraku_script::BoundSlot::Explicit {
                source_arg_index: start_arg,
                ..
            } = *bound.slots.get(channels[0].param.index())?
            else {
                continue;
            };
            let rgb_explicit = channels.iter().take(3).enumerate().all(|(offset, ch)| {
                matches!(
                    bound.slots.get(ch.param.index()),
                    Some(hiraku_script::BoundSlot::Explicit {
                        source_arg_index,
                        ..
                    }) if *source_arg_index == start_arg + offset
                )
            });
            if !rgb_explicit {
                continue;
            }
            let has_alpha = schema_alpha
                && channels.get(3).is_some_and(|ch| {
                    matches!(
                        bound.slots.get(ch.param.index()),
                        Some(hiraku_script::BoundSlot::Explicit {
                            source_arg_index,
                            ..
                        }) if *source_arg_index == start_arg + 3
                    )
                });
            return Some(RgbaChannelSpec {
                start_arg,
                has_alpha,
                is_byte_range: encoding == ColorEncoding::Byte255,
            });
        }

        let start_arg = channels.first()?.param.index();
        if arg_count < start_arg + 3 {
            continue;
        }
        let has_alpha = schema_alpha && channels.len() >= 4 && arg_count >= start_arg + 4;
        return Some(RgbaChannelSpec {
            start_arg,
            has_alpha,
            is_byte_range: encoding == ColorEncoding::Byte255,
        });
    }
    None
}

fn collect_candidate_overloads(
    project: Option<&EditorProject>,
    receiver_type: Option<&str>,
    callee_or_method: &str,
) -> Vec<InvocationVariantSchema> {
    let mut out = Vec::new();
    let cat = engine_catalog();

    // 1. Explicit receiver type method lookup (`ActorBuilder::tint`, `Stage::setLightColor`, user `extend`).
    if let Some(rx) = receiver_type.filter(|s| !s.trim().is_empty()) {
        if let Some(proj) = project {
            for dom in [ScriptDomain::Story, ScriptDomain::Ui] {
                if let Some(inv) = proj
                    .authoring_index
                    .resolved_catalog
                    .resolve_method_invocation(dom, rx, callee_or_method)
                {
                    out.extend(inv.overloads.iter().cloned());
                }
            }
        } else {
            for dom in [ScriptDomain::Story, ScriptDomain::Ui] {
                if let Some(inv) = cat.method_invocation_schema(dom, rx, callee_or_method) {
                    out.extend(inv.overloads.iter().cloned());
                }
                if rx == "Actor"
                    && let Some(inv) =
                        cat.method_invocation_schema(dom, "ActorBuilder", callee_or_method)
                {
                    out.extend(inv.overloads.iter().cloned());
                }
            }
        }
        if !out.is_empty() {
            return out;
        }
    }

    // 2. Project function / built-in top-level or namespaced invocation (`scene.tintPicture`, user `global fn`).
    if let Some(proj) = project {
        let active_script = proj.active_tab.as_deref().unwrap_or("startup.hks");
        for dom in [ScriptDomain::Story, ScriptDomain::Ui] {
            if let Some(inv) = proj.authoring_index.resolved_catalog.resolve_invocation(
                dom,
                active_script,
                callee_or_method,
                Some(&proj.authoring_index),
            ) {
                out.extend(inv.overloads);
            }
        }
    } else {
        for dom in [ScriptDomain::Story, ScriptDomain::Ui] {
            if let Some(inv) = cat.invocation_schema(dom, callee_or_method) {
                out.extend(inv.overloads.iter().cloned());
            }
        }
    }
    if !out.is_empty() {
        return out;
    }

    // 3. Bare method lookup across harvested project `extend` bundles, plugins, and Story/UI bundles.
    if !callee_or_method.contains('.') {
        if let Some(proj) = project {
            for bundle in proj
                .authoring_index
                .resolved_catalog
                .project_bundles()
                .iter()
                .chain(proj.authoring_index.resolved_catalog.plugin_bundles())
            {
                for inv in &bundle.invocations {
                    if inv.callable.receiver_type.is_some()
                        && inv.callable.public_name == callee_or_method
                    {
                        out.extend(inv.overloads.iter().cloned());
                    }
                }
            }
        }
        for dom in [ScriptDomain::Story, ScriptDomain::Ui] {
            for inv in &cat.schema_bundle(dom).invocations {
                if inv.callable.receiver_type.is_some()
                    && inv.callable.public_name == callee_or_method
                {
                    out.extend(inv.overloads.iter().cloned());
                }
            }
        }
    }

    out
}

/// Synchronizes `state.property_session` with `project.authoring_index.resolved_catalog` whenever
/// the catalog version or active script tab changes.
pub(super) fn sync_inspector_property_session(state: &mut InspectorState, project: &EditorProject) {
    let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
    let domain = if project.is_ui_script(active_script) {
        ScriptDomain::Ui
    } else {
        ScriptDomain::Story
    };
    let catalog_ver = project.authoring_index.resolved_catalog.version();

    if state.synced_catalog_version != catalog_ver
        || state.synced_session_script.as_deref() != Some(active_script)
    {
        let bundles = project
            .authoring_index
            .resolved_catalog
            .schema_bundles_for_session(domain, Some(active_script), Some(&project.authoring_index));
        state.property_session.set_schema_bundles(bundles);
        state.synced_catalog_version = catalog_ver;
        state.synced_session_script = Some(active_script.to_owned());
    }
}

/// Concrete Layer-4 Universal Inspector view mounted inside [`InspectorUniversalRoot`].
pub(super) enum LiveUniversalCommandView {
    Invocation(InvocationInspectorSpec),
    BlockWrapper(StatementFrameSpec),
}

/// Determines whether the currently selected command mounts a live Layer-3/4 Universal Inspector
/// view (`ProjectFn`, `Catalog`, `FluentCall`, `story.input`, `story.withInput`, and custom
/// `CallableRole::TrailingBody` scoped calls), returning the prepared view and stripping redundant
/// duplicate rows from `legacy_form` while preserving command-level `ResultBinding` / `Mode` rows.
pub(super) fn prepare_live_universal_command_view(
    item: &CommandItem,
    draft: &CommandFields,
    semantic: Option<&SemanticStatement>,
    legacy_form: &mut PropertyForm<InspectorField>,
    state: &mut InspectorState,
    project: &EditorProject,
) -> Option<LiveUniversalCommandView> {
    let active_script = project.active_tab.as_deref()?;
    let doc = project.documents.get(active_script)?;
    let domain = if doc.is_ui_script {
        ScriptDomain::Ui
    } else {
        ScriptDomain::Story
    };
    sync_inspector_property_session(state, project);

    let view = match draft {
        CommandFields::Invoke(draft_inv) => {
            let base_inv = match semantic {
                Some(SemanticStatement::Invoke(sem_inv)) => sem_inv,
                _ => draft_inv,
            };
            let resolved_inv = resolve_invocation_with_project(base_inv, project);
            build_universal_view_for_invocation_stmt(
                active_script,
                &doc.source,
                domain,
                item,
                &resolved_inv,
                legacy_form,
                state,
                project,
            )
        }
        CommandFields::ScopedBlock(scoped) => build_universal_view_for_scoped_stmt(
            active_script,
            &doc.source,
            domain,
            item,
            scoped,
            legacy_form,
            state,
            project,
        ),
        CommandFields::FluentCall {
            root_callee,
            receiver_is_var,
            builder_type,
            modifiers,
            handle_name,
            ..
        } => build_universal_view_for_fluent_stmt(
            active_script,
            &doc.source,
            domain,
            item,
            root_callee,
            *receiver_is_var,
            builder_type,
            modifiers,
            handle_name,
            legacy_form,
            state,
            project,
        ),
        _ => None,
    };

    if let Some(ref mounted_view) = view {
        let maybe_inv_spec = match mounted_view {
            LiveUniversalCommandView::Invocation(inv_spec) => Some(inv_spec),
            LiveUniversalCommandView::BlockWrapper(frame) => match &frame.kind {
                crate::ui::universal_inspector::StatementFrameKind::BlockWrapper {
                    invocation,
                    ..
                } => Some(invocation.as_ref()),
                _ => None,
            },
        };
        if let Some(inv_spec) = maybe_inv_spec {
            let span = match &inv_spec.target_address.target {
                TargetId::HksInvocation { expr_range, .. }
                | TargetId::HksStructLiteral { expr_range, .. } => {
                    hiraku_script::Span::new_with_end(expr_range.0, expr_range.1)
                }
                TargetId::HsonRoot { .. } => {
                    hiraku_script::Span::new_with_end(item.span.start, item.span.end)
                }
            };
            state.token_anchors.insert(
                inv_spec.token,
                (
                    active_script.to_owned(),
                    crate::model::universal_inspector::EditAnchor::new(
                        doc.source_generation,
                        inv_spec.active_signature.clone(),
                        span,
                    ),
                ),
            );
        }
    }

    view
}

#[allow(clippy::too_many_arguments)]
fn build_universal_view_for_invocation_stmt(
    active_script: &str,
    source: &str,
    domain: ScriptDomain,
    item: &CommandItem,
    inv: &BoundInvocation,
    legacy_form: &mut PropertyForm<InspectorField>,
    state: &mut InspectorState,
    project: &EditorProject,
) -> Option<LiveUniversalCommandView> {
    let op_range = inv
        .spans
        .as_ref()
        .map(|s| s.operation.clone())
        .unwrap_or_else(|| item.span.clone());

    let doc_gen = project
        .documents
        .get(active_script)
        .map(|d| d.source_generation)
        .unwrap_or(1);
    let stmt_anchor = crate::model::universal_inspector::EditAnchor::new(
        doc_gen,
        hiraku_schema::SignatureKey::new("command_await"),
        hiraku_script::Span::new_with_end(item.span.start, item.span.end),
    );

    match &inv.operation {
        Operation::ProjectFn(pfn) => {
            let inv_schema = project
                .authoring_index
                .resolved_catalog
                .resolve_invocation(
                    domain,
                    active_script,
                    &pfn.callee,
                    Some(&project.authoring_index),
                )?;
            ensure_invocation_registered_in_session(state, &inv_schema);
            let target = TargetId::hks_invocation(inv_schema.callable.clone(), op_range);
            let base_addr = PropertyAddress::new(DocumentId::new(active_script), target, PropertyPath::root());
            let exec = ExecutionContractSpec {
                show_await_toggle: inv.can_await() && inv.binding.is_none(),
                awaited: inv.completion == CompletionMode::Await,
                result_binding: inv.binding.as_ref().map(|b| b.name.clone()),
                anchor: Some(stmt_anchor.clone()),
            };
            let active_sig = state.active_overload_signatures.get(&base_addr).cloned();
            let spec = build_invocation_inspector_spec(
                project,
                &mut state.property_session,
                base_addr,
                &inv_schema,
                active_sig.as_ref(),
                exec,
            );

            // Keep only `ProjectFnTarget` (function switcher) and `ResultBinding` rows in `legacy_form`.
            for sec in &mut legacy_form.sections {
                sec.rows.retain(|r| {
                    !matches!(
                        r.key,
                        InspectorField::ProjectFnParam(_) | InspectorField::CompletionAwait
                    )
                });
            }
            legacy_form.sections.retain(|s| !s.rows.is_empty());

            Some(LiveUniversalCommandView::Invocation(spec))
        }
        Operation::Catalog(cat) => {
            let inv_schema = project
                .authoring_index
                .resolved_catalog
                .resolve_invocation(
                    domain,
                    active_script,
                    &cat.callee,
                    Some(&project.authoring_index),
                )?;
            ensure_invocation_registered_in_session(state, &inv_schema);
            let target = TargetId::hks_invocation(inv_schema.callable.clone(), op_range);
            let base_addr = PropertyAddress::new(DocumentId::new(active_script), target, PropertyPath::root());
            let exec = ExecutionContractSpec {
                show_await_toggle: inv.can_await() && inv.binding.is_none(),
                awaited: inv.completion == CompletionMode::Await,
                result_binding: inv.binding.as_ref().map(|b| b.name.clone()),
                anchor: Some(stmt_anchor),
            };
            let active_sig = state.active_overload_signatures.get(&base_addr).cloned();
            let spec = build_invocation_inspector_spec(
                project,
                &mut state.property_session,
                base_addr,
                &inv_schema,
                active_sig.as_ref(),
                exec,
            );

            for sec in &mut legacy_form.sections {
                sec.rows.retain(|r| {
                    !matches!(
                        r.key,
                        InspectorField::CatalogArg(_) | InspectorField::CompletionAwait
                    )
                });
            }
            legacy_form.sections.retain(|s| !s.rows.is_empty());

            Some(LiveUniversalCommandView::Invocation(spec))
        }
        Operation::Story(StoryCommand::Input(_)) => {
            let _ = source;
            let inv_schema = engine_catalog()
                .invocation_schema(ScriptDomain::Story, "story.input")?
                .clone();
            let target = TargetId::hks_invocation(inv_schema.callable.clone(), op_range);
            let base_addr = PropertyAddress::new(DocumentId::new(active_script), target, PropertyPath::root());
            let spec = build_invocation_inspector_spec(
                project,
                &mut state.property_session,
                base_addr,
                &inv_schema,
                None,
                ExecutionContractSpec::default(),
            );

            // Keep `StoryAction` mode switcher in `legacy_form`; replace `InputPatchPreset` &
            // `InputPatchToggle` with live `HksSourceBackend` `StructSchema("InputPatch")` rows!
            for sec in &mut legacy_form.sections {
                sec.rows.retain(|r| {
                    !matches!(
                        r.key,
                        InspectorField::InputPatchPreset | InspectorField::InputPatchToggle(_)
                    )
                });
            }
            legacy_form.sections.retain(|s| !s.rows.is_empty());

            Some(LiveUniversalCommandView::Invocation(spec))
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_universal_view_for_scoped_stmt(
    active_script: &str,
    source: &str,
    domain: ScriptDomain,
    item: &CommandItem,
    scoped: &ScopedCommand,
    legacy_form: &mut PropertyForm<InspectorField>,
    state: &mut InspectorState,
    project: &EditorProject,
) -> Option<LiveUniversalCommandView> {
    let callee = match scoped {
        ScopedCommand::ClickSkip => "story.withClickSkip",
        ScopedCommand::WithInput { .. } => "story.withInput",
        ScopedCommand::Custom { callee, .. } => callee.as_str(),
        ScopedCommand::WithUiRole { .. } => return None,
    };

    let inv_schema = project
        .authoring_index
        .resolved_catalog
        .resolve_invocation(domain, active_script, callee, Some(&project.authoring_index))?;
    ensure_invocation_registered_in_session(state, &inv_schema);

    let call_range = locate_call_span_in_range(source, item.span.clone());
    let body_stmt_count = count_trailing_block_statements(source, call_range.clone());
    let target = TargetId::hks_invocation(inv_schema.callable.clone(), call_range);
    let base_addr = PropertyAddress::new(DocumentId::new(active_script), target, PropertyPath::root());
    let active_sig = state.active_overload_signatures.get(&base_addr).cloned();
    let inv_spec = build_invocation_inspector_spec(
        project,
        &mut state.property_session,
        base_addr,
        &inv_schema,
        active_sig.as_ref(),
        ExecutionContractSpec::default(),
    );

    legacy_form.sections.clear();

    if StatementFrameSpec::invocation_is_block_wrapper(&inv_schema, active_sig.as_ref()) {
        Some(LiveUniversalCommandView::BlockWrapper(
            StatementFrameSpec::block_wrapper(inv_spec, body_stmt_count),
        ))
    } else {
        Some(LiveUniversalCommandView::Invocation(inv_spec))
    }
}

#[allow(clippy::too_many_arguments)]
fn build_universal_view_for_fluent_stmt(
    active_script: &str,
    source: &str,
    domain: ScriptDomain,
    item: &CommandItem,
    root_callee: &str,
    receiver_is_var: bool,
    builder_type: &str,
    modifiers: &[crate::model::FluentModifierCall],
    handle_name: &str,
    legacy_form: &mut PropertyForm<InspectorField>,
    state: &mut InspectorState,
    project: &EditorProject,
) -> Option<LiveUniversalCommandView> {
    let inv_schema = if receiver_is_var {
        let first_mod = modifiers.first()?;
        project
            .authoring_index
            .resolved_catalog
            .resolve_handle_chain_invocation(domain, root_callee, builder_type, &first_mod.method)?
    } else {
        project
            .authoring_index
            .resolved_catalog
            .resolve_invocation(
                domain,
                active_script,
                root_callee,
                Some(&project.authoring_index),
            )?
    };
    ensure_invocation_registered_in_session(state, &inv_schema);

    let awaited = modifiers.last().is_some_and(|m| m.method == "await");
    let chain_range = locate_fluent_chain_span(source, item.span.clone(), awaited);
    let can_await = if receiver_is_var {
        let names: Vec<&str> = modifiers
            .iter()
            .filter(|m| m.method != "await")
            .map(|m| m.method.as_str())
            .collect();
        engine_catalog()
            .evaluate_receiver_chain(builder_type, &names)
            .is_some_and(|c| c.allows_await())
    } else {
        let names: Vec<&str> = modifiers
            .iter()
            .filter(|m| m.method != "await")
            .map(|m| m.method.as_str())
            .collect();
        engine_catalog()
            .evaluate_chain_contract(root_callee, &names)
            .is_some_and(|c| c.allows_await())
    };

    let doc_gen = project
        .documents
        .get(active_script)
        .map(|d| d.source_generation)
        .unwrap_or(1);
    let target = TargetId::hks_invocation(inv_schema.callable.clone(), chain_range);
    let base_addr = PropertyAddress::new(DocumentId::new(active_script), target, PropertyPath::root());
    let active_sig = state.active_overload_signatures.get(&base_addr).cloned();
    let exec = ExecutionContractSpec {
        show_await_toggle: handle_name.trim().is_empty() && (can_await || awaited),
        awaited,
        result_binding: (!handle_name.trim().is_empty()).then(|| handle_name.trim().to_owned()),
        anchor: Some(crate::model::universal_inspector::EditAnchor::new(
            doc_gen,
            hiraku_schema::SignatureKey::new("fluent_await"),
            hiraku_script::Span::new_with_end(item.span.start, item.span.end),
        )),
    };
    let mut inv_for_spec = inv_schema;
    inv_for_spec.is_awaitable = exec.show_await_toggle;

    let spec = build_invocation_inspector_spec(
        project,
        &mut state.property_session,
        base_addr,
        &inv_for_spec,
        active_sig.as_ref(),
        exec,
    );

    // Keep ONLY family/action mode switchers, receiver handle picker, and handle variable rename
    // in `legacy_form`; all root parameters, `@:colorSlice`/native colors, `@:asset` &
    // `ScopedCatalog` pickers, grouped fluent modifiers, `+ Add Property`, and `Await` mount in
    // `InspectorUniversalRoot`!
    for sec in &mut legacy_form.sections {
        sec.rows.retain(|r| {
            matches!(
                r.key,
                InspectorField::PrinterAction
                    | InspectorField::FluentFamily
                    | InspectorField::FluentReceiverHandle
                    | InspectorField::FluentHandleName
            )
        });
    }
    legacy_form.sections.retain(|s| !s.rows.is_empty());

    Some(LiveUniversalCommandView::Invocation(spec))
}

fn ensure_invocation_registered_in_session(
    state: &mut InspectorState,
    inv_schema: &InvocationSchema,
) {
    if state
        .property_session
        .resolve_invocation_schema(&inv_schema.callable)
        .is_some()
    {
        return;
    }
    let mut dyn_bundle =
        PluginSchemaBundle::new("hiraku.inspector.dynamic_binding", env!("CARGO_PKG_VERSION"));
    dyn_bundle.invocations.push(inv_schema.clone());
    let mut next_bundles = Vec::with_capacity(state.property_session.schema_bundles().len() + 1);
    next_bundles.push(dyn_bundle);
    next_bundles.extend_from_slice(state.property_session.schema_bundles());
    state.property_session.set_schema_bundles(next_bundles);
}

fn locate_call_span_in_range(source: &str, stmt_range: Range<usize>) -> Range<usize> {
    let Some(slice) = source.get(stmt_range.clone()) else {
        return stmt_range;
    };
    if let Ok(program) = hiraku_script::parse_program(slice)
        && let Some(stmt) = program.statements.first()
    {
        match stmt {
            hiraku_script::ast::Stmt::Expr(expr) => {
                return (stmt_range.start + expr.span.start)..(stmt_range.start + expr.span.end);
            }
            hiraku_script::ast::Stmt::Let { value, .. }
            | hiraku_script::ast::Stmt::Global {
                value: Some(value), ..
            } => {
                return (stmt_range.start + value.span.start)..(stmt_range.start + value.span.end);
            }
            _ => {}
        }
    }
    stmt_range
}

fn locate_fluent_chain_span(
    source: &str,
    stmt_range: Range<usize>,
    _strip_trailing_await: bool,
) -> Range<usize> {
    // Keep full chain span (including `.await()` when present) so `HksSourceBackend` inserts new
    // fluent modifiers BEFORE terminal `.await()` / `.commit()` automatically!
    locate_call_span_in_range(source, stmt_range)
}

/// Strips a terminal zero-argument `.await(...)` call (including spaced `.await( )` or
/// `.await(/* ... */)`) using the parsed HKS AST span rather than literal string suffix matching.
fn strip_terminal_await_call(call_slice: &str) -> Option<&str> {
    let trimmed = call_slice.trim_end();
    if trimmed.is_empty() {
        return None;
    }
    let probe = format!("{trimmed}\n");
    let program = hiraku_script::parse_program(&probe).ok()?;
    if program.statements.len() != 1 {
        return None;
    }
    let hiraku_script::ast::Stmt::Expr(expr) = &program.statements[0] else {
        return None;
    };
    let hiraku_script::ast::ExprKind::Call {
        callee,
        arguments,
        trailing_block: None,
        ..
    } = &expr.kind
    else {
        return None;
    };
    if !arguments.is_empty() || expr.span.end != trimmed.len() {
        return None;
    }
    let hiraku_script::ast::ExprKind::Member { object, name } = &callee.kind else {
        return None;
    };
    if name != "await" || object.span.end > trimmed.len() {
        return None;
    }
    Some(trimmed[..object.span.end].trim_end())
}

fn count_trailing_block_statements(source: &str, call_range: Range<usize>) -> usize {
    let Some(slice) = source.get(call_range) else {
        return 0;
    };
    if let Ok(program) = hiraku_script::parse_program(slice)
        && let Some(hiraku_script::ast::Stmt::Expr(expr)) = program.statements.first()
        && let hiraku_script::ast::ExprKind::Call {
            trailing_block: Some(blk),
            ..
        } = &expr.kind
    {
        return blk.statements.len();
    }
    0
}

#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
struct UniversalViewSlotKind(bool); // false = Invocation, true = BlockWrapper

pub(super) fn mount_live_universal_command_view(
    world: &mut World,
    universal_root: Entity,
    view: LiveUniversalCommandView,
) {
    let want_wrapper = matches!(view, LiveUniversalCommandView::BlockWrapper(_));
    let existing_slot = world
        .get::<Children>(universal_root)
        .and_then(|children| children.first().copied())
        .filter(|&child| {
            world
                .get::<UniversalViewSlotKind>(child)
                .is_some_and(|k| k.0 == want_wrapper)
        });
    let slot = match existing_slot {
        Some(ent) => ent,
        None => {
            world.entity_mut(universal_root).despawn_children();
            world
                .spawn((
                    ChildOf(universal_root),
                    UniversalViewSlotKind(want_wrapper),
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        ..default()
                    },
                ))
                .observe(on_universal_command_property_edited)
                .observe(on_universal_command_add_modifier)
                .observe(on_universal_command_await_toggled)
                .observe(on_universal_command_overload_selected)
                .observe(on_universal_command_jump_to_source)
                .observe(on_universal_command_statement_action)
                .id()
        }
    };
    match view {
        LiveUniversalCommandView::Invocation(spec) => {
            mount_or_reconcile_invocation_inspector(world, slot, spec);
        }
        LiveUniversalCommandView::BlockWrapper(frame_spec) => {
            mount_or_reconcile_statement_frame(world, slot, frame_spec);
        }
    }
}

/// Applies an `InputPatchField` edit (or `None` revert!) directly through `PropertySession` and
/// `HksSourceBackend` on the active `.hks` statement, preserving `//` comments, sibling `Driven`
/// expressions (`enabled: !isCutscene`), `EmptyContainerPolicy::Preserve` (`permissions: .{}`),
/// and required root `.{}` on `story.withInput(.{}) { ... }`.
pub(super) fn try_apply_input_patch_via_session(
    is_scoped_with_input: bool,
    field: InputPatchField,
    next_value: Option<bool>,
    state: &mut InspectorState,
    project: &mut EditorProject,
) -> Option<bool> {
    let active_script = project.active_tab.clone()?;
    let sel = project.selected_command?;
    let doc = project.documents.get(&active_script)?;
    let item = doc.commands.get(sel)?;
    let call_range = locate_call_span_in_range(&doc.source, item.span.clone());

    sync_inspector_property_session(state, project);
    let callee_name = if is_scoped_with_input {
        "withInput"
    } else {
        "input"
    };
    let callable = CallableKey::namespaced(SchemaDomain::Story, "story", callee_name);
    let struct_schema = engine_catalog().struct_schema(ScriptDomain::Story, "InputPatch")?;
    let perms_schema = engine_catalog().struct_schema(ScriptDomain::Story, "InputPermissions")?;

    let (segments, prop_schema): (Vec<PathSegment>, PropertySchema) = match field {
        InputPatchField::Enabled => (
            vec![
                PathSegment::RootProp("patch".into()),
                PathSegment::Field("enabled".into()),
            ],
            struct_schema.field("enabled")?.property.clone(),
        ),
        InputPatchField::FastForward => (
            vec![
                PathSegment::RootProp("patch".into()),
                PathSegment::Field("fastForward".into()),
            ],
            struct_schema.field("fastForward")?.property.clone(),
        ),
        InputPatchField::Auto => (
            vec![
                PathSegment::RootProp("patch".into()),
                PathSegment::Field("auto".into()),
            ],
            struct_schema.field("auto")?.property.clone(),
        ),
        other => {
            let perm_key = match other {
                InputPatchField::PermAdvance => "advance",
                InputPatchField::PermPause => "pause",
                InputPatchField::PermFastForward => "fastForward",
                InputPatchField::PermSkipMovie => "skipMovie",
                InputPatchField::PermAuto => "auto",
                InputPatchField::PermVisibility => "visibility",
                InputPatchField::PermHistory => "history",
                InputPatchField::PermRollback => "rollback",
                _ => return None,
            };
            (
                vec![
                    PathSegment::RootProp("patch".into()),
                    PathSegment::Field("permissions".into()),
                    PathSegment::Field(perm_key.into()),
                ],
                perms_schema.field(perm_key)?.property.clone(),
            )
        }
    };

    let address = PropertyAddress::new(
        DocumentId::new(active_script),
        TargetId::hks_invocation(callable, call_range),
        PropertyPath::new(segments),
    );

    match next_value {
        Some(b) => {
            let report = state
                .property_session
                .commit(
                    project,
                    &address,
                    &prop_schema,
                    LeafWrite::SetLiteral(PropertyLiteral::bool(b)),
                    None,
                    None,
                )
                .ok()?;
            Some(report.changed)
        }
        None => {
            let report = state
                .property_session
                .revert_to_default(project, &address, &prop_schema, None, None)
                .ok()?;
            Some(report.changed)
        }
    }
}

/// Validates numeric drafts against schema `NumericPolicy` (`hard_min..=hard_max`) when editing
/// via programmatic `PropertyEdit::Text`.
pub(super) fn validate_against_schema_bounds(
    project: Option<&EditorProject>,
    receiver_type: Option<&str>,
    callee_or_method: &str,
    arg_index: usize,
    trimmed_literal: &str,
) -> Option<ValidationState> {
    let (min, max, allow_float) =
        schema_scalar_bounds_for_call(project, receiver_type, callee_or_method, arg_index)?;
    let v = validate_number_raw(trimmed_literal, allow_float, min, max);
    (v != ValidationState::Valid).then_some(v)
}

// ============================================================================
// Bevy EntityEvent Observers on `InspectorUniversalRoot`
// ============================================================================

fn refresh_after_universal_edit(
    state: &mut InspectorState,
    project: &mut EditorProject,
    q_universal: &Query<Entity, With<InspectorUniversalRoot>>,
    q_preview: &mut Query<&mut Text, With<InspectorSourcePreview>>,
    commands: &mut Commands,
) {
    let prev_discriminant = state.draft.as_ref().map(std::mem::discriminant);
    project.sync_authoring_index();
    if let Some(active) = project.active_tab.clone()
        && let Some(sel) = project.selected_command
        && let Some(doc) = project.documents.get(&active)
        && let Some(item) = doc.commands.get(sel)
    {
        let next_fields = item.fields.clone();
        let src = doc.source.clone();
        let span_start = item.span.start;
        let ctx = project.semantic_context(&active);
        state.semantic_draft = semantic_statement_at(&ctx, &src, span_start);
        state.draft = Some(next_fields);
        if let Ok(mut preview) = q_preview.single_mut() {
            preview.0 = truncate_multiline(&item.raw_source, 8, 480);
        }
    }

    let next_discriminant = state.draft.as_ref().map(std::mem::discriminant);
    let representation_changed = prev_discriminant != next_discriminant;

    let Ok(universal_root) = q_universal.single() else {
        state.last_revision = 0;
        return;
    };
    let Some(item) = project.selected_command_item().cloned() else {
        state.last_revision = 0;
        return;
    };
    let Some(draft) = state.draft.clone() else {
        state.last_revision = 0;
        return;
    };
    let sem = state.semantic_draft.clone();
    let mut dummy_form = PropertyForm {
        sections: Vec::new(),
    };
    let universal_view = prepare_live_universal_command_view(
        &item,
        &draft,
        sem.as_ref(),
        &mut dummy_form,
        state,
        project,
    );

    match universal_view {
        Some(view) if !representation_changed => {
            state.last_revision = project.revision;
            state.last_doc_source_generation = project
                .active_tab
                .as_deref()
                .and_then(|p| project.documents.get(p))
                .map(|d| d.source_generation);
            commands.queue(move |world: &mut World| {
                if world.get_entity(universal_root).is_ok() {
                    if let Some(mut node) = world.get_mut::<Node>(universal_root) {
                        node.display = Display::Flex;
                    }
                    mount_live_universal_command_view(world, universal_root, view);
                }
            });
        }
        _ => {
            // Command transitioned to a different `CommandFields` representation (e.g. reverting
            // the last advanced modifier on `char("Hero").tint(...)` returns to compact `Character`,
            // for which `prepare_live_universal_command_view` is `None`!). Immediately unmount
            // obsolete universal controls AND leave `state.last_revision = 0` so
            // `rebuild_inspector_on_change` rebuilds header + legacy `InspectorFormRoot` + extras!
            state.last_revision = 0;
            state.form_generation = state.form_generation.wrapping_add(1);
            commands.queue(move |world: &mut World| {
                if world.get_entity(universal_root).is_ok() {
                    if let Some(mut node) = world.get_mut::<Node>(universal_root) {
                        node.display = Display::None;
                    }
                    world.entity_mut(universal_root).despawn_children();
                }
            });
        }
    }
}

pub(super) fn on_universal_command_property_edited(
    ev: On<UniversalPropertyEdited>,
    q_universal: Query<Entity, With<InspectorUniversalRoot>>,
    mut q_preview: Query<&mut Text, With<InspectorSourcePreview>>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
    mut commands: Commands,
) {
    sync_inspector_property_session(&mut state, &project);

    match &ev.action {
        UniversalPropertyAction::CancelScrub => {
            if state.property_session.cancel_scrub_for(
                &mut project,
                &ev.address,
                Some(ev.token),
            ) {
                refresh_after_universal_edit(
                    &mut state,
                    &mut project,
                    &q_universal,
                    &mut q_preview,
                    &mut commands,
                );
            }
        }
        UniversalPropertyAction::RevertToDefault => {
            if let Ok(report) = state.property_session.revert_to_default(
                &mut project,
                &ev.address,
                &ev.schema,
                ev.anchor.as_ref(),
                Some(ev.token),
            ) && report.changed
            {
                refresh_after_universal_edit(
                    &mut state,
                    &mut project,
                    &q_universal,
                    &mut q_preview,
                    &mut commands,
                );
            }
        }
        UniversalPropertyAction::Write(write) => {
            if ev.committed {
                if state
                    .property_session
                    .commit(
                        &mut project,
                        &ev.address,
                        &ev.schema,
                        write.clone(),
                        ev.anchor.as_ref(),
                        Some(ev.token),
                    )
                    .is_ok()
                {
                    refresh_after_universal_edit(
                        &mut state,
                        &mut project,
                        &q_universal,
                        &mut q_preview,
                        &mut commands,
                    );
                }
            } else if state
                .property_session
                .scrub_preview(
                    &mut project,
                    &ev.address,
                    &ev.schema,
                    write.clone(),
                    ev.anchor.as_ref(),
                    Some(ev.token),
                )
                .is_ok()
            {
                // Keep active scrubbing widget / ColorPanelPopover bindings pinned to the scrub
                // baseline across intermediate drag frames so span shifts (`255` -> `0`) never
                // break baseline transaction identity or mint/retire mid-gesture tokens.
                state.last_revision = project.revision;
                state.last_doc_source_generation = project
                    .active_tab
                    .as_deref()
                    .and_then(|p| project.documents.get(p))
                    .map(|d| d.source_generation);
                if let Some(item) = project.selected_command_item()
                    && let Ok(mut preview) = q_preview.single_mut()
                {
                    preview.0 = truncate_multiline(&item.raw_source, 8, 480);
                }
            }
        }
    }
}

pub(super) fn on_universal_command_add_modifier(
    ev: On<UniversalAddModifierRequested>,
    q_universal: Query<Entity, With<InspectorUniversalRoot>>,
    mut q_preview: Query<&mut Text, With<InspectorSourcePreview>>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
    mut commands: Commands,
) {
    sync_inspector_property_session(&mut state, &project);
    if state
        .property_session
        .validate_interaction_token(&ev.token)
        .is_err()
    {
        return;
    }
    let Some((origin_doc, anchor)) = state.token_anchors.remove(&ev.token) else {
        return;
    };
    if origin_doc != ev.target_address.document.as_str() {
        return;
    }
    let TargetId::HksInvocation { ref callable, .. } = ev.target_address.target else {
        return;
    };
    let Some(inv_schema) = state
        .property_session
        .resolve_invocation_schema(callable)
        .cloned()
    else {
        return;
    };
    let Some(mod_schema) = inv_schema.fluent_modifier(&ev.method_name).cloned() else {
        return;
    };

    let mod_addr = ev
        .target_address
        .with_path(PropertyPath::modifier(&mod_schema.method_name));
    let (prop_schema, write) = seed_write_for_added_modifier(&mod_schema, &project);

    if let Ok(report) = state.property_session.commit(
        &mut project,
        &mod_addr,
        &prop_schema,
        write,
        Some(&anchor),
        Some(ev.token),
    ) && report.changed
    {
        state.property_session.bump_form_generation();
        state.token_anchors.clear();
        refresh_after_universal_edit(
            &mut state,
            &mut project,
            &q_universal,
            &mut q_preview,
            &mut commands,
        );
    }
}

fn seed_write_for_added_modifier(
    mod_schema: &FluentModifierSchema,
    project: &EditorProject,
) -> (PropertySchema, LeafWrite) {
    let wrap_sequential = |w: LeafWrite| {
        if mod_schema.cardinality == FluentCardinality::Sequential {
            LeafWrite::AppendSequentialModifier(Box::new(w))
        } else {
            w
        }
    };
    let Some(ov) = mod_schema.overloads.first() else {
        let p = PropertySchema::new(&mod_schema.method_name, ValueDomain::Bool);
        return (
            p,
            wrap_sequential(LeafWrite::SetLiteral(PropertyLiteral::bool(true))),
        );
    };
    let Some(proj) = ov.projections.first() else {
        let p = PropertySchema::new(&mod_schema.method_name, ValueDomain::Bool);
        return (
            p,
            wrap_sequential(LeafWrite::SetLiteral(PropertyLiteral::bool(true))),
        );
    };

    let prop = proj.property.clone();
    if mod_schema.cardinality == FluentCardinality::OrderedList {
        let lit = project_aware_seed_literal(&prop, project);
        return (
            prop,
            LeafWrite::InsertListItem {
                index: None,
                value: lit,
            },
        );
    }

    let base_write = match &proj.projection {
        ArgProjection::Composite { channels } => {
            let is_int = prop.domain.is_integer_only()
                || matches!(
                    prop.subtype,
                    PropertySubType::ColorSrgb {
                        encoding: ColorEncoding::Byte255,
                        ..
                    } | PropertySubType::ColorLinear {
                        encoding: ColorEncoding::Byte255,
                        ..
                    }
                );
            let values: Vec<NumericLiteral> = channels
                .iter()
                .map(|c| {
                    if is_int {
                        NumericLiteral::Int(c.suggested_seed.round() as i64)
                    } else {
                        NumericLiteral::Float(c.suggested_seed)
                    }
                })
                .collect();
            let edit = ChannelEdit::new(ChannelMask::first_n(values.len()), values);
            LeafWrite::SetChannels(edit)
        }
        _ => {
            let lit = project_aware_seed_literal(&prop, project);
            LeafWrite::SetLiteral(lit)
        }
    };

    let final_write = if mod_schema.cardinality == FluentCardinality::Sequential {
        LeafWrite::AppendSequentialModifier(Box::new(base_write))
    } else {
        base_write
    };
    (prop, final_write)
}

fn project_aware_seed_literal(prop: &PropertySchema, project: &EditorProject) -> PropertyLiteral {
    if let Some(seed) = &prop.meta.suggested_value {
        return seed.clone();
    }
    match &prop.subtype {
        PropertySubType::AssetPath(AssetKind::Texture) => {
            if let Some(id) = project.assets.default_background_id() {
                return PropertyLiteral::String(id);
            }
        }
        PropertySubType::AssetPath(AssetKind::Character) => {
            if let Some(c) = project.assets.engine_catalog.characters.first() {
                return PropertyLiteral::String(c.id.clone());
            }
        }
        PropertySubType::AssetPath(AssetKind::Music) => {
            if let Some(m) = project.assets.engine_catalog.music.first() {
                return PropertyLiteral::String(m.id.clone());
            }
        }
        PropertySubType::AssetPath(AssetKind::Sfx) => {
            if let Some(s) = project.assets.engine_catalog.sfx.first() {
                return PropertyLiteral::String(s.id.clone());
            }
        }
        PropertySubType::AssetPath(AssetKind::Voice) => {
            if let Some(v) = project.assets.engine_catalog.voices.first() {
                return PropertyLiteral::String(v.id.clone());
            }
        }
        PropertySubType::ScopedCatalog(ScopedCatalogQuery::CharacterPose { .. }) => {
            if let Some(pose) = project
                .assets
                .engine_catalog
                .characters
                .first()
                .and_then(|c| c.poses.first())
            {
                return PropertyLiteral::String(pose.clone());
            }
            return PropertyLiteral::String("neutral".into());
        }
        PropertySubType::ScopedCatalog(ScopedCatalogQuery::CharacterMotion { .. }) => {
            if let Some(motion) = project
                .assets
                .engine_catalog
                .characters
                .first()
                .and_then(|c| c.motions.first())
            {
                return PropertyLiteral::String(motion.clone());
            }
            return PropertyLiteral::String("breathe".into());
        }
        _ => {}
    }
    let schemas = crate::ui::universal_inspector::SchemaCatalog::new(vec![
        engine_catalog().schema_bundle(ScriptDomain::Story).clone(),
    ]);
    default_literal_for_schema(prop, &schemas)
}

pub(super) fn on_universal_command_await_toggled(
    ev: On<UniversalAwaitToggled>,
    q_universal: Query<Entity, With<InspectorUniversalRoot>>,
    mut q_preview: Query<&mut Text, With<InspectorSourcePreview>>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
    mut commands: Commands,
) {
    if state
        .property_session
        .validate_interaction_token(&ev.token)
        .is_err()
    {
        return;
    }
    let Some(anchor) = &ev.anchor else {
        return;
    };
    let doc_path = ev.target_address.document.as_str().to_owned();
    let (expected_gen, call_range, next_call) = {
        let Some(doc) = project.documents.get(&doc_path) else {
            return;
        };
        if doc.source_generation != anchor.source_generation {
            return;
        }
        let stmt_range = anchor.source_span.range();
        if stmt_range.start > stmt_range.end || stmt_range.end > doc.source.len() {
            return;
        }
        let cr = locate_call_span_in_range(&doc.source, stmt_range);
        let Some(slice) = doc.source.get(cr.clone()) else {
            return;
        };
        let trimmed = slice.trim_end();
        let updated = if ev.awaited {
            if strip_terminal_await_call(trimmed).is_some() {
                return;
            }
            format!("{trimmed}.await()")
        } else if let Some(stripped) = strip_terminal_await_call(trimmed) {
            stripped.to_owned()
        } else {
            return;
        };
        (anchor.source_generation, cr, updated)
    };

    let plan = EditPlan::new(vec![SourcePatch::replace(call_range, next_call)])
        .with_expected_generation(expected_gen);
    if project.apply_edit_plan_to_document(&doc_path, &plan) {
        state.property_session.bump_form_generation();
        if project.active_tab.as_deref() == Some(doc_path.as_str()) {
            refresh_after_universal_edit(
                &mut state,
                &mut project,
                &q_universal,
                &mut q_preview,
                &mut commands,
            );
        }
    }
}

pub(super) fn on_universal_command_overload_selected(
    ev: On<UniversalOverloadSelected>,
    q_universal: Query<Entity, With<InspectorUniversalRoot>>,
    mut q_preview: Query<&mut Text, With<InspectorSourcePreview>>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
    mut commands: Commands,
) {
    if state
        .property_session
        .validate_interaction_token(&ev.token)
        .is_err()
    {
        return;
    }
    state
        .active_overload_signatures
        .insert(ev.target_address.clone(), ev.signature.clone());
    refresh_after_universal_edit(
        &mut state,
        &mut project,
        &q_universal,
        &mut q_preview,
        &mut commands,
    );
}

pub(super) fn on_universal_command_jump_to_source(
    ev: On<UniversalJumpToSourceRequested>,
    mut project: ResMut<EditorProject>,
) {
    let path = ev.address.document.0.clone();
    let line = project.documents.get(&path).and_then(|doc| {
        let byte_off = ev
            .anchor
            .as_ref()
            .map(|a| a.source_span.start)
            .or_else(|| match &ev.address.target {
                TargetId::HksInvocation { expr_range, .. }
                | TargetId::HksStructLiteral { expr_range, .. } => Some(expr_range.0),
                TargetId::HsonRoot { .. } => None,
            })?;
        Some(doc.source[..byte_off.min(doc.source.len())].matches('\n').count() + 1)
    });
    project.focus_playing(&path, line);
}

pub(super) fn on_universal_command_statement_action(
    ev: On<UniversalStatementActionRequested>,
    mut project: ResMut<EditorProject>,
) {
    if let UniversalStatementAction::JumpToBody = ev.action
        && let Some(active) = project.active_tab.clone()
        && let Some(item) = project.selected_command_item()
    {
        let line = item.line;
        project.focus_playing(&active, Some(line));
    }
}
