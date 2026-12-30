//! Authoritative lossless `.hks` AST/CST & `BoundCall` source backend
//! (Astra Review §4.5–4.7, §5.5, §7.3–7.4, §9.2).
//!
//! Responsibilities:
//! 1. Bind every root call, constructor, and fluent modifier link via
//!    [`hiraku_script::call_binding::bind_call_shape`] (`BoundCall`, `BoundSlot`) and formal
//!    `ParamId` [`ArgProjection`] (`Single`, `Composite`, `RecordExpand`).
//! 2. Backend-enforced composite channel locking (`effective_mask = changed_mask & writable_literal_mask`)
//!    so `Driven` channels (`fadeAlpha`, `calcAlpha()`, `r`, `b`, `a`) are never overwritten by
//!    color wheel drags, hex pastes, presets, or multi-selection edits.
//! 3. Structural call-argument revert & declaration-ordered insertion (`foo(1, 8, 9)` revert `b` ->
//!    `foo(1, c: 9)`, `foo(1, c: 9)` set `b = 7` -> `foo(1, b: 7, c: 9)`), preserving inline
//!    `/* timing */` comments and evaluation order, verified by a `bind_call_shape` postcondition.
//! 4. Story & UI post-block fluent chains (`char("akari").pose("smile").time(300ms)` AND
//!    `button(idx) { text(lbl) }.size(.abs(720, 72))`), supporting lazy modifier insertion,
//!    `ExclusiveGroup` swap, generation- and `StableItemId`-guarded `OrderedList` (`.pose(...)`),
//!    and `RemoveFluentModifier` revert.
//! 5. `.{ ... }` `StructLiteral` & `PartialRecord` field patching with mixed literal + `Driven`
//!    siblings, `EmptyContainerPolicy::{Preserve, PruneIfEquivalentToAbsent}`, and required root
//!    `.{}` preservation (`story.withInput(.{}) { ... }`).

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

use hiraku_schema::{
    ArgProjection, CallableKey, ChannelProjection, ColorEncoding, DimensionUnit, DimensionValue,
    DurationSyntax, EmptyContainerPolicy, EnumSchema, EnumSchemaRef, ExpressionMode,
    FluentCardinality, FluentModifierSchema, InvocationSchema, InvocationVariantSchema,
    NumericLiteral, ParamDecl, ParamId, ParameterOmission as SchemaOmission, PluginSchemaBundle,
    ProjectedProperty, PropertyLiteral, PropertySchema, PropertySubType, RecordSemantics,
    ScalarKind, SignatureKey, StructFieldSchema, StructSchema, StructSchemaRef, ValueDomain,
};
use hiraku_script::{
    Argument, AuthoringFloat, Block, BoundCall, BoundSlot, CallParamSpec, CallShapeSignature,
    ConstValue, Expr, ExprKind, MapField, NumberUnit, ParameterOmission as ScriptOmission, Program,
    ScriptDuration, Span, Stmt, cst::{SyntaxToken, SyntaxTree}, lex::TokenKind, split_call_arguments,
};

use super::super::command_list::{EditPlan, SourcePatch};
use super::super::project::DiagnosticSeverity;
use super::hson_backend::{
    detect_newline, format_clean_float, format_hson_key, line_indentation_at,
    parse_hex_color_bytes, resolve_container_policy,
    validate_literal_against_numeric_policy, validate_single_numeric_with_policy,
};
use super::session::{PendingItemMutation, PreparedSourceEdit, SessionError, StableItemTracker};
use super::types::{
    ChannelEdit, ChannelMask, ChannelRead, EditAnchor, LeafWrite, OrderedListItemSnapshot,
    OverrideState, PathSegment, Presence, PropertyAddress, PropertyCapabilities,
    PropertyDiagnostic, PropertyPath, PropertySnapshot, ReadValue, RevertSemantics, StableItemId,
    TargetId,
};

/// Lossless `.hks` source backend powered by `SyntaxTree`, `bind_call_shape`, and `EditPlan`.
#[derive(Clone, Debug, Default)]
pub struct HksSourceBackend;

impl HksSourceBackend {
    pub fn new() -> Self {
        Self
    }

    pub fn read_property(
        &self,
        source: &str,
        source_generation: u64,
        schemas: &[PluginSchemaBundle],
        address: &PropertyAddress,
        property_schema: &PropertySchema,
        item_tracker: Option<&StableItemTracker>,
    ) -> PropertySnapshot {
        let tree = SyntaxTree::parse(source);
        let Some(program) = &tree.ast else {
            let msg = tree
                .errors
                .first()
                .map(|e| e.message.clone())
                .unwrap_or_else(|| "HKS syntax error".into());
            return invalid_hks_snapshot(msg, None, property_schema);
        };

        match &address.target {
            TargetId::HksStructLiteral { schema, expr_range } => {
                let Some(struct_expr) = locate_struct_literal_in_program(program, *expr_range)
                else {
                    return invalid_hks_snapshot(
                        "target HKS `.{ ... }` struct literal not found".into(),
                        None,
                        property_schema,
                    );
                };
                let root_struct = schemas.iter().find_map(|b| b.struct_schema(schema));
                read_record_path_in_hks(
                    source,
                    source_generation,
                    &tree,
                    struct_expr,
                    root_struct,
                    schemas,
                    address.path.segments(),
                    property_schema,
                    SignatureKey::new(format!("struct:{}", schema.as_str())),
                )
            }
            TargetId::HksInvocation {
                callable,
                expr_range,
            } => {
                let Some(chain) =
                    locate_invocation_chain_in_program(program, &tree.tokens, callable, *expr_range)
                else {
                    return invalid_hks_snapshot(
                        format!("target HKS invocation `{callable}` not found"),
                        None,
                        property_schema,
                    );
                };
                let inv_schema = find_invocation_schema(schemas, callable);
                self.read_from_chain(
                    source,
                    source_generation,
                    &tree,
                    &chain,
                    inv_schema,
                    schemas,
                    address,
                    property_schema,
                    item_tracker,
                )
            }
            TargetId::HsonRoot { .. } => invalid_hks_snapshot(
                "HsonRoot target cannot be read by HksSourceBackend".into(),
                None,
                property_schema,
            ),
        }
    }

    pub fn read_ordered_list_items(
        &self,
        source: &str,
        source_generation: u64,
        schemas: &[PluginSchemaBundle],
        base_address: &PropertyAddress,
        method: &str,
        item_schema: &PropertySchema,
        item_tracker: &mut StableItemTracker,
    ) -> Vec<OrderedListItemSnapshot> {
        let TargetId::HksInvocation {
            callable,
            expr_range,
        } = &base_address.target
        else {
            return Vec::new();
        };
        let tree = SyntaxTree::parse(source);
        let Some(program) = &tree.ast else {
            return Vec::new();
        };
        let Some(chain) =
            locate_invocation_chain_in_program(program, &tree.tokens, callable, *expr_range)
        else {
            return Vec::new();
        };
        let inv_schema = find_invocation_schema(schemas, callable);
        let mod_schema = inv_schema.and_then(|inv| inv.fluent_modifier(method));

        let links: Vec<&FluentLinkView<'_>> = chain
            .modifiers
            .iter()
            .filter(|m| m.method_name == method)
            .collect();
        let fingerprints: Vec<String> = links
            .iter()
            .map(|l| source[l.dot_span.start..l.call.call_span.end].to_owned())
            .collect();
        let stable_ids = item_tracker.sync_with_fingerprints(
            &base_address.document,
            &base_address.target,
            method,
            source_generation,
            &fingerprints,
        );

        let mut out = Vec::with_capacity(links.len());
        for (occ_idx, (link, &item_id)) in links.iter().zip(&stable_ids).enumerate() {
            let seg = PathSegment::ModifierOccurrence {
                method: method.to_owned(),
                occurrence: occ_idx,
                stable_id: Some(item_id),
            };
            let item_address = base_address.with_path(PropertyPath::new(vec![seg]));
            let mut snap = read_modifier_link_snapshot(
                source,
                source_generation,
                &tree,
                link,
                mod_schema,
                schemas,
                &[],
                item_schema,
                Some(item_id),
            );
            if let Some(anc) = &mut snap.anchor {
                anc.stable_item_id = Some(item_id);
            }
            out.push(OrderedListItemSnapshot {
                occurrence: occ_idx,
                item_id,
                address: item_address,
                snapshot: snap,
            });
        }
        out
    }

    pub fn plan_write(
        &self,
        source: &str,
        source_generation: u64,
        schemas: &[PluginSchemaBundle],
        address: &PropertyAddress,
        property_schema: &PropertySchema,
        write: &LeafWrite,
        anchor: Option<&EditAnchor>,
        item_tracker: &mut StableItemTracker,
    ) -> Result<PreparedSourceEdit, SessionError> {
        if let Some(anc) = anchor
            && anc.source_generation != source_generation
        {
            return Err(SessionError::StaleAnchor {
                expected_generation: anc.source_generation,
                actual_generation: source_generation,
            });
        }

        let tree = SyntaxTree::parse(source);
        let Some(program) = &tree.ast else {
            let msg = tree
                .errors
                .first()
                .map(|e| e.message.clone())
                .unwrap_or_else(|| "base HKS source contains syntax errors".into());
            return Err(SessionError::InvalidWrite(msg));
        };

        match &address.target {
            TargetId::HksStructLiteral { schema, expr_range } => {
                let struct_expr = locate_struct_literal_in_program(program, *expr_range)
                    .ok_or_else(|| {
                        SessionError::TargetNotFound(
                            "target HKS `.{ ... }` struct literal not found".into(),
                        )
                    })?;
                let root_struct = schemas.iter().find_map(|b| b.struct_schema(schema));
                plan_hks_record_write(
                    source,
                    source_generation,
                    &tree,
                    struct_expr,
                    root_struct,
                    schemas,
                    address.path.segments(),
                    property_schema,
                    write,
                    &[],
                )
            }
            TargetId::HksInvocation {
                callable,
                expr_range,
            } => {
                let chain = locate_invocation_chain_in_program(
                    program,
                    &tree.tokens,
                    callable,
                    *expr_range,
                )
                .ok_or_else(|| {
                    SessionError::TargetNotFound(format!(
                        "target HKS invocation `{callable}` not found"
                    ))
                })?;
                let inv_schema = find_invocation_schema(schemas, callable).ok_or_else(|| {
                    SessionError::SchemaError(format!(
                        "InvocationSchema not registered for `{callable}`"
                    ))
                })?;
                self.plan_chain_write(
                    source,
                    source_generation,
                    &tree,
                    &chain,
                    inv_schema,
                    schemas,
                    address,
                    property_schema,
                    write,
                    anchor,
                    item_tracker,
                )
            }
            TargetId::HsonRoot { .. } => Err(SessionError::SchemaError(
                "HsonRoot target cannot be written by HksSourceBackend".into(),
            )),
        }
    }

    pub fn plan_revert(
        &self,
        source: &str,
        source_generation: u64,
        schemas: &[PluginSchemaBundle],
        address: &PropertyAddress,
        property_schema: &PropertySchema,
        anchor: Option<&EditAnchor>,
        item_tracker: &mut StableItemTracker,
    ) -> Result<PreparedSourceEdit, SessionError> {
        if let Some(anc) = anchor
            && anc.source_generation != source_generation
        {
            return Err(SessionError::StaleAnchor {
                expected_generation: anc.source_generation,
                actual_generation: source_generation,
            });
        }

        let tree = SyntaxTree::parse(source);
        let Some(program) = &tree.ast else {
            let msg = tree
                .errors
                .first()
                .map(|e| e.message.clone())
                .unwrap_or_else(|| "base HKS source contains syntax errors".into());
            return Err(SessionError::InvalidWrite(msg));
        };

        match &address.target {
            TargetId::HksStructLiteral { schema, expr_range } => {
                let struct_expr = locate_struct_literal_in_program(program, *expr_range)
                    .ok_or_else(|| {
                        SessionError::TargetNotFound(
                            "target HKS `.{ ... }` struct literal not found".into(),
                        )
                    })?;
                let root_struct = schemas.iter().find_map(|b| b.struct_schema(schema));
                plan_hks_record_revert(
                    source,
                    source_generation,
                    &tree,
                    struct_expr,
                    root_struct,
                    schemas,
                    address.path.segments(),
                    true,
                    &[],
                )
            }
            TargetId::HksInvocation {
                callable,
                expr_range,
            } => {
                let chain = locate_invocation_chain_in_program(
                    program,
                    &tree.tokens,
                    callable,
                    *expr_range,
                )
                .ok_or_else(|| {
                    SessionError::TargetNotFound(format!(
                        "target HKS invocation `{callable}` not found"
                    ))
                })?;
                let inv_schema = find_invocation_schema(schemas, callable).ok_or_else(|| {
                    SessionError::SchemaError(format!(
                        "InvocationSchema not registered for `{callable}`"
                    ))
                })?;
                self.plan_chain_revert(
                    source,
                    source_generation,
                    &tree,
                    &chain,
                    inv_schema,
                    schemas,
                    address,
                    property_schema,
                    anchor,
                    item_tracker,
                )
            }
            TargetId::HsonRoot { .. } => Err(SessionError::SchemaError(
                "HsonRoot target cannot be reverted by HksSourceBackend".into(),
            )),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn read_from_chain(
        &self,
        source: &str,
        source_generation: u64,
        tree: &SyntaxTree,
        chain: &FluentChainView<'_>,
        inv_schema: Option<&InvocationSchema>,
        schemas: &[PluginSchemaBundle],
        address: &PropertyAddress,
        property_schema: &PropertySchema,
        item_tracker: Option<&StableItemTracker>,
    ) -> PropertySnapshot {
        let Some(inv) = inv_schema else {
            return invalid_hks_snapshot(
                "no InvocationSchema registered for target callable".into(),
                Some(chain.full_span),
                property_schema,
            );
        };

        let segments = address.path.segments();
        let Some((head, tail)) = segments.split_first() else {
            return invalid_hks_snapshot(
                "PropertyPath must not be empty when reading an invocation property".into(),
                Some(chain.full_span),
                property_schema,
            );
        };

        match head {
            PathSegment::RootProp(prop_id) => read_call_projected_property(
                source,
                source_generation,
                tree,
                &chain.root,
                &inv.overloads,
                schemas,
                prop_id,
                tail,
                property_schema,
                false,
                None,
            ),
            // Support direct `Field(...)` addressing into a single `RecordExpand` root parameter
            // (e.g. `story.withInput(.{ enabled: !isCutscene, permissions: .{ advance: false } })`).
            PathSegment::Field(_) => {
                if let Some((variant, bound, rec_proj, _)) =
                    find_unique_record_expand_on_call(&chain.root, &inv.overloads)
                {
                    let ArgProjection::RecordExpand { param, schema } = &rec_proj.projection else {
                        return invalid_hks_snapshot(
                            "expected RecordExpand projection".into(),
                            Some(chain.root.call_span),
                            property_schema,
                        );
                    };
                    return read_record_expand_slot(
                        source,
                        source_generation,
                        tree,
                        &chain.root,
                        variant,
                        &bound,
                        *param,
                        schema,
                        schemas,
                        segments,
                        property_schema,
                    );
                }
                invalid_hks_snapshot(
                    format!("root invocation `{}` has no RecordExpand parameter", inv.callable),
                    Some(chain.root.call_span),
                    property_schema,
                )
            }
            PathSegment::Modifier(method) => {
                let mod_schema = inv.fluent_modifier(method);
                let matching: Vec<&FluentLinkView<'_>> = chain
                    .modifiers
                    .iter()
                    .filter(|m| m.method_name == *method)
                    .collect();
                let Some(link) = matching.last().copied() else {
                    // Check if an ExclusiveGroup peer is present or modifier is simply omitted.
                    let effective_default = mod_schema
                        .and_then(|ms| ms.overloads.first())
                        .and_then(|ov| ov.projections.first())
                        .and_then(|proj| default_for_projection(ov_params(mod_schema), proj));
                    return omitted_modifier_snapshot(property_schema, effective_default);
                };
                read_modifier_link_snapshot(
                    source,
                    source_generation,
                    tree,
                    link,
                    mod_schema,
                    schemas,
                    tail,
                    property_schema,
                    None,
                )
            }
            PathSegment::ExclusiveGroup(group_name) => {
                let active_link = chain.modifiers.iter().rev().find(|m| {
                    inv.fluent_modifier(&m.method_name).is_some_and(|ms| {
                        matches!(&ms.cardinality, FluentCardinality::ExclusiveGroup(g) if g == group_name)
                    })
                });
                if let Some(link) = active_link {
                    let sig = inv
                        .fluent_modifier(&link.method_name)
                        .and_then(|ms| ms.overloads.first())
                        .map(|ov| ov.signature.clone())
                        .unwrap_or_else(|| SignatureKey::new(link.method_name.clone()));
                    PropertySnapshot {
                        value: ReadValue::Literal {
                            value: PropertyLiteral::unit_enum(link.method_name.clone()),
                            raw_spelling: Some(
                                source[link.dot_span.start..link.call.call_span.end].to_owned(),
                            ),
                        },
                        presence: Presence::Explicit,
                        override_state: OverrideState::ExplicitOverride {
                            revert: RevertSemantics::RemoveFluentModifier {
                                method: link.method_name.clone(),
                            },
                        },
                        capabilities: PropertyCapabilities {
                            can_write: true,
                            can_revert: true,
                            allow_driver: false,
                            expression_modes: Vec::new(),
                            preview: property_schema.meta.preview,
                            writable_channels: ChannelMask::CH0,
                            read_only_reason: None,
                        },
                        diagnostics: Vec::new(),
                        anchor: Some(EditAnchor::new(
                            source_generation,
                            sig,
                            Span::new_with_end(link.dot_span.start, link.call.call_span.end),
                        )),
                    }
                } else {
                    PropertySnapshot {
                        value: ReadValue::Omitted {
                            effective_default: Some(PropertyLiteral::unit_enum("none")),
                        },
                        presence: Presence::Absent,
                        override_state: OverrideState::DefaultImplicit,
                        capabilities: PropertyCapabilities {
                            can_write: true,
                            can_revert: false,
                            allow_driver: false,
                            expression_modes: Vec::new(),
                            preview: property_schema.meta.preview,
                            writable_channels: ChannelMask::CH0,
                            read_only_reason: None,
                        },
                        diagnostics: Vec::new(),
                        anchor: None,
                    }
                }
            }
            PathSegment::ModifierOccurrence {
                method,
                occurrence,
                stable_id,
            } => {
                let mod_schema = inv.fluent_modifier(method);
                let matching: Vec<&FluentLinkView<'_>> = chain
                    .modifiers
                    .iter()
                    .filter(|m| m.method_name == *method)
                    .collect();
                if let (Some(expected_id), Some(tracker)) = (stable_id, item_tracker)
                    && let Some(tracked) =
                        tracker.current_ids(&address.document, &address.target, method)
                    && tracked.get(*occurrence) != Some(expected_id)
                {
                    return invalid_hks_snapshot(
                        format!(
                            "stale `.{method}` item identity {:?} at occurrence {occurrence}",
                            expected_id
                        ),
                        Some(chain.full_span),
                        property_schema,
                    );
                }
                let Some(link) = matching.get(*occurrence).copied() else {
                    return omitted_modifier_snapshot(property_schema, None);
                };
                read_modifier_link_snapshot(
                    source,
                    source_generation,
                    tree,
                    link,
                    mod_schema,
                    schemas,
                    tail,
                    property_schema,
                    *stable_id,
                )
            }
            other => invalid_hks_snapshot(
                format!("unsupported leading HKS path segment `{other:?}`"),
                Some(chain.full_span),
                property_schema,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_chain_write(
        &self,
        source: &str,
        source_generation: u64,
        tree: &SyntaxTree,
        chain: &FluentChainView<'_>,
        inv_schema: &InvocationSchema,
        schemas: &[PluginSchemaBundle],
        address: &PropertyAddress,
        property_schema: &PropertySchema,
        write: &LeafWrite,
        anchor: Option<&EditAnchor>,
        item_tracker: &mut StableItemTracker,
    ) -> Result<PreparedSourceEdit, SessionError> {
        let segments = address.path.segments();
        let Some((head, tail)) = segments.split_first() else {
            return Err(SessionError::InvalidWrite(
                "PropertyPath must not be empty".into(),
            ));
        };

        // Always protect every sibling link and any trailing block outside the edited target!
        match head {
            PathSegment::RootProp(prop_id) => {
                let extra_protected = collect_chain_protected_spans_excluding_root(chain);
                plan_call_projected_write(
                    source,
                    source_generation,
                    tree,
                    chain.full_span.start,
                    None,
                    &chain.root,
                    &inv_schema.overloads,
                    schemas,
                    prop_id,
                    tail,
                    property_schema,
                    write,
                    &extra_protected,
                )
            }
            PathSegment::Field(_) => {
                let (variant, bound, rec_proj, _) =
                    find_unique_record_expand_on_call(&chain.root, &inv_schema.overloads)
                        .ok_or_else(|| {
                            SessionError::SchemaError(format!(
                                "callable `{}` has no RecordExpand parameter",
                                inv_schema.callable
                            ))
                        })?;
                let ArgProjection::RecordExpand { param, schema } = &rec_proj.projection else {
                    return Err(SessionError::SchemaError(
                        "expected RecordExpand projection".into(),
                    ));
                };
                let mut extra_protected = collect_chain_protected_spans_excluding_root(chain);
                if let Some(tb) = chain.root.trailing_block {
                    extra_protected.push(tb.span.range());
                }
                plan_record_expand_write(
                    source,
                    source_generation,
                    tree,
                    &chain.root,
                    variant,
                    &bound,
                    *param,
                    schema,
                    schemas,
                    segments,
                    property_schema,
                    write,
                    &extra_protected,
                )
            }
            PathSegment::Modifier(method) => {
                let mod_schema = inv_schema.fluent_modifier(method).ok_or_else(|| {
                    SessionError::SchemaError(format!(
                        "unknown fluent modifier `.{method}` on `{}`",
                        inv_schema.callable
                    ))
                })?;

                // Handle OrderedList collection operations (`InsertListItem`, `RemoveListItem`, `MoveListItem`)
                // directly on `PathSegment::Modifier(method)`.
                if matches!(
                    write,
                    LeafWrite::InsertListItem { .. }
                        | LeafWrite::RemoveListItem { .. }
                        | LeafWrite::MoveListItem { .. }
                ) && mod_schema.cardinality == FluentCardinality::OrderedList
                {
                    return plan_ordered_list_modifier_mutation(
                        source,
                        source_generation,
                        tree,
                        chain,
                        inv_schema,
                        mod_schema,
                        address,
                        property_schema,
                        write,
                        anchor,
                        item_tracker,
                    );
                }

                let (force_append, effective_write): (bool, &LeafWrite) = match write {
                    LeafWrite::AppendSequentialModifier(inner) => (true, inner.as_ref()),
                    other => (false, other),
                };

                // ExclusiveGroup peer selection/replacement resolves effective active state from
                // the final matching peer in source order and deduplicates repeated peers (P1-D).
                if !force_append
                    && tail.is_empty()
                    && mod_schema.overloads.iter().all(|ov| ov.projections.is_empty())
                    && let FluentCardinality::ExclusiveGroup(group_name) = &mod_schema.cardinality
                {
                    if matches!(effective_write, LeafWrite::SetLiteral(PropertyLiteral::Bool(false)))
                    {
                        return plan_remove_exclusive_group_peers(
                            source,
                            source_generation,
                            tree,
                            chain,
                            inv_schema,
                            group_name,
                        );
                    }
                    return plan_select_exclusive_group_member(
                        source,
                        source_generation,
                        tree,
                        chain,
                        inv_schema,
                        schemas,
                        group_name,
                        method,
                    );
                }

                // Check if modifier already exists in chain (skipped when appending a Sequential step!).
                if !force_append
                    && let Some((link_idx, link)) = chain
                        .modifiers
                        .iter()
                        .enumerate()
                        .rfind(|(_, m)| m.method_name == *method)
                {
                    if mod_schema.overloads.iter().all(|ov| ov.projections.is_empty())
                        && tail.is_empty()
                    {
                        return match effective_write {
                            LeafWrite::SetLiteral(PropertyLiteral::Bool(true)) => {
                                Ok(PreparedSourceEdit::unchanged(
                                    EditPlan::default()
                                        .with_expected_generation(source_generation),
                                ))
                            }
                            LeafWrite::SetLiteral(PropertyLiteral::Bool(false)) => {
                                let del_range =
                                    compute_fluent_link_removal_range(source, &tree.tokens, link);
                                let extra_protected = collect_chain_protected_spans_for_deleted_link(
                                    chain, link_idx, &del_range,
                                );
                                let mut plan =
                                    EditPlan::new(vec![SourcePatch::replace(del_range, "")])
                                        .with_expected_generation(source_generation);
                                for sp in extra_protected {
                                    plan = plan
                                        .protect_span(source, sp)
                                        .map_err(SessionError::EditPlan)?;
                                }
                                Ok(PreparedSourceEdit {
                                    plan,
                                    changed: true,
                                    effective_channel_mask: None,
                                    postcondition: None,
                                    pending_item_mutation: None,
                                })
                            }
                            other => Err(SessionError::InvalidWrite(format!(
                                "unsupported write `{other:?}` on zero-argument modifier `.{method}()`"
                            ))),
                        };
                    }
                    let extra_protected = collect_chain_protected_spans_excluding_link(chain, link_idx);
                    let prop_id = resolve_modifier_prop_id(mod_schema, tail);
                    let sub_tail = strip_leading_modifier_prop(mod_schema, tail);
                    return plan_call_projected_write(
                        source,
                        source_generation,
                        tree,
                        chain.full_span.start,
                        Some((method.as_str(), count_occurrence_up_to(chain, method, link_idx))),
                        &link.call,
                        &mod_schema.overloads,
                        schemas,
                        &prop_id,
                        sub_tail,
                        property_schema,
                        effective_write,
                        &extra_protected,
                    );
                }

                // Check ExclusiveGroup swap for parameterized ExclusiveGroup members (e.g. `.transition(...)` <-> `.dissolve(...)`).
                if let FluentCardinality::ExclusiveGroup(group_name) = &mod_schema.cardinality {
                    let peers = find_all_exclusive_group_peers(chain, inv_schema, group_name);
                    if let Some(&(last_peer_idx, last_peer_link)) = peers.last() {
                        let mut effective_mask = None;
                        let Some(rendered) = render_new_modifier_call(
                            mod_schema,
                            schemas,
                            tail,
                            property_schema,
                            effective_write,
                            &mut effective_mask,
                        )?
                        else {
                            return Ok(PreparedSourceEdit {
                                plan: EditPlan::default().with_expected_generation(source_generation),
                                changed: false,
                                effective_channel_mask: effective_mask,
                                postcondition: None,
                                pending_item_mutation: None,
                            });
                        };
                        let mut patches = Vec::with_capacity(peers.len());
                        let mut touched_indices = Vec::with_capacity(peers.len());
                        for &(earlier_idx, earlier_link) in &peers[..peers.len() - 1] {
                            let dr = compute_fluent_link_removal_range(
                                source,
                                &tree.tokens,
                                earlier_link,
                            );
                            patches.push(SourcePatch::replace(dr, ""));
                            touched_indices.push(earlier_idx);
                        }
                        let replace_range =
                            last_peer_link.dot_span.start..last_peer_link.call.call_span.end;
                        patches.push(SourcePatch::replace(replace_range, rendered));
                        touched_indices.push(last_peer_idx);
                        let mut plan =
                            EditPlan::new(patches).with_expected_generation(source_generation);
                        for sp in collect_chain_protected_spans_excluding_links(
                            chain,
                            &touched_indices,
                            &plan.patches,
                        ) {
                            plan = plan.protect_span(source, sp).map_err(SessionError::EditPlan)?;
                        }
                        let postcondition = build_modifier_binding_postcondition(
                            chain.full_span.start,
                            method,
                            0,
                            &mod_schema.overloads,
                        );
                        return Ok(PreparedSourceEdit {
                            plan,
                            changed: true,
                            effective_channel_mask: effective_mask,
                            postcondition: Some(postcondition),
                            pending_item_mutation: None,
                        });
                    }
                }

                // Lazy modifier insertion into the chain!
                let mut effective_mask = None;
                let Some(rendered_call) = render_new_modifier_call(
                    mod_schema,
                    schemas,
                    tail,
                    property_schema,
                    effective_write,
                    &mut effective_mask,
                )?
                else {
                    return Ok(PreparedSourceEdit {
                        plan: EditPlan::default().with_expected_generation(source_generation),
                        changed: false,
                        effective_channel_mask: effective_mask,
                        postcondition: None,
                        pending_item_mutation: None,
                    });
                };
                let (insert_at, prefix) =
                    choose_modifier_insertion_point(source, chain, inv_schema, mod_schema);
                let extra_protected = collect_all_chain_call_spans_for_insertion(chain, insert_at);
                let mut plan = EditPlan::new(vec![SourcePatch::insert(
                    insert_at,
                    format!("{prefix}{rendered_call}"),
                )])
                .with_expected_generation(source_generation);
                for sp in extra_protected {
                    plan = plan.protect_span(source, sp).map_err(SessionError::EditPlan)?;
                }
                let existing_count = chain
                    .modifiers
                    .iter()
                    .filter(|m| m.method_name == *method)
                    .count();
                let pending_item_mutation = matches!(
                    mod_schema.cardinality,
                    FluentCardinality::OrderedList | FluentCardinality::Sequential
                )
                .then(|| PendingItemMutation::Insert {
                    doc: address.document.clone(),
                    target: address.target.clone(),
                    key: method.clone(),
                    initial_len: existing_count,
                    index: existing_count,
                });
                let postcondition = build_modifier_binding_postcondition(
                    chain.full_span.start,
                    method,
                    existing_count,
                    &mod_schema.overloads,
                );
                Ok(PreparedSourceEdit {
                    plan,
                    changed: true,
                    effective_channel_mask: effective_mask,
                    postcondition: Some(postcondition),
                    pending_item_mutation,
                })
            }
            PathSegment::ExclusiveGroup(group_name) => {
                let selected_method = match write {
                    LeafWrite::SetLiteral(PropertyLiteral::Enum { variant, .. })
                    | LeafWrite::SelectVariant { variant, .. } => {
                        variant.trim_start_matches('.').to_owned()
                    }
                    LeafWrite::SetLiteral(PropertyLiteral::String(s)) => {
                        s.trim_start_matches('.').to_owned()
                    }
                    _ => {
                        return Err(SessionError::InvalidWrite(format!(
                            "unsupported write `{write:?}` for ExclusiveGroup `{group_name}`"
                        )));
                    }
                };

                // Selecting `"none"` / `"__default__"` / `""` removes ALL peer modifiers in the group.
                if matches!(selected_method.as_str(), "" | "none" | "__default__") {
                    return plan_remove_exclusive_group_peers(
                        source,
                        source_generation,
                        tree,
                        chain,
                        inv_schema,
                        group_name,
                    );
                }

                plan_select_exclusive_group_member(
                    source,
                    source_generation,
                    tree,
                    chain,
                    inv_schema,
                    schemas,
                    group_name,
                    &selected_method,
                )
            }
            PathSegment::ModifierOccurrence {
                method,
                occurrence,
                stable_id,
            } => {
                let mod_schema = inv_schema.fluent_modifier(method).ok_or_else(|| {
                    SessionError::SchemaError(format!(
                        "unknown fluent modifier `.{method}` on `{}`",
                        inv_schema.callable
                    ))
                })?;

                let matching: Vec<(usize, &FluentLinkView<'_>)> = chain
                    .modifiers
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.method_name == *method)
                    .collect();

                verify_occurrence_item_identity(
                    item_tracker,
                    &address.document,
                    &address.target,
                    method,
                    matching.len(),
                    *occurrence,
                    *stable_id,
                    anchor.and_then(|a| a.stable_item_id),
                )?;

                let &(link_idx, link) = matching.get(*occurrence).ok_or_else(|| {
                    SessionError::TargetNotFound(format!(
                        "`.{method}` occurrence {occurrence} out of bounds (count {})",
                        matching.len()
                    ))
                })?;

                if mod_schema.overloads.iter().all(|ov| ov.projections.is_empty())
                    && tail.is_empty()
                {
                    return match write {
                        LeafWrite::SetLiteral(PropertyLiteral::Bool(true)) => {
                            Ok(PreparedSourceEdit::unchanged(
                                EditPlan::default().with_expected_generation(source_generation),
                            ))
                        }
                        LeafWrite::SetLiteral(PropertyLiteral::Bool(false)) => {
                            let del_range =
                                compute_fluent_link_removal_range(source, &tree.tokens, link);
                            let extra_protected = collect_chain_protected_spans_for_deleted_link(
                                chain, link_idx, &del_range,
                            );
                            let mut plan =
                                EditPlan::new(vec![SourcePatch::replace(del_range, "")])
                                    .with_expected_generation(source_generation);
                            for sp in extra_protected {
                                plan = plan
                                    .protect_span(source, sp)
                                    .map_err(SessionError::EditPlan)?;
                            }
                            Ok(PreparedSourceEdit {
                                plan,
                                changed: true,
                                effective_channel_mask: None,
                                postcondition: None,
                                pending_item_mutation: Some(PendingItemMutation::Remove {
                                    doc: address.document.clone(),
                                    target: address.target.clone(),
                                    key: method.clone(),
                                    initial_len: matching.len(),
                                    index: *occurrence,
                                }),
                            })
                        }
                        other => Err(SessionError::InvalidWrite(format!(
                            "unsupported write `{other:?}` on zero-argument occurrence `.{method}()`"
                        ))),
                    };
                }

                let extra_protected = collect_chain_protected_spans_excluding_link(chain, link_idx);
                let prop_id = resolve_modifier_prop_id(mod_schema, tail);
                let sub_tail = strip_leading_modifier_prop(mod_schema, tail);
                plan_call_projected_write(
                    source,
                    source_generation,
                    tree,
                    chain.full_span.start,
                    Some((method.as_str(), *occurrence)),
                    &link.call,
                    &mod_schema.overloads,
                    schemas,
                    &prop_id,
                    sub_tail,
                    property_schema,
                    write,
                    &extra_protected,
                )
            }
            other => Err(SessionError::InvalidWrite(format!(
                "unsupported leading HKS path segment `{other:?}`"
            ))),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_chain_revert(
        &self,
        source: &str,
        source_generation: u64,
        tree: &SyntaxTree,
        chain: &FluentChainView<'_>,
        inv_schema: &InvocationSchema,
        schemas: &[PluginSchemaBundle],
        address: &PropertyAddress,
        property_schema: &PropertySchema,
        anchor: Option<&EditAnchor>,
        item_tracker: &mut StableItemTracker,
    ) -> Result<PreparedSourceEdit, SessionError> {
        let segments = address.path.segments();
        let Some((head, tail)) = segments.split_first() else {
            return Err(SessionError::InvalidWrite(
                "PropertyPath must not be empty".into(),
            ));
        };

        match head {
            PathSegment::RootProp(prop_id) => {
                let extra_protected = collect_chain_protected_spans_excluding_root(chain);
                plan_call_projected_revert(
                    source,
                    source_generation,
                    tree,
                    chain.full_span.start,
                    None,
                    &chain.root,
                    &inv_schema.overloads,
                    schemas,
                    prop_id,
                    tail,
                    property_schema,
                    &extra_protected,
                )
            }
            PathSegment::Field(_) => {
                let (variant, bound, rec_proj, _) =
                    find_unique_record_expand_on_call(&chain.root, &inv_schema.overloads)
                        .ok_or_else(|| {
                            SessionError::SchemaError(format!(
                                "callable `{}` has no RecordExpand parameter",
                                inv_schema.callable
                            ))
                        })?;
                let ArgProjection::RecordExpand { param, schema } = &rec_proj.projection else {
                    return Err(SessionError::SchemaError(
                        "expected RecordExpand projection".into(),
                    ));
                };
                let mut extra_protected = collect_chain_protected_spans_excluding_root(chain);
                if let Some(tb) = chain.root.trailing_block {
                    extra_protected.push(tb.span.range());
                }
                plan_record_expand_revert(
                    source,
                    source_generation,
                    tree,
                    chain.full_span.start,
                    None,
                    &chain.root,
                    &inv_schema.overloads,
                    variant,
                    &bound,
                    *param,
                    schema,
                    schemas,
                    segments,
                    &extra_protected,
                )
            }
            PathSegment::Modifier(method) => {
                let mod_schema = inv_schema.fluent_modifier(method).ok_or_else(|| {
                    SessionError::SchemaError(format!(
                        "unknown fluent modifier `.{method}` on `{}`",
                        inv_schema.callable
                    ))
                })?;
                let Some((link_idx, link)) = chain
                    .modifiers
                    .iter()
                    .enumerate()
                    .rfind(|(_, m)| m.method_name == *method)
                else {
                    return Ok(PreparedSourceEdit::unchanged(
                        EditPlan::default().with_expected_generation(source_generation),
                    ));
                };

                // If `tail` points to an omittable sub-parameter or nested record field inside the
                // modifier (e.g. `brightness` in `.colorGrade(...)`), revert that sub-property;
                // otherwise remove the entire `.modifier(...)` link!
                if !tail.is_empty() {
                    let prop_id = resolve_modifier_prop_id(mod_schema, tail);
                    let sub_tail = strip_leading_modifier_prop(mod_schema, tail);
                    let extra_protected =
                        collect_chain_protected_spans_excluding_link(chain, link_idx);
                    return plan_call_projected_revert(
                        source,
                        source_generation,
                        tree,
                        chain.full_span.start,
                        Some((
                            method.as_str(),
                            count_occurrence_up_to(chain, method, link_idx),
                        )),
                        &link.call,
                        &mod_schema.overloads,
                        schemas,
                        &prop_id,
                        sub_tail,
                        property_schema,
                        &extra_protected,
                    );
                }

                let del_range = compute_fluent_link_removal_range(source, &tree.tokens, link);
                let extra_protected =
                    collect_chain_protected_spans_for_deleted_link(chain, link_idx, &del_range);
                let mut plan = EditPlan::new(vec![SourcePatch::replace(del_range, "")])
                    .with_expected_generation(source_generation);
                for sp in extra_protected {
                    plan = plan.protect_span(source, sp).map_err(SessionError::EditPlan)?;
                }
                let pending_item_mutation =
                    (mod_schema.cardinality == FluentCardinality::OrderedList).then(|| {
                        let total = chain
                            .modifiers
                            .iter()
                            .filter(|m| m.method_name == *method)
                            .count();
                        let occ = count_occurrence_up_to(chain, method, link_idx);
                        PendingItemMutation::Remove {
                            doc: address.document.clone(),
                            target: address.target.clone(),
                            key: method.clone(),
                            initial_len: total,
                            index: occ,
                        }
                    });
                Ok(PreparedSourceEdit {
                    plan,
                    changed: true,
                    effective_channel_mask: None,
                    postcondition: None,
                    pending_item_mutation,
                })
            }
            PathSegment::ExclusiveGroup(group_name) => plan_remove_exclusive_group_peers(
                source,
                source_generation,
                tree,
                chain,
                inv_schema,
                group_name,
            ),
            PathSegment::ModifierOccurrence {
                method,
                occurrence,
                stable_id,
            } => {
                let mod_schema = inv_schema.fluent_modifier(method).ok_or_else(|| {
                    SessionError::SchemaError(format!(
                        "unknown fluent modifier `.{method}` on `{}`",
                        inv_schema.callable
                    ))
                })?;
                let matching: Vec<(usize, &FluentLinkView<'_>)> = chain
                    .modifiers
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.method_name == *method)
                    .collect();

                verify_occurrence_item_identity(
                    item_tracker,
                    &address.document,
                    &address.target,
                    method,
                    matching.len(),
                    *occurrence,
                    *stable_id,
                    anchor.and_then(|a| a.stable_item_id),
                )?;

                let Some(&(link_idx, link)) = matching.get(*occurrence) else {
                    return Ok(PreparedSourceEdit::unchanged(
                        EditPlan::default().with_expected_generation(source_generation),
                    ));
                };

                if !tail.is_empty() {
                    let prop_id = resolve_modifier_prop_id(mod_schema, tail);
                    let sub_tail = strip_leading_modifier_prop(mod_schema, tail);
                    let extra_protected =
                        collect_chain_protected_spans_excluding_link(chain, link_idx);
                    return plan_call_projected_revert(
                        source,
                        source_generation,
                        tree,
                        chain.full_span.start,
                        Some((method.as_str(), *occurrence)),
                        &link.call,
                        &mod_schema.overloads,
                        schemas,
                        &prop_id,
                        sub_tail,
                        property_schema,
                        &extra_protected,
                    );
                }

                let del_range = compute_fluent_link_removal_range(source, &tree.tokens, link);
                let extra_protected =
                    collect_chain_protected_spans_for_deleted_link(chain, link_idx, &del_range);
                let mut plan = EditPlan::new(vec![SourcePatch::replace(del_range, "")])
                    .with_expected_generation(source_generation);
                for sp in extra_protected {
                    plan = plan.protect_span(source, sp).map_err(SessionError::EditPlan)?;
                }
                let pending = PendingItemMutation::Remove {
                    doc: address.document.clone(),
                    target: address.target.clone(),
                    key: method.clone(),
                    initial_len: matching.len(),
                    index: *occurrence,
                };
                Ok(PreparedSourceEdit {
                    plan,
                    changed: true,
                    effective_channel_mask: None,
                    postcondition: None,
                    pending_item_mutation: Some(pending),
                })
            }
            other => Err(SessionError::InvalidWrite(format!(
                "unsupported leading HKS path segment `{other:?}`"
            ))),
        }
    }
}

// ============================================================================
// AST / CST Fluent Chain & Call View Decomposition (Story & UI Post-Block!)
// ============================================================================

#[derive(Clone, Copy, Debug)]
struct CallNodeView<'a> {
    call_span: Span,
    callee: &'a Expr,
    arguments: &'a [Argument],
    trailing_block: Option<&'a Block>,
    lparen_span: Option<Span>,
    rparen_span: Option<Span>,
}

#[derive(Clone, Debug)]
struct FluentLinkView<'a> {
    method_name: String,
    preceding_end: usize,
    dot_span: Span,
    call: CallNodeView<'a>,
}

#[derive(Clone, Debug)]
struct FluentChainView<'a> {
    full_span: Span,
    root: CallNodeView<'a>,
    modifiers: Vec<FluentLinkView<'a>>,
}

fn find_invocation_schema<'a>(
    schemas: &'a [PluginSchemaBundle],
    key: &CallableKey,
) -> Option<&'a InvocationSchema> {
    schemas.iter().find_map(|b| b.invocation(key))
}

fn find_struct_schema<'a>(
    schemas: &'a [PluginSchemaBundle],
    id: &StructSchemaRef,
) -> Option<&'a StructSchema> {
    schemas.iter().find_map(|b| b.struct_schema(id))
}

fn find_enum_schema<'a>(
    schemas: &'a [PluginSchemaBundle],
    id: &EnumSchemaRef,
) -> Option<&'a EnumSchema> {
    schemas.iter().find_map(|b| b.enum_schema(id))
}

fn locate_struct_literal_in_program<'a>(
    program: &'a Program,
    expr_range: (usize, usize),
) -> Option<&'a Expr> {
    let mut candidates = Vec::new();
    for stmt in &program.statements {
        collect_exprs_in_stmt(stmt, &mut candidates);
    }
    let struct_exprs: Vec<&'a Expr> = candidates
        .into_iter()
        .filter(|e| {
            matches!(
                e.kind,
                ExprKind::StructLiteral(_) | ExprKind::TypedStructLiteral { .. }
            )
        })
        .collect();
    struct_exprs
        .iter()
        .copied()
        .find(|e| (e.span.start, e.span.end) == expr_range)
        .or_else(|| {
            struct_exprs
                .iter()
                .copied()
                .find(|e| e.span.start == expr_range.0)
        })
        .or_else(|| {
            struct_exprs
                .iter()
                .copied()
                .find(|e| e.span.start >= expr_range.0 && e.span.end <= expr_range.1)
        })
}

fn locate_invocation_chain_in_program<'a>(
    program: &'a Program,
    tokens: &[SyntaxToken],
    callable: &CallableKey,
    expr_range: (usize, usize),
) -> Option<FluentChainView<'a>> {
    let mut all_exprs = Vec::new();
    for stmt in &program.statements {
        collect_exprs_in_stmt(stmt, &mut all_exprs);
    }

    // Collect every maximal fluent call chain whose root call matches `callable`!
    // Because `all_exprs` visits outer expressions before their `callee.object` children, skip any
    // call expression that is itself the `object` receiver of an enclosing fluent member call.
    let mut receiver_spans = BTreeSet::new();
    for expr in &all_exprs {
        if let ExprKind::Call { callee, .. } = &expr.kind
            && let ExprKind::Member { object, .. } = &callee.kind
            && matches!(object.kind, ExprKind::Call { .. })
        {
            receiver_spans.insert((object.span.start, object.span.end));
        }
    }

    let mut chains = Vec::new();
    for expr in all_exprs {
        if !matches!(expr.kind, ExprKind::Call { .. }) {
            continue;
        }
        if receiver_spans.contains(&(expr.span.start, expr.span.end)) {
            continue;
        }
        if let Some(chain) = decompose_fluent_chain(expr, tokens, callable) {
            chains.push(chain);
        }
    }

    // Priority 1: exact `(start, end)` match on the full chain or root call.
    if let Some(exact) = chains.iter().find(|c| {
        (c.full_span.start, c.full_span.end) == expr_range
            || (c.root.call_span.start, c.root.call_span.end) == expr_range
    }) {
        return Some(exact.clone());
    }
    // Priority 2: exact `start` offset match (stable across tail argument/modifier growth & shrink!).
    if let Some(by_start) = chains.iter().find(|c| c.full_span.start == expr_range.0) {
        return Some(by_start.clone());
    }
    // Priority 3: contained inside `expr_range` (e.g. when `expr_range` spans an enclosing `let x = ...` statement or `0..src.len()`).
    if let Some(contained) = chains
        .iter()
        .find(|c| c.full_span.start >= expr_range.0 && c.full_span.end <= expr_range.1)
    {
        return Some(contained.clone());
    }
    // Priority 4: unique matching callable when `expr_range == (0, 0)`.
    if expr_range == (0, 0) && chains.len() == 1 {
        return chains.into_iter().next();
    }
    None
}

fn decompose_fluent_chain<'a>(
    outer_expr: &'a Expr,
    tokens: &[SyntaxToken],
    expected_callable: &CallableKey,
) -> Option<FluentChainView<'a>> {
    // Walk inward from `outer_expr` along `Call { callee: Member { object: <inner Call>, name } }`
    // until reaching the root `Call` (which may have `trailing_block: Some(...)`, e.g. `button(idx) { text(lbl) }`)!
    let mut rev_links: Vec<(&'a Expr, &'a Expr, &'a str, &'a Expr, &'a [Argument], Option<&'a Block>)> =
        Vec::new();
    let mut cursor = outer_expr;

    loop {
        let ExprKind::Call {
            callee,
            arguments,
            trailing_block,
            ..
        } = &cursor.kind
        else {
            return None;
        };

        if let ExprKind::Member { object, name } = &callee.kind
            && matches!(object.kind, ExprKind::Call { .. })
            && !root_callee_matches(cursor, expected_callable)
        {
            rev_links.push((
                cursor,
                object.as_ref(),
                name.as_str(),
                callee.as_ref(),
                arguments.as_slice(),
                trailing_block.as_ref(),
            ));
            cursor = object.as_ref();
            continue;
        }

        // `cursor` is the root call! Verify it matches `expected_callable`.
        if !root_callee_matches(cursor, expected_callable) {
            return None;
        }

        let root_view = build_call_node_view(cursor, callee, arguments, trailing_block.as_ref(), tokens);
        let mut modifiers = Vec::with_capacity(rev_links.len());
        for (link_expr, prev_expr, method_name, link_callee, link_args, link_tb) in
            rev_links.into_iter().rev()
        {
            let preceding_end = prev_expr.span.end;
            let callee_end = link_callee.span.end;
            let dot_span = tokens
                .iter()
                .find(|t| {
                    t.kind == TokenKind::Dot
                        && t.span.start >= preceding_end
                        && t.span.end <= callee_end
                })
                .map(|t| t.span)
                .unwrap_or(Span::new_with_end(preceding_end, preceding_end));
            let call_view =
                build_call_node_view(link_expr, link_callee, link_args, link_tb, tokens);
            modifiers.push(FluentLinkView {
                method_name: method_name.to_owned(),
                preceding_end,
                dot_span,
                call: call_view,
            });
        }

        return Some(FluentChainView {
            full_span: outer_expr.span,
            root: root_view,
            modifiers,
        });
    }
}

fn root_callee_matches(call_expr: &Expr, expected: &CallableKey) -> bool {
    let ExprKind::Call { callee, .. } = &call_expr.kind else {
        return false;
    };
    match &callee.kind {
        ExprKind::Ident(name) => {
            expected.module.is_none()
                && expected.receiver_type.is_none()
                && expected.public_name == *name
        }
        ExprKind::Member { object, name } => {
            if expected.public_name != *name {
                return false;
            }
            let obj_path = flatten_member_ident_path(object);
            match (&expected.module, &expected.receiver_type, obj_path.as_deref()) {
                (Some(m), None, Some(p)) => module_qualifier_matches(m, p),
                (None, Some(r), Some(p)) => r == p,
                (Some(m), Some(r), Some(p)) => p == format!("{m}.{r}") || p == r.as_str(),
                _ => false,
            }
        }
        _ => false,
    }
}

fn module_qualifier_matches(expected_module: &str, actual_path: &str) -> bool {
    fn strip_anchor(s: &str) -> &str {
        s.strip_prefix("@root.")
            .or_else(|| s.strip_prefix("@super."))
            .or_else(|| s.strip_prefix('@'))
            .unwrap_or(s)
    }
    if expected_module == actual_path {
        return true;
    }
    let exp = strip_anchor(expected_module);
    let act = strip_anchor(actual_path);
    if exp == act {
        return true;
    }
    // Support relative/short `@mod.fn(...)` or `mod.fn(...)` matching canonical `scripts.mod`.
    if actual_path.starts_with('@')
        && (exp.ends_with(&format!(".{act}")) || act.ends_with(&format!(".{exp}")))
    {
        return true;
    }
    false
}

fn flatten_member_ident_path(expr: &Expr) -> Option<String> {
    use hiraku_script::ast::ModuleAnchor;
    match &expr.kind {
        ExprKind::Ident(name) => Some(name.clone()),
        ExprKind::ModuleRef { anchor, name } => Some(match anchor {
            ModuleAnchor::Local => format!("@{}", name.as_deref()?),
            ModuleAnchor::Root => match name.as_deref() {
                Some(n) => format!("@root.{n}"),
                None => "@root".to_owned(),
            },
            ModuleAnchor::Super => match name.as_deref() {
                Some(n) => format!("@super.{n}"),
                None => "@super".to_owned(),
            },
        }),
        ExprKind::Member { object, name } => {
            let prefix = flatten_member_ident_path(object)?;
            Some(format!("{prefix}.{name}"))
        }
        _ => None,
    }
}

fn build_call_node_view<'a>(
    call_expr: &'a Expr,
    callee: &'a Expr,
    arguments: &'a [Argument],
    trailing_block: Option<&'a Block>,
    tokens: &[SyntaxToken],
) -> CallNodeView<'a> {
    // Parenthesized argument list lives between `callee.span.end` and either
    // `trailing_block.span.start` or `call_expr.span.end`.
    let paren_region_end = trailing_block
        .map(|b| b.span.start)
        .unwrap_or(call_expr.span.end);
    let lparen_span = tokens
        .iter()
        .find(|t| {
            t.kind == TokenKind::OpenParen
                && t.span.start >= callee.span.end
                && t.span.end <= paren_region_end
        })
        .map(|t| t.span);
    let rparen_span = if lparen_span.is_some() {
        tokens
            .iter()
            .rfind(|t| {
                t.kind == TokenKind::CloseParen
                    && t.span.start >= callee.span.end
                    && t.span.end <= paren_region_end
            })
            .map(|t| t.span)
    } else {
        None
    };

    CallNodeView {
        call_span: call_expr.span,
        callee,
        arguments,
        trailing_block,
        lparen_span,
        rparen_span,
    }
}

fn collect_exprs_in_stmt<'a>(stmt: &'a Stmt, out: &mut Vec<&'a Expr>) {
    stmt.visit_expressions(|expr| collect_exprs_in_expr(expr, out));
    stmt.visit_blocks(|block, _| {
        for s in &block.statements {
            collect_exprs_in_stmt(s, out);
        }
    });
    if let Stmt::Extend { methods, .. } | Stmt::Protocol { methods, .. } = stmt {
        for m in methods {
            collect_exprs_in_stmt(m, out);
        }
    }
}

fn collect_exprs_in_expr<'a>(expr: &'a Expr, out: &mut Vec<&'a Expr>) {
    out.push(expr);
    expr.visit_operands(|operand| collect_exprs_in_expr(operand, out));
    match &expr.kind {
        ExprKind::Call {
            trailing_block: Some(block),
            ..
        }
        | ExprKind::Lambda { body: block, .. }
        | ExprKind::Block(block) => {
            for s in &block.statements {
                collect_exprs_in_stmt(s, out);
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
                collect_exprs_in_stmt(s, out);
            }
            if let Some(eb) = else_block {
                for s in &eb.statements {
                    collect_exprs_in_stmt(s, out);
                }
            }
        }
        ExprKind::When { arms, .. } => {
            for arm in arms {
                for s in &arm.body.statements {
                    collect_exprs_in_stmt(s, out);
                }
            }
        }
        _ => {}
    }
}

// ============================================================================
// Formal Call Binding (`bind_call_shape`) & Overload Selection
// ============================================================================

fn schema_omission_to_script(omission: &SchemaOmission) -> ScriptOmission {
    match omission {
        SchemaOmission::Required => ScriptOmission::Required,
        SchemaOmission::DefaultConst(lit) => {
            ScriptOmission::DefaultConst(property_literal_to_const_value(lit))
        }
        SchemaOmission::ImplicitNone => ScriptOmission::ImplicitNone,
        SchemaOmission::NativeOmission => ScriptOmission::NativeOmission,
    }
}

fn property_literal_to_const_value(lit: &PropertyLiteral) -> ConstValue {
    match lit {
        PropertyLiteral::Null => ConstValue::Null,
        PropertyLiteral::Bool(b) => ConstValue::Bool(*b),
        PropertyLiteral::Number(NumericLiteral::Int(v)) => ConstValue::Int(*v),
        PropertyLiteral::Number(NumericLiteral::UInt(v)) => ConstValue::UInt(*v),
        PropertyLiteral::Number(NumericLiteral::Float(v)) => {
            ConstValue::Float(AuthoringFloat::new(*v).unwrap_or(AuthoringFloat(0.0)))
        }
        PropertyLiteral::Number(NumericLiteral::DurationMs(ms)) => {
            let nanos = (ms * 1_000_000.0).round() as i64;
            ConstValue::Duration(ScriptDuration::from_nanos(nanos))
        }
        PropertyLiteral::String(s) => ConstValue::String(s.clone()),
        PropertyLiteral::Enum { variant, .. } => {
            ConstValue::EnumUnit(variant.trim_start_matches('.').to_owned())
        }
        PropertyLiteral::Vector(nums) => ConstValue::Tuple(
            nums.iter()
                .map(|n| property_literal_to_const_value(&PropertyLiteral::Number(*n)))
                .collect(),
        ),
        PropertyLiteral::List(items) => {
            ConstValue::Tuple(items.iter().map(property_literal_to_const_value).collect())
        }
        PropertyLiteral::Dimension(dim) => match dim {
            DimensionValue::Px(v) => {
                ConstValue::Float(AuthoringFloat::new(*v).unwrap_or(AuthoringFloat(0.0)))
            }
            DimensionValue::Fit => ConstValue::EnumUnit("fit".into()),
            DimensionValue::Fill => ConstValue::EnumUnit("fill".into()),
            DimensionValue::Pct(_) | DimensionValue::Vw(_) | DimensionValue::Vh(_) => {
                ConstValue::Unit
            }
        },
        PropertyLiteral::Record(_) => ConstValue::Unit,
    }
}

pub(crate) fn variant_to_call_shape(variant: &InvocationVariantSchema) -> CallShapeSignature {
    let params = variant
        .params
        .iter()
        .map(|p| CallParamSpec {
            label: Some(p.names.external_label.clone()),
            omission: schema_omission_to_script(&p.omission),
            accepts_trailing_callable: p.is_trailing_callable,
        })
        .collect();
    CallShapeSignature {
        params,
        is_variadic: false,
        variadic_accepts_callable: false,
        allow_labels: true,
    }
}

fn bind_best_overload<'a>(
    call: &CallNodeView<'_>,
    overloads: &'a [InvocationVariantSchema],
) -> Result<(&'a InvocationVariantSchema, BoundCall), String> {
    let (variant, bound, _) = bind_best_overload_with_ambiguity(call, overloads)?;
    Ok((variant, bound))
}

fn bind_best_overload_with_ambiguity<'a>(
    call: &CallNodeView<'_>,
    overloads: &'a [InvocationVariantSchema],
) -> Result<(&'a InvocationVariantSchema, BoundCall, bool), String> {
    let (paren_args, trailing) = split_call_arguments(call.arguments, call.trailing_block);
    let mut last_err = None;
    let mut candidates: Vec<(i32, &'a InvocationVariantSchema, BoundCall)> = Vec::new();

    for variant in overloads {
        let sig = variant_to_call_shape(variant);
        match hiraku_script::bind_call_shape(&sig, paren_args, trailing) {
            Ok(bound) => {
                let score = score_overload_match(variant, &bound, paren_args);
                candidates.push((score, variant, bound));
            }
            Err(err) => {
                last_err = Some(err.message());
            }
        }
    }

    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    let is_ambiguous = candidates.len() >= 2 && candidates[0].0 == candidates[1].0;
    if let Some((_, variant, bound)) = candidates.into_iter().next() {
        Ok((variant, bound, is_ambiguous))
    } else {
        Err(last_err.unwrap_or_else(|| "no overload declared on schema".into()))
    }
}

fn score_overload_match(
    variant: &InvocationVariantSchema,
    bound: &BoundCall,
    paren_args: &[Argument],
) -> i32 {
    let mut score = 0i32;
    for (param_decl, slot) in variant.params.iter().zip(&bound.slots) {
        if let BoundSlot::Explicit {
            source_arg_index, ..
        } = slot
            && let Some(arg) = paren_args.get(*source_arg_index)
        {
            if expr_matches_domain_hint(&arg.value, &param_decl.domain) {
                score += 10;
            } else if is_static_literal_expr(&arg.value) {
                score -= 5;
            } else {
                // Dynamic expression could have any return type.
                score += 2;
            }
        }
    }
    score
}

fn expr_matches_domain_hint(expr: &Expr, domain: &ValueDomain) -> bool {
    match (&expr.kind, domain) {
        (ExprKind::Bool(_), ValueDomain::Bool) => true,
        (ExprKind::Integer(_), ValueDomain::Int | ValueDomain::Float | ValueDomain::Dimension) => {
            true
        }
        (ExprKind::Number { .. }, ValueDomain::Float | ValueDomain::Dimension) => true,
        (ExprKind::Duration(_), ValueDomain::Float) => true,
        (
            ExprKind::UnaryMinus(inner),
            ValueDomain::Int | ValueDomain::Float | ValueDomain::Dimension,
        ) => expr_matches_domain_hint(inner, domain),
        (ExprKind::String { .. }, ValueDomain::String) => true,
        (ExprKind::Symbol(_), ValueDomain::Enum(_) | ValueDomain::Union { .. }) => true,
        (ExprKind::Symbol(sym), ValueDomain::Dimension)
            if matches!(sym.as_str(), "fit" | "fill") =>
        {
            true
        }
        (ExprKind::Member { object, name }, ValueDomain::Dimension)
            if matches!(&object.kind, ExprKind::Ident(ty) if ty == "Length")
                && matches!(name.as_str(), "fit" | "fill") =>
        {
            true
        }
        (ExprKind::Call { callee, .. }, ValueDomain::Enum(_) | ValueDomain::Union { .. })
            if matches!(callee.kind, ExprKind::Symbol(_)) =>
        {
            true
        }
        (ExprKind::Call { callee, .. }, ValueDomain::Dimension)
            if matches!(
                &callee.kind,
                ExprKind::Symbol(sym) if matches!(sym.as_str(), "px" | "pct" | "vw" | "vh")
            ) || matches!(
                &callee.kind,
                ExprKind::Member { object, name }
                    if matches!(&object.kind, ExprKind::Ident(ty) if ty == "Length")
                        && matches!(name.as_str(), "px" | "pct" | "vw" | "vh")
            ) =>
        {
            true
        }
        (
            ExprKind::StructLiteral(_) | ExprKind::TypedStructLiteral { .. },
            ValueDomain::Struct(_) | ValueDomain::Map { .. },
        ) => true,
        (ExprKind::Tuple(_) | ExprKind::List(_), ValueDomain::VecN { .. } | ValueDomain::List { .. } | ValueDomain::Color) => true,
        (ExprKind::Null, ValueDomain::Optional(_)) => true,
        (_, ValueDomain::Optional(inner)) => expr_matches_domain_hint(expr, &inner.domain),
        _ => false,
    }
}

fn find_unique_record_expand_on_call<'a>(
    call: &CallNodeView<'_>,
    overloads: &'a [InvocationVariantSchema],
) -> Option<(
    &'a InvocationVariantSchema,
    BoundCall,
    &'a ProjectedProperty,
    usize,
)> {
    let (variant, bound) = bind_best_overload(call, overloads).ok()?;
    let mut found = None;
    for (idx, proj) in variant.projections.iter().enumerate() {
        if matches!(proj.projection, ArgProjection::RecordExpand { .. }) {
            if found.is_some() {
                return None;
            }
            found = Some((variant, bound.clone(), proj, idx));
        }
    }
    found
}

// ============================================================================
// Reading HKS Projections (`Single`, `Composite`, `RecordExpand`, `Modifier`)
// ============================================================================

fn ov_params(mod_schema: Option<&FluentModifierSchema>) -> &[ParamDecl] {
    mod_schema
        .and_then(|ms| ms.overloads.first())
        .map_or(&[], |ov| ov.params.as_slice())
}

fn default_for_projection(
    params: &[ParamDecl],
    proj: &ProjectedProperty,
) -> Option<PropertyLiteral> {
    match &proj.projection {
        ArgProjection::Single { param } => params
            .get(param.index())
            .and_then(|p| p.omission.default_const().cloned()),
        ArgProjection::Composite { channels } => {
            let mut nums = Vec::with_capacity(channels.len());
            for ch in channels {
                let n = params
                    .get(ch.param.index())
                    .and_then(|p| p.omission.default_const())
                    .and_then(PropertyLiteral::as_number)?;
                nums.push(n);
            }
            Some(PropertyLiteral::Vector(nums))
        }
        ArgProjection::RecordExpand { .. } => None,
    }
}

fn omitted_modifier_snapshot(
    property_schema: &PropertySchema,
    effective_default: Option<PropertyLiteral>,
) -> PropertySnapshot {
    let modes = effective_expression_modes(&[], property_schema);
    let allow_driver = property_schema.meta.allow_driver || !modes.is_empty();
    let writable_channels = match &property_schema.domain {
        ValueDomain::VecN { dim, .. } => ChannelMask::first_n(usize::from(*dim)),
        ValueDomain::Color => match &property_schema.subtype {
            PropertySubType::ColorSrgb { alpha: false, .. }
            | PropertySubType::ColorLinear { alpha: false, .. } => ChannelMask::RGB,
            _ => ChannelMask::RGBA,
        },
        _ => ChannelMask::CH0,
    };
    PropertySnapshot {
        value: ReadValue::Omitted { effective_default },
        presence: Presence::Absent,
        override_state: OverrideState::DefaultImplicit,
        capabilities: PropertyCapabilities {
            can_write: true,
            can_revert: false,
            allow_driver,
            expression_modes: modes,
            preview: property_schema.meta.preview,
            writable_channels,
            read_only_reason: None,
        },
        diagnostics: Vec::new(),
        anchor: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn read_modifier_link_snapshot(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    link: &FluentLinkView<'_>,
    mod_schema: Option<&FluentModifierSchema>,
    schemas: &[PluginSchemaBundle],
    tail: &[PathSegment],
    property_schema: &PropertySchema,
    stable_item_id: Option<StableItemId>,
) -> PropertySnapshot {
    let Some(ms) = mod_schema else {
        return invalid_hks_snapshot(
            format!("no FluentModifierSchema registered for `.{}`", link.method_name),
            Some(link.call.call_span),
            property_schema,
        );
    };

    // Zero-parameter modifier (e.g. `.show()`, `.hide()`, `.await()`).
    if ms.overloads.iter().all(|ov| ov.projections.is_empty()) && tail.is_empty() {
        let sig = ms
            .overloads
            .first()
            .map(|ov| ov.signature.clone())
            .unwrap_or_else(|| SignatureKey::new(link.method_name.clone()));
        let mut anchor = EditAnchor::new(
            source_generation,
            sig,
            Span::new_with_end(link.dot_span.start, link.call.call_span.end),
        );
        if let Some(id) = stable_item_id {
            anchor = anchor.with_stable_item_id(id);
        }
        return PropertySnapshot {
            value: ReadValue::Literal {
                value: PropertyLiteral::Bool(true),
                raw_spelling: Some(
                    source[link.dot_span.start..link.call.call_span.end].to_owned(),
                ),
            },
            presence: Presence::Explicit,
            override_state: OverrideState::ExplicitOverride {
                revert: RevertSemantics::RemoveFluentModifier {
                    method: link.method_name.clone(),
                },
            },
            capabilities: PropertyCapabilities {
                can_write: true,
                can_revert: true,
                allow_driver: false,
                expression_modes: Vec::new(),
                preview: ms.preview,
                writable_channels: ChannelMask::CH0,
                read_only_reason: None,
            },
            diagnostics: Vec::new(),
            anchor: Some(anchor),
        };
    }

    let prop_id = resolve_modifier_prop_id(ms, tail);
    let sub_tail = strip_leading_modifier_prop(ms, tail);
    let whole_modifier_revert = tail.is_empty();
    let mod_method_for_revert = if tail.is_empty() {
        Some(link.method_name.as_str())
    } else {
        None
    };

    let mut snap = read_call_projected_property(
        source,
        source_generation,
        tree,
        &link.call,
        &ms.overloads,
        schemas,
        &prop_id,
        sub_tail,
        property_schema,
        whole_modifier_revert,
        mod_method_for_revert,
    );
    if let Some(id) = stable_item_id
        && let Some(anc) = &mut snap.anchor
    {
        anc.stable_item_id = Some(id);
    }
    snap
}

fn resolve_modifier_prop_id(ms: &FluentModifierSchema, tail: &[PathSegment]) -> String {
    if let Some(PathSegment::RootProp(id) | PathSegment::Field(id)) = tail.first()
        && ms
            .overloads
            .iter()
            .flat_map(|ov| &ov.projections)
            .any(|p| p.property.id == *id)
    {
        return id.clone();
    }
    ms.overloads
        .first()
        .and_then(|ov| ov.projections.first())
        .map(|p| p.property.id.clone())
        .unwrap_or_else(|| ms.method_name.clone())
}

fn strip_leading_modifier_prop<'a>(
    ms: &FluentModifierSchema,
    tail: &'a [PathSegment],
) -> &'a [PathSegment] {
    if let Some(PathSegment::RootProp(id) | PathSegment::Field(id)) = tail.first()
        && ms
            .overloads
            .iter()
            .flat_map(|ov| &ov.projections)
            .any(|p| p.property.id == *id)
    {
        return &tail[1..];
    }
    tail
}

#[allow(clippy::too_many_arguments)]
fn read_call_projected_property(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    call: &CallNodeView<'_>,
    overloads: &[InvocationVariantSchema],
    schemas: &[PluginSchemaBundle],
    prop_id: &str,
    tail: &[PathSegment],
    property_schema: &PropertySchema,
    revert_removes_whole_modifier: bool,
    modifier_method: Option<&str>,
) -> PropertySnapshot {
    let (variant, bound) = match bind_best_overload(call, overloads) {
        Ok(pair) => pair,
        Err(msg) => {
            return invalid_hks_snapshot(msg, Some(call.call_span), property_schema);
        }
    };
    let (paren_args, _) = split_call_arguments(call.arguments, call.trailing_block);

    let Some(projected) = variant
        .projections
        .iter()
        .find(|p| p.property.id == prop_id)
    else {
        return invalid_hks_snapshot(
            format!(
                "projected property `{prop_id}` not found on signature `{}`",
                variant.signature
            ),
            Some(call.call_span),
            property_schema,
        );
    };

    match &projected.projection {
        ArgProjection::Single { param } => {
            let Some(param_decl) = variant.params.get(param.index()) else {
                return invalid_hks_snapshot(
                    format!("formal parameter {:?} out of range", param),
                    Some(call.call_span),
                    property_schema,
                );
            };
            let slot = &bound.slots[param.index()];
            let modes = effective_expression_modes(&param_decl.expression_modes, property_schema);
            let allow_driver = property_schema.meta.allow_driver || !modes.is_empty();

            match slot {
                BoundSlot::Explicit {
                    source_arg_index,
                    value_span,
                    ..
                } => {
                    let arg = &paren_args[*source_arg_index];
                    // Nested record navigation on a `ValueDomain::Struct` `Single` parameter!
                    if !tail.is_empty() {
                        if let ValueDomain::Struct(sref) = &projected.property.domain
                            && matches!(
                                arg.value.kind,
                                ExprKind::StructLiteral(_) | ExprKind::TypedStructLiteral { .. }
                            )
                        {
                            let st = find_struct_schema(schemas, sref);
                            return read_record_path_in_hks(
                                source,
                                source_generation,
                                tree,
                                &arg.value,
                                st,
                                schemas,
                                tail,
                                property_schema,
                                variant.signature.clone(),
                            );
                        }
                        if let [PathSegment::VariantPayload { variant: v_name, prop }] = tail {
                            return read_variant_payload_in_expr(
                                source,
                                source_generation,
                                &arg.value,
                                &projected.property,
                                schemas,
                                v_name,
                                prop,
                                property_schema,
                                variant.signature.clone(),
                            );
                        }
                    }

                    let raw_text = value_span.str_slice(source).to_owned();
                    let read_value = decode_hks_expr_to_read_value(
                        source,
                        &arg.value,
                        property_schema,
                        schemas,
                        &modes,
                    );
                    let override_state = if revert_removes_whole_modifier
                        && let Some(m) = modifier_method
                    {
                        OverrideState::ExplicitOverride {
                            revert: RevertSemantics::RemoveFluentModifier {
                                method: m.to_owned(),
                            },
                        }
                    } else if param_decl.omission.is_omittable() {
                        OverrideState::ExplicitOverride {
                            revert: RevertSemantics::OmitCallArgument { param: *param },
                        }
                    } else {
                        OverrideState::RequiredValue {
                            reset_default: property_schema.meta.suggested_value.clone(),
                        }
                    };
                    let can_revert =
                        matches!(override_state, OverrideState::ExplicitOverride { .. });
                    let writable_channels = if read_value.is_driven() {
                        ChannelMask::NONE
                    } else {
                        ChannelMask::CH0
                    };
                    let _ = raw_text;

                    PropertySnapshot {
                        value: read_value,
                        presence: Presence::Explicit,
                        override_state,
                        capabilities: PropertyCapabilities {
                            can_write: true,
                            can_revert,
                            allow_driver,
                            expression_modes: modes,
                            preview: property_schema.meta.preview,
                            writable_channels,
                            read_only_reason: None,
                        },
                        diagnostics: Vec::new(),
                        anchor: Some(EditAnchor::new(
                            source_generation,
                            variant.signature.clone(),
                            *value_span,
                        )),
                    }
                }
                BoundSlot::Defaulted { .. }
                | BoundSlot::ImplicitNone
                | BoundSlot::OmittedNative => {
                    let effective_default = param_decl
                        .omission
                        .default_const()
                        .cloned()
                        .or_else(|| {
                            matches!(param_decl.omission, SchemaOmission::ImplicitNone)
                                .then_some(PropertyLiteral::Null)
                        });
                    PropertySnapshot {
                        value: ReadValue::Omitted { effective_default },
                        presence: Presence::Absent,
                        override_state: OverrideState::DefaultImplicit,
                        capabilities: PropertyCapabilities {
                            can_write: true,
                            can_revert: false,
                            allow_driver,
                            expression_modes: modes,
                            preview: property_schema.meta.preview,
                            writable_channels: ChannelMask::CH0,
                            read_only_reason: None,
                        },
                        diagnostics: Vec::new(),
                        anchor: Some(EditAnchor::new(
                            source_generation,
                            variant.signature.clone(),
                            call.call_span,
                        )),
                    }
                }
                BoundSlot::TrailingCallable { span, .. } => invalid_hks_snapshot(
                    "trailing callable body cannot be read as a scalar property".into(),
                    Some(*span),
                    property_schema,
                ),
            }
        }
        ArgProjection::Composite { channels } => {
            let mut ch_reads = Vec::with_capacity(channels.len());
            let mut writable_mask = ChannelMask::NONE;
            let mut any_explicit = false;
            let mut all_modes = Vec::new();

            for (ch_idx, ch_proj) in channels.iter().enumerate() {
                let Some(param_decl) = variant.params.get(ch_proj.param.index()) else {
                    continue;
                };
                for m in &param_decl.expression_modes {
                    if !all_modes.contains(m) {
                        all_modes.push(*m);
                    }
                }
                let slot = &bound.slots[ch_proj.param.index()];
                match slot {
                    BoundSlot::Explicit {
                        source_arg_index,
                        value_span,
                        ..
                    } => {
                        any_explicit = true;
                        let arg = &paren_args[*source_arg_index];
                        let raw_spelling = value_span.str_slice(source).to_owned();
                        if let Some(num) = eval_static_numeric_expr(&arg.value) {
                            ch_reads.push(ChannelRead::Literal {
                                value: num,
                                raw_spelling,
                            });
                            if let Ok(c) = u8::try_from(ch_idx) {
                                writable_mask.insert(c);
                            }
                        } else {
                            let mode = classify_driver_mode(&arg.value, &param_decl.expression_modes);
                            ch_reads.push(ChannelRead::Driven {
                                expr_source: raw_spelling,
                                mode,
                            });
                        }
                    }
                    BoundSlot::Defaulted { .. }
                    | BoundSlot::ImplicitNone
                    | BoundSlot::OmittedNative => {
                        let def = param_decl
                            .omission
                            .default_const()
                            .and_then(PropertyLiteral::as_number)
                            .or(Some(NumericLiteral::Float(ch_proj.suggested_seed)));
                        ch_reads.push(ChannelRead::Omitted { default: def });
                        if let Ok(c) = u8::try_from(ch_idx) {
                            writable_mask.insert(c);
                        }
                    }
                    BoundSlot::TrailingCallable { .. } => {
                        ch_reads.push(ChannelRead::Invalid {
                            raw_text: String::new(),
                        });
                    }
                }
            }

            // Individual channel sub-addressing (`PathSegment::Channel(c)`).
            if let [PathSegment::Channel(c)] = tail
                && let Some(single) = ch_reads.get(usize::from(*c))
            {
                let val = match single {
                    ChannelRead::Literal {
                        value,
                        raw_spelling,
                    } => ReadValue::Literal {
                        value: PropertyLiteral::Number(*value),
                        raw_spelling: Some(raw_spelling.clone()),
                    },
                    ChannelRead::Driven { expr_source, mode } => ReadValue::Driven {
                        expr_source: expr_source.clone(),
                        mode: *mode,
                        inferred_type_ok: true,
                    },
                    ChannelRead::Omitted { default } => ReadValue::Omitted {
                        effective_default: default.map(PropertyLiteral::Number),
                    },
                    ChannelRead::Mixed => ReadValue::Mixed,
                    ChannelRead::Invalid { raw_text } => ReadValue::Invalid {
                        raw_text: raw_text.clone(),
                        message: "invalid composite channel".into(),
                    },
                };
                return PropertySnapshot {
                    value: val,
                    presence: if any_explicit {
                        Presence::Explicit
                    } else {
                        Presence::Absent
                    },
                    override_state: OverrideState::RequiredValue {
                        reset_default: None,
                    },
                    capabilities: PropertyCapabilities {
                        can_write: !single.is_driven(),
                        can_revert: false,
                        allow_driver: property_schema.meta.allow_driver || !all_modes.is_empty(),
                        expression_modes: effective_expression_modes(&all_modes, property_schema),
                        preview: property_schema.meta.preview,
                        writable_channels: if single.is_driven() {
                            ChannelMask::NONE
                        } else {
                            ChannelMask::CH0
                        },
                        read_only_reason: None,
                    },
                    diagnostics: Vec::new(),
                    anchor: Some(EditAnchor::new(
                        source_generation,
                        variant.signature.clone(),
                        call.call_span,
                    )),
                };
            }

            let modes = effective_expression_modes(&all_modes, property_schema);
            let allow_driver = property_schema.meta.allow_driver || !modes.is_empty();
            let all_omittable = channels.iter().all(|ch| {
                variant
                    .params
                    .get(ch.param.index())
                    .is_some_and(|p| p.omission.is_omittable())
            });
            let override_state = if !any_explicit {
                OverrideState::DefaultImplicit
            } else if let Some(m) = modifier_method {
                OverrideState::ExplicitOverride {
                    revert: RevertSemantics::RemoveFluentModifier {
                        method: m.to_owned(),
                    },
                }
            } else if all_omittable && let Some(first_ch) = channels.first() {
                OverrideState::ExplicitOverride {
                    revert: RevertSemantics::OmitCallArgument {
                        param: first_ch.param,
                    },
                }
            } else {
                OverrideState::RequiredValue {
                    reset_default: property_schema.meta.suggested_value.clone(),
                }
            };
            let can_revert = matches!(override_state, OverrideState::ExplicitOverride { .. });

            PropertySnapshot {
                value: ReadValue::Composite { channels: ch_reads },
                presence: if any_explicit {
                    Presence::Explicit
                } else {
                    Presence::Absent
                },
                override_state,
                capabilities: PropertyCapabilities {
                    can_write: true,
                    can_revert,
                    allow_driver,
                    expression_modes: modes,
                    preview: property_schema.meta.preview,
                    writable_channels: writable_mask,
                    read_only_reason: None,
                },
                diagnostics: Vec::new(),
                anchor: Some(EditAnchor::new(
                    source_generation,
                    variant.signature.clone(),
                    call.call_span,
                )),
            }
        }
        ArgProjection::RecordExpand { param, schema } => read_record_expand_slot(
            source,
            source_generation,
            tree,
            call,
            variant,
            &bound,
            *param,
            schema,
            schemas,
            tail,
            property_schema,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn read_record_expand_slot(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    call: &CallNodeView<'_>,
    variant: &InvocationVariantSchema,
    bound: &BoundCall,
    param: ParamId,
    schema_ref: &StructSchemaRef,
    schemas: &[PluginSchemaBundle],
    tail: &[PathSegment],
    property_schema: &PropertySchema,
) -> PropertySnapshot {
    let root_struct = find_struct_schema(schemas, schema_ref);
    let (paren_args, _) = split_call_arguments(call.arguments, call.trailing_block);
    match &bound.slots[param.index()] {
        BoundSlot::Explicit {
            source_arg_index,
            value_span,
            ..
        } => {
            let arg = &paren_args[*source_arg_index];
            if matches!(
                arg.value.kind,
                ExprKind::StructLiteral(_) | ExprKind::TypedStructLiteral { .. }
            ) {
                if tail.is_empty() {
                    let modes = effective_expression_modes(&[], property_schema);
                    let lit = decode_static_literal_expr(&arg.value, property_schema, schemas);
                    let is_req = variant
                        .params
                        .get(param.index())
                        .is_none_or(|p| !p.omission.is_omittable());
                    return PropertySnapshot {
                        value: match lit {
                            Some(v) => ReadValue::Literal {
                                value: v,
                                raw_spelling: Some(value_span.str_slice(source).to_owned()),
                            },
                            None => ReadValue::Driven {
                                expr_source: value_span.str_slice(source).to_owned(),
                                mode: ExpressionMode::Immediate,
                                inferred_type_ok: true,
                            },
                        },
                        presence: Presence::Explicit,
                        override_state: if is_req {
                            OverrideState::RequiredValue {
                                reset_default: None,
                            }
                        } else {
                            OverrideState::ExplicitOverride {
                                revert: RevertSemantics::OmitCallArgument { param },
                            }
                        },
                        capabilities: PropertyCapabilities {
                            can_write: true,
                            can_revert: !is_req,
                            allow_driver: !modes.is_empty(),
                            expression_modes: modes,
                            preview: property_schema.meta.preview,
                            writable_channels: ChannelMask::CH0,
                            read_only_reason: None,
                        },
                        diagnostics: Vec::new(),
                        anchor: Some(EditAnchor::new(
                            source_generation,
                            variant.signature.clone(),
                            *value_span,
                        )),
                    };
                }
                read_record_path_in_hks(
                    source,
                    source_generation,
                    tree,
                    &arg.value,
                    root_struct,
                    schemas,
                    tail,
                    property_schema,
                    variant.signature.clone(),
                )
            } else {
                // Whole record argument is driven by a variable/call (e.g. `story.withInput(myPatch)`).
                PropertySnapshot {
                    value: ReadValue::Driven {
                        expr_source: value_span.str_slice(source).to_owned(),
                        mode: ExpressionMode::Immediate,
                        inferred_type_ok: true,
                    },
                    presence: Presence::Explicit,
                    override_state: OverrideState::RequiredValue {
                        reset_default: None,
                    },
                    capabilities: PropertyCapabilities {
                        can_write: tail.is_empty(),
                        can_revert: false,
                        allow_driver: true,
                        expression_modes: vec![ExpressionMode::Immediate],
                        preview: property_schema.meta.preview,
                        writable_channels: ChannelMask::NONE,
                        read_only_reason: (!tail.is_empty()).then_some(
                            "record parameter is driven by a runtime expression".into(),
                        ),
                    },
                    diagnostics: Vec::new(),
                    anchor: Some(EditAnchor::new(
                        source_generation,
                        variant.signature.clone(),
                        *value_span,
                    )),
                }
            }
        }
        _ => {
            // Entire optional record argument is omitted -> resolve default for `tail`.
            let def = resolve_omitted_struct_default(root_struct, schemas, tail);
            PropertySnapshot {
                value: ReadValue::Omitted {
                    effective_default: def,
                },
                presence: Presence::Absent,
                override_state: OverrideState::DefaultImplicit,
                capabilities: PropertyCapabilities {
                    can_write: true,
                    can_revert: false,
                    allow_driver: property_schema.meta.allow_driver,
                    expression_modes: effective_expression_modes(&[], property_schema),
                    preview: property_schema.meta.preview,
                    writable_channels: ChannelMask::CH0,
                    read_only_reason: None,
                },
                diagnostics: Vec::new(),
                anchor: Some(EditAnchor::new(
                    source_generation,
                    variant.signature.clone(),
                    call.call_span,
                )),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn read_record_path_in_hks(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    root_expr: &Expr,
    root_struct: Option<&StructSchema>,
    schemas: &[PluginSchemaBundle],
    segments: &[PathSegment],
    property_schema: &PropertySchema,
    signature: SignatureKey,
) -> PropertySnapshot {
    let _ = tree;
    let mut cur_expr: Option<&Expr> = Some(root_expr);
    let mut cur_struct = root_struct;
    let mut last_field_meta: Option<&StructFieldSchema> = None;
    let mut parent_policy = root_struct
        .map(|s| s.empty_container_policy)
        .unwrap_or(EmptyContainerPolicy::Preserve);
    let mut revert_key: Option<String> = None;

    for (idx, seg) in segments.iter().enumerate() {
        let is_last = idx + 1 == segments.len();
        let (PathSegment::Field(field_name)
        | PathSegment::RootProp(field_name)
        | PathSegment::MapKey(field_name)) = seg
        else {
            return invalid_hks_snapshot(
                format!("unsupported record path segment `{seg:?}`"),
                cur_expr.map(|e| e.span),
                property_schema,
            );
        };

        let field_meta = cur_struct.and_then(|s| s.field(field_name));
        let next_struct = field_meta.and_then(|fm| match &fm.property.domain {
            ValueDomain::Struct(sref) => find_struct_schema(schemas, sref),
            _ => None,
        });

        if let Some(expr) = cur_expr {
            let Some(fields) = struct_literal_fields(expr) else {
                // Intermediate record field is driven by an expression!
                return PropertySnapshot {
                    value: ReadValue::Driven {
                        expr_source: expr.span.str_slice(source).to_owned(),
                        mode: ExpressionMode::Immediate,
                        inferred_type_ok: true,
                    },
                    presence: Presence::Explicit,
                    override_state: OverrideState::RequiredValue {
                        reset_default: None,
                    },
                    capabilities: PropertyCapabilities {
                        can_write: false,
                        can_revert: false,
                        allow_driver: false,
                        expression_modes: Vec::new(),
                        preview: property_schema.meta.preview,
                        writable_channels: ChannelMask::NONE,
                        read_only_reason: Some(
                            "enclosing record field is driven by a runtime expression".into(),
                        ),
                    },
                    diagnostics: Vec::new(),
                    anchor: Some(EditAnchor::new(source_generation, signature, expr.span)),
                };
            };

            if let Some(mf) = fields.iter().find(|f| f.name == *field_name) {
                cur_expr = Some(&mf.value);
                last_field_meta = field_meta;
                if is_last {
                    revert_key = Some(field_name.clone());
                } else if let Some(fm) = field_meta {
                    parent_policy = resolve_container_policy(fm, next_struct);
                }
            } else {
                let effective_default = if cur_struct
                    .is_some_and(|s| s.semantics == RecordSemantics::SparseMerge)
                {
                    None
                } else {
                    resolve_omitted_struct_default(cur_struct, schemas, &segments[idx..])
                };
                let modes = effective_expression_modes(&[], property_schema);
                return PropertySnapshot {
                    value: ReadValue::Omitted { effective_default },
                    presence: Presence::Absent,
                    override_state: OverrideState::DefaultImplicit,
                    capabilities: PropertyCapabilities {
                        can_write: true,
                        can_revert: false,
                        allow_driver: property_schema.meta.allow_driver || !modes.is_empty(),
                        expression_modes: modes,
                        preview: property_schema.meta.preview,
                        writable_channels: ChannelMask::CH0,
                        read_only_reason: None,
                    },
                    diagnostics: Vec::new(),
                    anchor: Some(EditAnchor::new(source_generation, signature, root_expr.span)),
                };
            }
        }
        cur_struct = next_struct;
    }

    let Some(leaf_expr) = cur_expr else {
        return PropertySnapshot {
            value: ReadValue::Omitted {
                effective_default: None,
            },
            presence: Presence::Absent,
            override_state: OverrideState::DefaultImplicit,
            capabilities: PropertyCapabilities::default(),
            diagnostics: Vec::new(),
            anchor: None,
        };
    };

    let modes = effective_expression_modes(&[], property_schema);
    let allow_driver = property_schema.meta.allow_driver || !modes.is_empty();
    let read_value =
        decode_hks_expr_to_read_value(source, leaf_expr, property_schema, schemas, &modes);
    let is_required_complete = cur_struct
        .is_some_and(|s| s.semantics == RecordSemantics::Complete)
        && last_field_meta.is_some_and(|f| f.required && f.default_const.is_none());

    let override_state = if is_required_complete {
        OverrideState::RequiredValue {
            reset_default: last_field_meta.and_then(|f| f.default_const.clone()),
        }
    } else if let Some(key) = revert_key {
        OverrideState::ExplicitOverride {
            revert: RevertSemantics::RemoveRecordKey { key, parent_policy },
        }
    } else {
        OverrideState::RequiredValue {
            reset_default: None,
        }
    };
    let can_revert = matches!(override_state, OverrideState::ExplicitOverride { .. });

    PropertySnapshot {
        value: read_value,
        presence: Presence::Explicit,
        override_state,
        capabilities: PropertyCapabilities {
            can_write: true,
            can_revert,
            allow_driver,
            expression_modes: modes,
            preview: property_schema.meta.preview,
            writable_channels: ChannelMask::CH0,
            read_only_reason: None,
        },
        diagnostics: Vec::new(),
        anchor: Some(EditAnchor::new(
            source_generation,
            signature,
            leaf_expr.span,
        )),
    }
}

fn resolve_omitted_struct_default(
    cur_struct: Option<&StructSchema>,
    schemas: &[PluginSchemaBundle],
    segments: &[PathSegment],
) -> Option<PropertyLiteral> {
    let st = cur_struct?;
    if st.semantics == RecordSemantics::SparseMerge {
        return None;
    }
    let (head, tail) = segments.split_first()?;
    let (PathSegment::Field(name) | PathSegment::RootProp(name)) = head else {
        return None;
    };
    let field = st.field(name)?;
    if tail.is_empty() {
        return field.default_const.clone();
    }
    if let ValueDomain::Struct(sref) = &field.property.domain {
        let nested = find_struct_schema(schemas, sref);
        return resolve_omitted_struct_default(nested, schemas, tail);
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn read_variant_payload_in_expr(
    source: &str,
    source_generation: u64,
    expr: &Expr,
    parent_schema: &PropertySchema,
    schemas: &[PluginSchemaBundle],
    variant_name: &str,
    prop_id: &str,
    property_schema: &PropertySchema,
    signature: SignatureKey,
) -> PropertySnapshot {
    let clean_target = variant_name.trim_start_matches('.');
    if let ExprKind::Call {
        callee, arguments, ..
    } = &expr.kind
    {
        let actual_variant = match &callee.kind {
            ExprKind::Symbol(v) => Some(v.as_str()),
            ExprKind::Member { name, .. } => Some(name.as_str()),
            _ => None,
        };
        if actual_variant == Some(clean_target)
            && let ValueDomain::Enum(eref) = &parent_schema.domain
            && let Some(es) = find_enum_schema(schemas, eref)
            && let Some(vs) = es.variant(clean_target)
            && let Some(slot_idx) = vs.payload.iter().position(|p| p.id == prop_id)
            && let Some(arg) = arguments.get(slot_idx)
        {
            let modes = effective_expression_modes(&[], property_schema);
            let is_static = is_static_literal_expr_for_schema(&arg.value, property_schema);
            let decoded = decode_hks_expr_to_read_value(
                source,
                &arg.value,
                property_schema,
                schemas,
                &modes,
            );
            let is_driven = !is_static || decoded.is_driven();
            let read_val = if is_driven && !decoded.is_driven() {
                ReadValue::Driven {
                    expr_source: arg.value.span.str_slice(source).trim().to_owned(),
                    mode: modes
                        .first()
                        .copied()
                        .unwrap_or(ExpressionMode::Immediate),
                    inferred_type_ok: true,
                }
            } else {
                decoded
            };
            return PropertySnapshot {
                value: read_val,
                presence: Presence::Explicit,
                override_state: OverrideState::RequiredValue {
                    reset_default: property_schema.meta.suggested_value.clone(),
                },
                capabilities: PropertyCapabilities {
                    can_write: !is_driven,
                    can_revert: false,
                    allow_driver: property_schema.meta.allow_driver || !modes.is_empty(),
                    expression_modes: modes,
                    preview: property_schema.meta.preview,
                    writable_channels: if is_driven {
                        ChannelMask::NONE
                    } else {
                        ChannelMask::CH0
                    },
                    read_only_reason: is_driven.then(|| {
                        "enum payload argument is driven by a runtime expression".into()
                    }),
                },
                diagnostics: Vec::new(),
                anchor: Some(EditAnchor::new(
                    source_generation,
                    signature,
                    arg.value.span,
                )),
            };
        }
    }
    omitted_modifier_snapshot(property_schema, None)
}

// ============================================================================
// Writing & Reverting HKS Call Projections (`Single`, `Composite`, `RecordExpand`)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn plan_call_projected_write(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    chain_start_offset: usize,
    modifier_locator: Option<(&str, usize)>,
    call: &CallNodeView<'_>,
    overloads: &[InvocationVariantSchema],
    schemas: &[PluginSchemaBundle],
    prop_id: &str,
    tail: &[PathSegment],
    property_schema: &PropertySchema,
    write: &LeafWrite,
    extra_protected: &[Range<usize>],
) -> Result<PreparedSourceEdit, SessionError> {
    let (variant, bound) =
        bind_best_overload(call, overloads).map_err(SessionError::InvalidWrite)?;
    let (paren_args, _) = split_call_arguments(call.arguments, call.trailing_block);

    let projected = variant
        .projections
        .iter()
        .find(|p| p.property.id == prop_id)
        .ok_or_else(|| {
            SessionError::SchemaError(format!(
                "projected property `{prop_id}` not found on `{}`",
                variant.signature
            ))
        })?;

    match &projected.projection {
        ArgProjection::Single { param } => {
            let param_decl = variant.params.get(param.index()).ok_or_else(|| {
                SessionError::SchemaError(format!("ParamId {:?} out of range", param))
            })?;

            // Nested struct or payload enum variant slot!
            if !tail.is_empty() {
                if let BoundSlot::Explicit {
                    source_arg_index, ..
                } = &bound.slots[param.index()]
                {
                    let arg = &paren_args[*source_arg_index];
                    if matches!(
                        arg.value.kind,
                        ExprKind::StructLiteral(_) | ExprKind::TypedStructLiteral { .. }
                    ) {
                        let st = match &projected.property.domain {
                            ValueDomain::Struct(sref) => find_struct_schema(schemas, sref),
                            _ => None,
                        };
                        let mut prot = extra_protected.to_vec();
                        prot.extend(collect_unedited_call_spans(call, &bound, paren_args, &[*param]));
                        return plan_hks_record_write(
                            source,
                            source_generation,
                            tree,
                            &arg.value,
                            st,
                            schemas,
                            tail,
                            property_schema,
                            write,
                            &prot,
                        );
                    }
                    if let [PathSegment::VariantPayload { variant: v_name, prop }] = tail {
                        return plan_variant_payload_write(
                            source,
                            source_generation,
                            &arg.value,
                            &projected.property,
                            schemas,
                            v_name,
                            prop,
                            property_schema,
                            write,
                            extra_protected,
                        );
                    }
                }
            }

            let new_expr_text = render_single_write_expr(
                source,
                call,
                &bound,
                paren_args,
                *param,
                param_decl,
                property_schema,
                schemas,
                write,
            )?;

            let mut patches = Vec::new();
            match &bound.slots[param.index()] {
                BoundSlot::Explicit { value_span, .. } => {
                    if value_span.str_slice(source) != new_expr_text {
                        patches.push(SourcePatch::replace(value_span.range(), new_expr_text));
                    }
                }
                BoundSlot::Defaulted { .. }
                | BoundSlot::ImplicitNone
                | BoundSlot::OmittedNative => {
                    if let Some(patch) = plan_insert_call_argument(
                        source,
                        &tree.tokens,
                        call,
                        variant,
                        &bound,
                        paren_args,
                        *param,
                        &new_expr_text,
                    )? {
                        patches.push(patch);
                    }
                }
                BoundSlot::TrailingCallable { .. } => {
                    return Err(SessionError::InvalidWrite(
                        "cannot overwrite trailing callable block as scalar parameter".into(),
                    ));
                }
            }

            if patches.is_empty() {
                return Ok(PreparedSourceEdit::unchanged(
                    EditPlan::default().with_expected_generation(source_generation),
                ));
            }

            let mut protected = extra_protected.to_vec();
            protected.extend(collect_unedited_call_spans(
                call,
                &bound,
                paren_args,
                &[*param],
            ));
            build_verified_call_edit(
                source,
                source_generation,
                chain_start_offset,
                modifier_locator,
                call,
                overloads,
                variant,
                &bound,
                paren_args,
                &[*param],
                patches,
                protected,
                None,
            )
        }
        ArgProjection::Composite { channels } => plan_composite_call_write(
            source,
            source_generation,
            tree,
            chain_start_offset,
            modifier_locator,
            call,
            overloads,
            variant,
            &bound,
            paren_args,
            channels,
            tail,
            property_schema,
            write,
            extra_protected,
        ),
        ArgProjection::RecordExpand { param, schema } => {
            let mut protected = extra_protected.to_vec();
            protected.extend(collect_unedited_call_spans(
                call,
                &bound,
                paren_args,
                &[*param],
            ));
            plan_record_expand_write(
                source,
                source_generation,
                tree,
                call,
                variant,
                &bound,
                *param,
                schema,
                schemas,
                tail,
                property_schema,
                write,
                &protected,
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn plan_composite_call_write(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    chain_start_offset: usize,
    modifier_locator: Option<(&str, usize)>,
    call: &CallNodeView<'_>,
    overloads: &[InvocationVariantSchema],
    variant: &InvocationVariantSchema,
    bound: &BoundCall,
    paren_args: &[Argument],
    channels: &[ChannelProjection],
    tail: &[PathSegment],
    property_schema: &PropertySchema,
    write: &LeafWrite,
    extra_protected: &[Range<usize>],
) -> Result<PreparedSourceEdit, SessionError> {
    // 1. Compute `writable_literal_mask`: bit `i` is 1 IFF channel `i` is NOT `Driven`!
    let mut writable_literal_mask = ChannelMask::NONE;
    let mut driven_param_ids = Vec::new();
    for (idx, ch_proj) in channels.iter().enumerate() {
        if let BoundSlot::Explicit {
            source_arg_index, ..
        } = &bound.slots[ch_proj.param.index()]
        {
            let arg = &paren_args[*source_arg_index];
            if eval_static_numeric_expr(&arg.value).is_some() {
                if let Ok(c) = u8::try_from(idx) {
                    writable_literal_mask.insert(c);
                }
            } else {
                driven_param_ids.push(ch_proj.param);
            }
        } else if let Ok(c) = u8::try_from(idx) {
            writable_literal_mask.insert(c);
        }
    }

    // Explicit `SetDriverExpr` / `ClearDriver` targeting a specific channel IS authorized to
    // bind/unbind that channel's expression slot (Astra §7.3).
    match write {
        LeafWrite::SetDriverExpr {
            channel: Some(ch),
            expr_source,
            mode,
        } => {
            let ch_proj = channels.get(usize::from(*ch)).ok_or_else(|| {
                SessionError::InvalidWrite(format!("channel {ch} out of range"))
            })?;
            let param_decl = variant.params.get(ch_proj.param.index()).ok_or_else(|| {
                SessionError::SchemaError("channel param out of range".into())
            })?;
            let expr_text = format_driver_expression(expr_source, *mode, param_decl, property_schema)?;
            return plan_single_channel_param_patch(
                source,
                source_generation,
                tree,
                chain_start_offset,
                modifier_locator,
                call,
                overloads,
                variant,
                bound,
                paren_args,
                ch_proj.param,
                &expr_text,
                ChannelMask::for_channel(*ch),
                extra_protected,
            );
        }
        LeafWrite::ClearDriver {
            channel: Some(ch),
            restore_literal,
        } => {
            let ch_proj = channels.get(usize::from(*ch)).ok_or_else(|| {
                SessionError::InvalidWrite(format!("channel {ch} out of range"))
            })?;
            if let Some(num) = restore_literal.as_number() {
                let ch_is_int = variant
                    .params
                    .get(ch_proj.param.index())
                    .is_some_and(|p| p.domain.is_integer_only() || p.type_name == "Int")
                    || is_integer_composite(variant, channels, property_schema);
                validate_single_numeric_with_policy(
                    num,
                    ch_is_int,
                    &ch_proj.channel_label,
                    ch_proj.numeric.as_ref().or(property_schema.numeric.as_ref()),
                )?;
            } else {
                validate_literal_against_numeric_policy(restore_literal, property_schema)?;
            }
            let text = format_hks_literal(restore_literal, property_schema, None);
            return plan_single_channel_param_patch(
                source,
                source_generation,
                tree,
                chain_start_offset,
                modifier_locator,
                call,
                overloads,
                variant,
                bound,
                paren_args,
                ch_proj.param,
                &text,
                ChannelMask::for_channel(*ch),
                extra_protected,
            );
        }
        _ => {}
    }

    // Sub-path `PathSegment::Channel(c)` write.
    let (requested_mask, requested_values) = if let [PathSegment::Channel(c)] = tail {
        match write {
            LeafWrite::SetDriverExpr {
                expr_source, mode, ..
            } => {
                let ch_proj = channels.get(usize::from(*c)).ok_or_else(|| {
                    SessionError::InvalidWrite(format!("channel {c} out of range"))
                })?;
                let param_decl = variant.params.get(ch_proj.param.index()).ok_or_else(|| {
                    SessionError::SchemaError("channel param out of range".into())
                })?;
                let expr_text =
                    format_driver_expression(expr_source, *mode, param_decl, property_schema)?;
                return plan_single_channel_param_patch(
                    source,
                    source_generation,
                    tree,
                    chain_start_offset,
                    modifier_locator,
                    call,
                    overloads,
                    variant,
                    bound,
                    paren_args,
                    ch_proj.param,
                    &expr_text,
                    ChannelMask::for_channel(*c),
                    extra_protected,
                );
            }
            LeafWrite::ClearDriver {
                restore_literal, ..
            } => {
                let ch_proj = channels.get(usize::from(*c)).ok_or_else(|| {
                    SessionError::InvalidWrite(format!("channel {c} out of range"))
                })?;
                if let Some(num) = restore_literal.as_number() {
                    let ch_is_int = variant
                        .params
                        .get(ch_proj.param.index())
                        .is_some_and(|p| p.domain.is_integer_only() || p.type_name == "Int")
                        || is_integer_composite(variant, channels, property_schema);
                    validate_single_numeric_with_policy(
                        num,
                        ch_is_int,
                        &ch_proj.channel_label,
                        ch_proj.numeric.as_ref().or(property_schema.numeric.as_ref()),
                    )?;
                } else {
                    validate_literal_against_numeric_policy(restore_literal, property_schema)?;
                }
                let text = format_hks_literal(restore_literal, property_schema, None);
                return plan_single_channel_param_patch(
                    source,
                    source_generation,
                    tree,
                    chain_start_offset,
                    modifier_locator,
                    call,
                    overloads,
                    variant,
                    bound,
                    paren_args,
                    ch_proj.param,
                    &text,
                    ChannelMask::for_channel(*c),
                    extra_protected,
                );
            }
            LeafWrite::SetLiteral(PropertyLiteral::Number(num)) => {
                let edit = ChannelEdit::single_channel(*c, *num, channels.len());
                (edit.changed_mask, edit.values)
            }
            _ => {
                return Err(SessionError::InvalidWrite(
                    "expected numeric literal or driver write on single composite channel".into(),
                ));
            }
        }
    } else {
        extract_composite_channel_request(write, channels.len(), property_schema)?
    };

    // ASTRA §7.3 P0 INVARIANT:
    // `effective_mask = edit.changed_mask & writable_literal_mask`
    // Driven channels (`fadeAlpha`, `calcAlpha()`, `r`, `b`, `a`) are NEVER touched!
    let effective_mask = requested_mask & writable_literal_mask;

    let want_int = is_integer_composite(variant, channels, property_schema);
    let mut patches = Vec::new();
    let mut edited_params = Vec::new();
    let mut omitted_insertions: Vec<(ParamId, String)> = Vec::new();

    for (idx, ch_proj) in channels.iter().enumerate() {
        let Ok(ch) = u8::try_from(idx) else {
            break;
        };
        if !effective_mask.contains(ch) {
            continue;
        }
        let Some(&num) = requested_values.get(idx) else {
            continue;
        };
        let ch_is_int = variant
            .params
            .get(ch_proj.param.index())
            .is_some_and(|p| p.domain.is_integer_only() || p.type_name == "Int")
            || want_int;
        validate_single_numeric_with_policy(
            num,
            ch_is_int,
            &ch_proj.channel_label,
            ch_proj.numeric.as_ref().or(property_schema.numeric.as_ref()),
        )?;
        let formatted = format_hks_numeric(num, want_int, property_schema);

        match &bound.slots[ch_proj.param.index()] {
            BoundSlot::Explicit { value_span, .. } => {
                edited_params.push(ch_proj.param);
                if value_span.str_slice(source) != formatted {
                    patches.push(SourcePatch::replace(value_span.range(), formatted));
                }
            }
            BoundSlot::Defaulted { .. }
            | BoundSlot::ImplicitNone
            | BoundSlot::OmittedNative => {
                edited_params.push(ch_proj.param);
                omitted_insertions.push((ch_proj.param, formatted));
            }
            BoundSlot::TrailingCallable { .. } => {}
        }
    }

    if !omitted_insertions.is_empty() {
        let ins_patches = plan_insert_multiple_call_arguments_multi_gap(
            source,
            &tree.tokens,
            call,
            variant,
            bound,
            paren_args,
            &omitted_insertions,
        )?;
        patches.extend(ins_patches);
    }

    if patches.is_empty() {
        return Ok(PreparedSourceEdit {
            plan: EditPlan::default().with_expected_generation(source_generation),
            changed: false,
            effective_channel_mask: Some(effective_mask),
            postcondition: None,
            pending_item_mutation: None,
        });
    }

    // Protect EVERY unedited formal parameter (including all `Driven` channels AND sibling
    // parameters like `brightness`, `contrast` in `.colorGrade(...)`!).
    let mut protected = extra_protected.to_vec();
    protected.extend(collect_unedited_call_spans(
        call,
        bound,
        paren_args,
        &edited_params,
    ));

    build_verified_call_edit(
        source,
        source_generation,
        chain_start_offset,
        modifier_locator,
        call,
        overloads,
        variant,
        bound,
        paren_args,
        &edited_params,
        patches,
        protected,
        Some(effective_mask),
    )
}

#[allow(clippy::too_many_arguments)]
fn plan_single_channel_param_patch(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    chain_start_offset: usize,
    modifier_locator: Option<(&str, usize)>,
    call: &CallNodeView<'_>,
    overloads: &[InvocationVariantSchema],
    variant: &InvocationVariantSchema,
    bound: &BoundCall,
    paren_args: &[Argument],
    param: ParamId,
    new_text: &str,
    effective_mask: ChannelMask,
    extra_protected: &[Range<usize>],
) -> Result<PreparedSourceEdit, SessionError> {
    let mut patches = Vec::new();
    match &bound.slots[param.index()] {
        BoundSlot::Explicit { value_span, .. } => {
            if value_span.str_slice(source) != new_text {
                patches.push(SourcePatch::replace(
                    value_span.range(),
                    new_text.to_owned(),
                ));
            }
        }
        BoundSlot::Defaulted { .. } | BoundSlot::ImplicitNone | BoundSlot::OmittedNative => {
            if let Some(p) = plan_insert_call_argument(
                source,
                &tree.tokens,
                call,
                variant,
                bound,
                paren_args,
                param,
                new_text,
            )? {
                patches.push(p);
            }
        }
        BoundSlot::TrailingCallable { .. } => {
            return Err(SessionError::InvalidWrite(
                "cannot bind driver to trailing callable block".into(),
            ));
        }
    }
    if patches.is_empty() {
        return Ok(PreparedSourceEdit {
            plan: EditPlan::default().with_expected_generation(source_generation),
            changed: false,
            effective_channel_mask: Some(effective_mask),
            postcondition: None,
            pending_item_mutation: None,
        });
    }
    let mut protected = extra_protected.to_vec();
    protected.extend(collect_unedited_call_spans(
        call,
        bound,
        paren_args,
        &[param],
    ));
    build_verified_call_edit(
        source,
        source_generation,
        chain_start_offset,
        modifier_locator,
        call,
        overloads,
        variant,
        bound,
        paren_args,
        &[param],
        patches,
        protected,
        Some(effective_mask),
    )
}

fn extract_composite_channel_request(
    write: &LeafWrite,
    channel_count: usize,
    property_schema: &PropertySchema,
) -> Result<(ChannelMask, Vec<NumericLiteral>), SessionError> {
    match write {
        LeafWrite::SetChannels(edit) => Ok((edit.changed_mask, edit.values.clone())),
        LeafWrite::SetLiteral(PropertyLiteral::Vector(vals)) => {
            Ok((ChannelMask::first_n(vals.len()), vals.clone()))
        }
        LeafWrite::SetLiteral(PropertyLiteral::List(items)) => {
            let mut vals = Vec::with_capacity(items.len());
            for item in items {
                let n = item.as_number().ok_or_else(|| {
                    SessionError::InvalidWrite("composite list element must be numeric".into())
                })?;
                vals.push(n);
            }
            Ok((ChannelMask::first_n(vals.len()), vals))
        }
        // Hex color paste / quick pick (`"#40C0FF"` or `"#40C0FF80"`)!
        LeafWrite::SetLiteral(PropertyLiteral::String(hex)) => {
            let (rgba, has_alpha) = parse_hex_color_bytes(hex).ok_or_else(|| {
                SessionError::InvalidWrite(format!("invalid hex color literal `{hex}`"))
            })?;
            let encoding = match &property_schema.subtype {
                PropertySubType::ColorSrgb { encoding, .. }
                | PropertySubType::ColorLinear { encoding, .. } => *encoding,
                _ => ColorEncoding::Byte255,
            };
            let provided = if has_alpha {
                4.min(channel_count)
            } else {
                3.min(channel_count)
            };
            let vals: Vec<NumericLiteral> = rgba
                .into_iter()
                .take(channel_count)
                .map(|b| match encoding {
                    ColorEncoding::Float01 => NumericLiteral::Float(f64::from(b) / 255.0),
                    ColorEncoding::Byte255 | ColorEncoding::HexString => {
                        NumericLiteral::Int(i64::from(b))
                    }
                })
                .collect();
            Ok((ChannelMask::first_n(provided), vals))
        }
        _ => Err(SessionError::InvalidWrite(format!(
            "unsupported composite write `{write:?}`"
        ))),
    }
}

fn is_integer_composite(
    variant: &InvocationVariantSchema,
    channels: &[ChannelProjection],
    property_schema: &PropertySchema,
) -> bool {
    if property_schema.domain.is_integer_only() {
        return true;
    }
    if matches!(property_schema.domain, ValueDomain::Color) {
        match &property_schema.subtype {
            PropertySubType::ColorSrgb {
                encoding: ColorEncoding::Byte255,
                ..
            }
            | PropertySubType::ColorLinear {
                encoding: ColorEncoding::Byte255,
                ..
            } => return true,
            PropertySubType::ColorSrgb {
                encoding: ColorEncoding::Float01,
                ..
            }
            | PropertySubType::ColorLinear {
                encoding: ColorEncoding::Float01,
                ..
            } => return false,
            _ => {}
        }
    }
    channels.first().is_some_and(|ch| {
        variant
            .params
            .get(ch.param.index())
            .is_some_and(|p| p.domain.is_integer_only() || p.type_name == "Int")
    })
}

// ============================================================================
// Structural Call-Argument Insertion & Revert (§4.7 P0!)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn plan_insert_call_argument(
    source: &str,
    tokens: &[SyntaxToken],
    call: &CallNodeView<'_>,
    variant: &InvocationVariantSchema,
    bound: &BoundCall,
    paren_args: &[Argument],
    target_param: ParamId,
    value_text: &str,
) -> Result<Option<SourcePatch>, SessionError> {
    plan_insert_multiple_call_arguments(
        source,
        tokens,
        call,
        variant,
        bound,
        paren_args,
        &[(target_param, value_text.to_owned())],
    )
}

#[allow(clippy::too_many_arguments)]
fn plan_insert_multiple_call_arguments_multi_gap(
    source: &str,
    tokens: &[SyntaxToken],
    call: &CallNodeView<'_>,
    variant: &InvocationVariantSchema,
    bound: &BoundCall,
    paren_args: &[Argument],
    to_insert: &[(ParamId, String)],
) -> Result<Vec<SourcePatch>, SessionError> {
    if to_insert.is_empty() {
        return Ok(Vec::new());
    }
    let mut sorted = to_insert.to_vec();
    sorted.sort_by_key(|(pid, _)| pid.0);

    // Partition insertions by their declaration-order gap index `ins_pos` among `paren_args`.
    let mut groups: Vec<(usize, Vec<(ParamId, String)>)> = Vec::new();
    for (pid, val) in sorted {
        let ins_pos = bound
            .source_to_param
            .iter()
            .position(|p| p.0 > pid.index())
            .unwrap_or(paren_args.len());
        if let Some(last) = groups.last_mut()
            && last.0 == ins_pos
        {
            last.1.push((pid, val));
        } else {
            groups.push((ins_pos, vec![(pid, val)]));
        }
    }

    if groups.len() == 1 {
        return Ok(plan_insert_multiple_call_arguments(
            source,
            tokens,
            call,
            variant,
            bound,
            paren_args,
            &groups[0].1,
        )?
        .into_iter()
        .collect());
    }

    // Multi-gap insertion (e.g. inserting `r` before `g: 128` and `b` after `g: 128`):
    // emit explicit parameter labels on all inserted gaps AND relabel any unlabeled surviving
    // arguments after the earliest insertion gap so positional-after-labeled can never occur!
    let mut out = Vec::new();
    let earliest_ins_pos = groups[0].0;
    for (group_idx, (ins_pos, items)) in groups.iter().enumerate() {
        let force_labels = group_idx > 0
            || paren_args.iter().any(|a| a.label.is_some())
            || items
                .iter()
                .enumerate()
                .any(|(off, (pid, _))| pid.index() != *ins_pos + off);
        if let Some(p) = plan_insert_contiguous_group_at_gap(
            source,
            tokens,
            call,
            variant,
            paren_args,
            *ins_pos,
            items,
            force_labels,
        )? {
            out.push(p);
        }
    }
    for (src_idx, arg) in paren_args.iter().enumerate().skip(earliest_ins_pos) {
        if arg.label.is_none() {
            let bound_param_idx = bound.source_to_param[src_idx];
            let ext_label = &variant.params[bound_param_idx.0].names.external_label;
            out.push(SourcePatch::insert(
                arg.value.span.start,
                format!("{ext_label}: "),
            ));
        }
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn plan_insert_multiple_call_arguments(
    source: &str,
    tokens: &[SyntaxToken],
    call: &CallNodeView<'_>,
    variant: &InvocationVariantSchema,
    bound: &BoundCall,
    paren_args: &[Argument],
    to_insert: &[(ParamId, String)],
) -> Result<Option<SourcePatch>, SessionError> {
    if to_insert.is_empty() {
        return Ok(None);
    }
    let mut sorted = to_insert.to_vec();
    sorted.sort_by_key(|(pid, _)| pid.0);

    let first_param = sorted[0].0;
    // Find declaration-order insertion index `ins_pos` among `paren_args`.
    let ins_pos = bound
        .source_to_param
        .iter()
        .position(|p| p.0 > first_param.index())
        .unwrap_or(paren_args.len());

    // Verify all batch insertions share the same insertion gap.
    let next_bound_param = bound.source_to_param.get(ins_pos).map(|p| p.0);
    if let Some(np) = next_bound_param
        && sorted.iter().any(|(pid, _)| pid.index() >= np)
    {
        return Err(SessionError::InvalidWrite(
            "non-contiguous multi-channel argument insertion across an intermediate bound parameter"
                .into(),
        ));
    }

    let any_existing_labels = paren_args.iter().any(|a| a.label.is_some());
    plan_insert_contiguous_group_at_gap(
        source,
        tokens,
        call,
        variant,
        paren_args,
        ins_pos,
        &sorted,
        any_existing_labels,
    )
}

#[allow(clippy::too_many_arguments)]
fn plan_insert_contiguous_group_at_gap(
    source: &str,
    tokens: &[SyntaxToken],
    call: &CallNodeView<'_>,
    variant: &InvocationVariantSchema,
    paren_args: &[Argument],
    ins_pos: usize,
    sorted: &[(ParamId, String)],
    force_existing_labels: bool,
) -> Result<Option<SourcePatch>, SessionError> {
    let mut pieces = Vec::with_capacity(sorted.len());
    for (offset, (pid, val_text)) in sorted.iter().enumerate() {
        let effective_pos = ins_pos + offset;
        let use_label = pid.index() != effective_pos || force_existing_labels;
        if use_label {
            let ext_label = &variant.params[pid.index()].names.external_label;
            pieces.push(format!("{ext_label}: {val_text}"));
        } else {
            pieces.push(val_text.clone());
        }
    }
    let joined = pieces.join(", ");

    let Some(lparen) = call.lparen_span else {
        // Call was written `foo { ... }` without parentheses! Insert `(arg)` right after `callee`.
        return Ok(Some(SourcePatch::insert(
            call.callee.span.end,
            format!("({joined})"),
        )));
    };
    let rparen = call.rparen_span.ok_or_else(|| {
        SessionError::InvalidWrite("missing closing `)` on call expression".into())
    })?;

    if paren_args.is_empty() {
        return Ok(Some(SourcePatch::insert(lparen.end, joined)));
    }

    if ins_pos == 0 {
        let is_multiline = source[lparen.end..rparen.start].contains('\n');
        let nl = detect_newline(source);
        // Insert right after `lparen.end` whenever leading comments sit before `paren_args[0]`
        // so `/* c0 */ arg0` keeps its own leading comment!
        if has_comment_in_range(tokens, lparen.end, paren_args[0].span.start) {
            if is_multiline {
                let arg_indent = line_indentation_at(source, paren_args[0].span.start);
                return Ok(Some(SourcePatch::insert(
                    lparen.end,
                    format!("{nl}{arg_indent}{joined},"),
                )));
            }
            return Ok(Some(SourcePatch::insert(lparen.end, format!("{joined}, "))));
        }
        return Ok(Some(SourcePatch::insert(
            paren_args[0].span.start,
            format!("{joined}, "),
        )));
    }

    // Insert after `paren_args[ins_pos - 1]`.
    let prev_arg = &paren_args[ins_pos - 1];
    let next_limit = paren_args
        .get(ins_pos)
        .map(|a| a.span.start)
        .unwrap_or(rparen.start);
    let existing_comma = find_token_in_range(
        tokens,
        TokenKind::Comma,
        prev_arg.span.end,
        next_limit,
    );

    let is_multiline = source[lparen.end..rparen.start].contains('\n');
    let nl = detect_newline(source);

    if let Some(comma_span) = existing_comma {
        if is_multiline {
            let arg_indent = line_indentation_at(source, prev_arg.span.start);
            // Advance past any horizontal whitespace + same-line comment on `prev_arg`'s line
            // so `1, // c1` keeps `// c1` attached to `1`!
            let bytes = source.as_bytes();
            let mut line_end = comma_span.end;
            while line_end < next_limit && !matches!(bytes[line_end], b'\r' | b'\n') {
                line_end += 1;
            }
            Ok(Some(SourcePatch::insert(
                line_end,
                format!("{nl}{arg_indent}{joined},"),
            )))
        } else {
            Ok(Some(SourcePatch::insert(
                comma_span.end,
                format!(" {joined},"),
            )))
        }
    } else if is_multiline {
        let arg_indent = line_indentation_at(source, prev_arg.span.start);
        Ok(Some(SourcePatch::insert(
            prev_arg.span.end,
            format!(",{nl}{arg_indent}{joined}"),
        )))
    } else {
        Ok(Some(SourcePatch::insert(
            prev_arg.span.end,
            format!(", {joined}"),
        )))
    }
}

#[allow(clippy::too_many_arguments)]
fn plan_call_projected_revert(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    chain_start_offset: usize,
    modifier_locator: Option<(&str, usize)>,
    call: &CallNodeView<'_>,
    overloads: &[InvocationVariantSchema],
    schemas: &[PluginSchemaBundle],
    prop_id: &str,
    tail: &[PathSegment],
    property_schema: &PropertySchema,
    extra_protected: &[Range<usize>],
) -> Result<PreparedSourceEdit, SessionError> {
    let (variant, bound) =
        bind_best_overload(call, overloads).map_err(SessionError::InvalidWrite)?;
    let (paren_args, _) = split_call_arguments(call.arguments, call.trailing_block);

    let projected = variant
        .projections
        .iter()
        .find(|p| p.property.id == prop_id)
        .ok_or_else(|| {
            SessionError::SchemaError(format!(
                "projected property `{prop_id}` not found on `{}`",
                variant.signature
            ))
        })?;

    match &projected.projection {
        ArgProjection::Single { param } => {
            if !tail.is_empty()
                && let BoundSlot::Explicit {
                    source_arg_index, ..
                } = &bound.slots[param.index()]
            {
                let arg = &paren_args[*source_arg_index];
                if matches!(
                    arg.value.kind,
                    ExprKind::StructLiteral(_) | ExprKind::TypedStructLiteral { .. }
                ) {
                    let st = match &projected.property.domain {
                        ValueDomain::Struct(sref) => find_struct_schema(schemas, sref),
                        _ => None,
                    };
                    let is_req = variant
                        .params
                        .get(param.index())
                        .is_none_or(|p| !p.omission.is_omittable());
                    let mut prot = extra_protected.to_vec();
                    prot.extend(collect_unedited_call_spans(
                        call,
                        &bound,
                        paren_args,
                        &[*param],
                    ));
                    return plan_hks_record_revert(
                        source,
                        source_generation,
                        tree,
                        &arg.value,
                        st,
                        schemas,
                        tail,
                        is_req,
                        &prot,
                    );
                }
            }
            plan_omit_call_argument(
                source,
                source_generation,
                tree,
                chain_start_offset,
                modifier_locator,
                call,
                overloads,
                variant,
                &bound,
                paren_args,
                *param,
                property_schema,
                extra_protected,
            )
        }
        ArgProjection::Composite { channels } => {
            // If all composite channels are omittable, omit the complete set of defaulted channel
            // arguments in one binding-preserving EditPlan; otherwise reset writable channels.
            if channels.is_empty() {
                return Err(SessionError::SchemaError("empty composite".into()));
            }
            let all_omittable = channels.iter().all(|ch| {
                variant
                    .params
                    .get(ch.param.index())
                    .is_some_and(|p| p.omission.is_omittable())
            });
            if all_omittable {
                let channel_params: Vec<ParamId> = channels.iter().map(|c| c.param).collect();
                return plan_omit_call_arguments(
                    source,
                    source_generation,
                    tree,
                    chain_start_offset,
                    modifier_locator,
                    call,
                    overloads,
                    variant,
                    &bound,
                    paren_args,
                    &channel_params,
                    property_schema,
                    extra_protected,
                );
            }
            if let Some(seed) = &property_schema.meta.suggested_value {
                return plan_composite_call_write(
                    source,
                    source_generation,
                    tree,
                    chain_start_offset,
                    modifier_locator,
                    call,
                    overloads,
                    variant,
                    &bound,
                    paren_args,
                    channels,
                    tail,
                    property_schema,
                    &LeafWrite::SetLiteral(seed.clone()),
                    extra_protected,
                );
            }
            let is_int = is_integer_composite(variant, channels, property_schema);
            let vals: Vec<NumericLiteral> = channels
                .iter()
                .map(|c| {
                    if is_int {
                        NumericLiteral::Int(c.suggested_seed.round() as i64)
                    } else {
                        NumericLiteral::Float(c.suggested_seed)
                    }
                })
                .collect();
            plan_composite_call_write(
                source,
                source_generation,
                tree,
                chain_start_offset,
                modifier_locator,
                call,
                overloads,
                variant,
                &bound,
                paren_args,
                channels,
                tail,
                property_schema,
                &LeafWrite::SetChannels(ChannelEdit::new(
                    ChannelMask::first_n(vals.len()),
                    vals,
                )),
                extra_protected,
            )
        }
        ArgProjection::RecordExpand { param, schema } => {
            let mut protected = extra_protected.to_vec();
            protected.extend(collect_unedited_call_spans(
                call,
                &bound,
                paren_args,
                &[*param],
            ));
            plan_record_expand_revert(
                source,
                source_generation,
                tree,
                chain_start_offset,
                modifier_locator,
                call,
                overloads,
                variant,
                &bound,
                *param,
                schema,
                schemas,
                tail,
                &protected,
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn plan_omit_call_argument(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    chain_start_offset: usize,
    modifier_locator: Option<(&str, usize)>,
    call: &CallNodeView<'_>,
    overloads: &[InvocationVariantSchema],
    variant: &InvocationVariantSchema,
    bound: &BoundCall,
    paren_args: &[Argument],
    target_param: ParamId,
    property_schema: &PropertySchema,
    extra_protected: &[Range<usize>],
) -> Result<PreparedSourceEdit, SessionError> {
    plan_omit_call_arguments(
        source,
        source_generation,
        tree,
        chain_start_offset,
        modifier_locator,
        call,
        overloads,
        variant,
        bound,
        paren_args,
        &[target_param],
        property_schema,
        extra_protected,
    )
}

#[allow(clippy::too_many_arguments)]
fn plan_omit_call_arguments(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    chain_start_offset: usize,
    modifier_locator: Option<(&str, usize)>,
    call: &CallNodeView<'_>,
    overloads: &[InvocationVariantSchema],
    variant: &InvocationVariantSchema,
    bound: &BoundCall,
    paren_args: &[Argument],
    target_params: &[ParamId],
    property_schema: &PropertySchema,
    extra_protected: &[Range<usize>],
) -> Result<PreparedSourceEdit, SessionError> {
    let mut del_indices = BTreeSet::new();
    let mut explicit_spans = Vec::new();
    for &tp in target_params {
        let param_decl = variant.params.get(tp.index()).ok_or_else(|| {
            SessionError::SchemaError(format!("ParamId {:?} out of range", tp))
        })?;
        if let BoundSlot::Explicit {
            source_arg_index,
            value_span,
            ..
        } = &bound.slots[tp.index()]
        {
            if !param_decl.omission.is_omittable() {
                if target_params.len() == 1
                    && let Some(seed) = &property_schema.meta.suggested_value
                {
                    let formatted = format_hks_literal(seed, property_schema, None);
                    if value_span.str_slice(source) == formatted {
                        return Ok(PreparedSourceEdit::unchanged(
                            EditPlan::default().with_expected_generation(source_generation),
                        ));
                    }
                    let mut protected = extra_protected.to_vec();
                    protected.extend(collect_unedited_call_spans(
                        call,
                        bound,
                        paren_args,
                        target_params,
                    ));
                    return build_verified_call_edit(
                        source,
                        source_generation,
                        chain_start_offset,
                        modifier_locator,
                        call,
                        overloads,
                        variant,
                        bound,
                        paren_args,
                        target_params,
                        vec![SourcePatch::replace(value_span.range(), formatted)],
                        protected,
                        None,
                    );
                }
                return Err(SessionError::InvalidWrite(format!(
                    "required parameter `{}` cannot be omitted",
                    param_decl.names.external_label
                )));
            }
            del_indices.insert(*source_arg_index);
            explicit_spans.push((tp, *value_span, param_decl));
        }
    }

    if del_indices.is_empty() {
        return Ok(PreparedSourceEdit::unchanged(
            EditPlan::default().with_expected_generation(source_generation),
        ));
    }

    let rparen = call.rparen_span.ok_or_else(|| {
        SessionError::InvalidWrite("missing `)` on parenthesized call".into())
    })?;
    let lparen = call.lparen_span.ok_or_else(|| {
        SessionError::InvalidWrite("missing `(` on parenthesized call".into())
    })?;

    let sorted_del: Vec<usize> = del_indices.iter().copied().collect();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for idx in sorted_del {
        if let Some(last) = runs.last_mut()
            && idx == last.1 + 1
        {
            last.1 = idx;
        } else {
            runs.push((idx, idx));
        }
    }

    let mut patches = Vec::new();
    for (run_start, run_end) in runs {
        patches.extend(compute_call_arg_run_deletion_patches(
            source,
            &tree.tokens,
            lparen,
            rparen,
            paren_args,
            run_start,
            run_end,
        ));
    }

    let min_del_idx = *del_indices.iter().next().unwrap();
    for (src_idx, arg) in paren_args.iter().enumerate().skip(min_del_idx + 1) {
        if !del_indices.contains(&src_idx) && arg.label.is_none() {
            let bound_param_idx = bound.source_to_param[src_idx];
            let ext_label = &variant.params[bound_param_idx.0].names.external_label;
            patches.push(SourcePatch::insert(
                arg.value.span.start,
                format!("{ext_label}: "),
            ));
        }
    }

    let mut protected = extra_protected.to_vec();
    for (src_idx, arg) in paren_args.iter().enumerate() {
        if !del_indices.contains(&src_idx) {
            protected.push(arg.value.span.range());
        }
    }
    if let Some(tb) = call.trailing_block {
        protected.push(tb.span.range());
    }
    for tok in &tree.tokens {
        if is_comment_token(tok.kind)
            && tok.span.start >= lparen.end
            && tok.span.end <= rparen.start
        {
            protected.push(tok.span.range());
        }
    }

    let candidate = build_verified_call_edit(
        source,
        source_generation,
        chain_start_offset,
        modifier_locator,
        call,
        overloads,
        variant,
        bound,
        paren_args,
        target_params,
        patches,
        protected,
        None,
    )?;

    match candidate.verify_and_apply(source, source_generation) {
        Ok(_) => return Ok(candidate),
        Err(super::super::command_list::EditPlanError::PostconditionFailed(_)) => {}
        Err(plan_err) => return Err(SessionError::EditPlan(plan_err)),
    }

    {
        let mut fallback_patches = Vec::new();
        for (tp, vspan, pdecl) in &explicit_spans {
            let Some(default_lit) = pdecl.omission.default_const() else {
                return Err(SessionError::InvalidWrite(format!(
                    "omitting parameter `{}` would change overload resolution or break call binding",
                    pdecl.names.external_label
                )));
            };
            let p_schema = PropertySchema::new(
                variant.params[tp.index()].names.external_label.clone(),
                variant.params[tp.index()].domain.clone(),
            );
            let formatted = format_hks_literal(default_lit, &p_schema, None);
            if vspan.str_slice(source) != formatted {
                fallback_patches.push(SourcePatch::replace(vspan.range(), formatted));
            }
        }
        if fallback_patches.is_empty() {
            return Ok(PreparedSourceEdit::unchanged(
                EditPlan::default().with_expected_generation(source_generation),
            ));
        }
        let mut fallback_prot = extra_protected.to_vec();
        fallback_prot.extend(collect_unedited_call_spans(
            call,
            bound,
            paren_args,
            target_params,
        ));
        build_verified_call_edit(
            source,
            source_generation,
            chain_start_offset,
            modifier_locator,
            call,
            overloads,
            variant,
            bound,
            paren_args,
            target_params,
            fallback_patches,
            fallback_prot,
            None,
        )
    }
}

fn delete_range_preserving_comments(
    source: &str,
    tokens: &[SyntaxToken],
    range: Range<usize>,
) -> Vec<SourcePatch> {
    if range.start >= range.end {
        return Vec::new();
    }
    let comments: Vec<&SyntaxToken> = tokens
        .iter()
        .filter(|t| {
            is_comment_token(t.kind) && t.span.start < range.end && t.span.end > range.start
        })
        .collect();
    if comments.is_empty() {
        return vec![SourcePatch::replace(range, "")];
    }

    let bytes = source.as_bytes();
    let mut keep_spans: Vec<Range<usize>> = Vec::with_capacity(comments.len());
    for (c_idx, tok) in comments.iter().enumerate() {
        let mut ks = tok.span.start.max(range.start);
        let mut ke = tok.span.end.min(range.end);

        if matches!(tok.kind, TokenKind::LineComment { .. }) {
            // Preserve the newline terminating a `//` line comment so following tokens stay on the next line!
            if ke < source.len() && bytes[ke] == b'\r' {
                ke += 1;
            }
            if ke < source.len() && bytes[ke] == b'\n' {
                ke += 1;
            }
            ke = ke.min(range.end);
        }

        // If this is the first preserved comment and the byte immediately before `range.start` is
        // NOT whitespace (e.g. `"sfx/click"` when `range.start` is `,`), preserve one leading space
        // before the comment if present inside `range`.
        if c_idx == 0
            && ks > range.start
            && range.start > 0
            && !bytes[range.start - 1].is_ascii_whitespace()
            && matches!(bytes[ks - 1], b' ' | b'\t')
        {
            ks -= 1;
        }
        // If this is the final preserved block comment and the byte immediately at `range.end` is
        // NOT whitespace or `)` / `,`, preserve one trailing space if present inside `range`.
        if c_idx + 1 == comments.len()
            && matches!(tok.kind, TokenKind::BlockComment { .. })
            && ke < range.end
            && range.end < bytes.len()
            && !bytes[range.end].is_ascii_whitespace()
            && !matches!(bytes[range.end], b')' | b',')
            && matches!(bytes[ke], b' ' | b'\t')
        {
            ke += 1;
        }

        if let Some(prev) = keep_spans.last_mut()
            && ks <= prev.end
        {
            prev.end = prev.end.max(ke);
        } else {
            keep_spans.push(ks..ke);
        }
    }

    let mut patches = Vec::new();
    let mut cursor = range.start;
    for keep in keep_spans {
        if cursor < keep.start {
            patches.push(SourcePatch::replace(cursor..keep.start, ""));
        }
        cursor = cursor.max(keep.end);
    }
    if cursor < range.end {
        patches.push(SourcePatch::replace(cursor..range.end, ""));
    }
    patches
}

fn compute_call_arg_run_deletion_patches(
    source: &str,
    tokens: &[SyntaxToken],
    lparen: Span,
    rparen: Span,
    paren_args: &[Argument],
    run_start: usize,
    run_end: usize,
) -> Vec<SourcePatch> {
    if run_start == run_end {
        return compute_call_arg_deletion_patches(
            source, tokens, lparen, rparen, paren_args, run_start,
        );
    }
    let first = &paren_args[run_start];
    let last = &paren_args[run_end];
    let prev_end = if run_start > 0 {
        paren_args[run_start - 1].span.end
    } else {
        lparen.end
    };
    let next_start = paren_args
        .get(run_end + 1)
        .map(|a| a.span.start)
        .unwrap_or(rparen.start);

    let comma_before = if run_start > 0 {
        find_token_in_range(tokens, TokenKind::Comma, prev_end, first.span.start)
    } else {
        None
    };
    let comma_after = find_token_in_range(tokens, TokenKind::Comma, last.span.end, next_start);

    // Case 1: Deleting ALL arguments in parentheses.
    if run_start == 0 && run_end + 1 == paren_args.len() {
        if !has_comment_in_range(tokens, lparen.end, rparen.start) {
            return vec![SourcePatch::replace(lparen.end..rparen.start, "")];
        }
        let end = comma_after.map_or(last.span.end, |c| c.end);
        return delete_range_preserving_comments(source, tokens, first.span.start..end);
    }

    // Case 2: Surviving trailing argument(s) remain (`run_end + 1 < paren_args.len()`).
    if run_end + 1 < paren_args.len()
        && let Some(c_after) = comma_after
    {
        if !has_comment_in_range(tokens, first.span.start, c_after.end) {
            if let Some(c_before) = comma_before
                && !has_comment_in_range(tokens, c_before.end, first.span.start)
            {
                return vec![SourcePatch::replace(c_before.end..c_after.end, "")];
            }
            if !has_comment_in_range(tokens, c_after.end, next_start) {
                return vec![SourcePatch::replace(first.span.start..next_start, "")];
            }
            return vec![SourcePatch::replace(first.span.start..c_after.end, "")];
        }
        return delete_range_preserving_comments(source, tokens, first.span.start..c_after.end);
    }

    // Case 3: Deleted run reaches the final argument (`run_end + 1 == paren_args.len()` and `run_start > 0`).
    if let Some(c_before) = comma_before {
        let end_with_trailing_comma = comma_after.map_or(last.span.end, |c| c.end);
        if !has_comment_in_range(tokens, c_before.start, end_with_trailing_comma) {
            if comma_after.is_some() {
                return vec![SourcePatch::replace(
                    c_before.end..end_with_trailing_comma,
                    "",
                )];
            }
            return vec![SourcePatch::replace(c_before.start..last.span.end, "")];
        }
        return delete_range_preserving_comments(
            source,
            tokens,
            c_before.start..end_with_trailing_comma,
        );
    }

    delete_range_preserving_comments(source, tokens, first.span.start..last.span.end)
}

fn compute_call_arg_deletion_patches(
    source: &str,
    tokens: &[SyntaxToken],
    lparen: Span,
    rparen: Span,
    paren_args: &[Argument],
    del_idx: usize,
) -> Vec<SourcePatch> {
    let target = &paren_args[del_idx];
    let prev_end = if del_idx > 0 {
        paren_args[del_idx - 1].span.end
    } else {
        lparen.end
    };
    let next_start = paren_args
        .get(del_idx + 1)
        .map(|a| a.span.start)
        .unwrap_or(rparen.start);

    let comma_before = if del_idx > 0 {
        find_token_in_range(tokens, TokenKind::Comma, prev_end, target.span.start)
    } else {
        None
    };
    let comma_after = find_token_in_range(tokens, TokenKind::Comma, target.span.end, next_start);

    // Case 1: Only argument in parentheses (`foo(8)` -> `foo()`, or `foo(/* note */ 8,)` -> `foo(/* note */ )`).
    if paren_args.len() == 1 {
        let end = comma_after.map_or(target.span.end, |c| c.end);
        if !has_comment_in_range(tokens, lparen.end, rparen.start) {
            return vec![SourcePatch::replace(lparen.end..rparen.start, "")];
        }
        return delete_range_preserving_comments(source, tokens, target.span.start..end);
    }

    // Case 2: Deleting a non-final argument (`del_idx + 1 < paren_args.len()`).
    if del_idx + 1 < paren_args.len()
        && let Some(c_after) = comma_after
    {
        if has_comment_in_range(tokens, target.span.start, c_after.end) {
            return delete_range_preserving_comments(
                source,
                tokens,
                target.span.start..c_after.end,
            );
        }
        if let Some(c_before) = comma_before
            && !has_comment_in_range(tokens, c_before.end, target.span.start)
        {
            return vec![SourcePatch::replace(c_before.end..c_after.end, "")];
        }

        if !has_comment_in_range(tokens, c_after.end, next_start) {
            return vec![SourcePatch::replace(target.span.start..next_start, "")];
        }
        let bytes = source.as_bytes();
        let mut start = target.span.start;
        while start > lparen.end && matches!(bytes[start - 1], b' ' | b'\t') {
            start -= 1;
        }
        let mut end = c_after.end;
        while end < next_start && matches!(bytes[end], b' ' | b'\t') {
            end += 1;
        }
        if start > lparen.end && bytes[start - 1] == b'\n' {
            if end < next_start && bytes[end] == b'\r' {
                end += 1;
            }
            if end < next_start && bytes[end] == b'\n' {
                end += 1;
            }
            if !has_comment_in_range(tokens, start, end) {
                return vec![SourcePatch::replace(start..end, "")];
            }
        }
        return delete_range_preserving_comments(source, tokens, target.span.start..end);
    }

    // Case 3: Deleting the final argument (`del_idx + 1 == paren_args.len()` and `del_idx > 0`).
    if let Some(c_before) = comma_before {
        let end_with_trailing_comma = comma_after.map_or(target.span.end, |c| c.end);
        if !has_comment_in_range(tokens, c_before.start, end_with_trailing_comma) {
            if comma_after.is_some() {
                return vec![SourcePatch::replace(
                    c_before.end..end_with_trailing_comma,
                    "",
                )];
            }
            return vec![SourcePatch::replace(c_before.start..target.span.end, "")];
        }
        if let Some(c_after) = comma_after
            && !has_comment_in_range(tokens, target.span.start, c_after.end)
        {
            return vec![SourcePatch::replace(target.span.start..c_after.end, "")];
        }
        return delete_range_preserving_comments(
            source,
            tokens,
            c_before.start..end_with_trailing_comma,
        );
    }

    delete_range_preserving_comments(source, tokens, target.span.range())
}

/// Builds an [`EditPlan`] with `expected_generation`, `protected_spans`, AND a semantic
/// [`EditPostcondition`] that re-parses the patched HKS program, re-runs `bind_call_shape` across
/// all candidate `overloads`, verifies the winning `SignatureKey` did not change, and verifies
/// that every unedited `ParamId` still binds to its exact original expression text and slot kind
/// in the exact same relative evaluation order (Astra §4.7, §7.4 P0)!
#[allow(clippy::too_many_arguments)]
fn build_verified_call_edit(
    source: &str,
    source_generation: u64,
    chain_start_offset: usize,
    modifier_locator: Option<(&str, usize)>,
    call: &CallNodeView<'_>,
    overloads: &[InvocationVariantSchema],
    variant: &InvocationVariantSchema,
    bound: &BoundCall,
    paren_args: &[Argument],
    edited_params: &[ParamId],
    patches: Vec<SourcePatch>,
    protected_ranges: Vec<Range<usize>>,
    effective_channel_mask: Option<ChannelMask>,
) -> Result<PreparedSourceEdit, SessionError> {
    let mut plan = EditPlan::new(patches).with_expected_generation(source_generation);
    for range in dedup_non_overlapping_protected(protected_ranges, &plan.patches) {
        plan = plan
            .protect_span(source, range)
            .map_err(SessionError::EditPlan)?;
    }
    // Mandatory trivia protection (`P1-03`): protect EVERY comment token inside `( ... )` of the
    // edited call unconditionally (NEVER filtered through `dedup_non_overlapping_protected`) so
    // any accidental patch overlapping a comment fails loudly with `ProtectedSpanModified`!
    if let (Some(lp), Some(rp)) = (call.lparen_span, call.rparen_span)
        && lp.end <= rp.start
        && rp.start <= source.len()
    {
        let call_slice = &source[lp.end..rp.start];
        if call_slice.contains("//") || call_slice.contains("/*") {
            let sub_tree = SyntaxTree::parse(call_slice);
            for tok in &sub_tree.tokens {
                if is_comment_token(tok.kind) {
                    let abs_range = (lp.end + tok.span.start)..(lp.end + tok.span.end);
                    if !abs_range.is_empty()
                        && !plan.protected_spans.iter().any(|p| p.range == abs_range)
                    {
                        plan = plan
                            .protect_span(source, abs_range)
                            .map_err(SessionError::EditPlan)?;
                    }
                }
            }
        }
    }

    // Capture expected bindings for all UNEDITED formal parameters!
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum ExpectedParamBinding {
        ExplicitExpr(String),
        Omitted(BoundSlotKindTag),
        TrailingBlockText(String),
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum BoundSlotKindTag {
        Defaulted,
        ImplicitNone,
        OmittedNative,
    }

    let mut unedited_expectations: Vec<(ParamId, ExpectedParamBinding)> = Vec::new();
    let mut expected_eval_order: Vec<ParamId> = Vec::new();

    for &pidx in &bound.source_to_param {
        let pid = ParamId(u16::try_from(pidx.0).unwrap_or(u16::MAX));
        if !edited_params.contains(&pid) {
            expected_eval_order.push(pid);
        }
    }

    for (idx, slot) in bound.slots.iter().enumerate() {
        let pid = ParamId(u16::try_from(idx).unwrap_or(u16::MAX));
        if edited_params.contains(&pid) {
            continue;
        }
        let exp = match slot {
            BoundSlot::Explicit {
                source_arg_index, ..
            } => {
                let expr_text = paren_args[*source_arg_index]
                    .value
                    .span
                    .str_slice(source)
                    .to_owned();
                ExpectedParamBinding::ExplicitExpr(expr_text)
            }
            BoundSlot::Defaulted { .. } => {
                ExpectedParamBinding::Omitted(BoundSlotKindTag::Defaulted)
            }
            BoundSlot::ImplicitNone => {
                ExpectedParamBinding::Omitted(BoundSlotKindTag::ImplicitNone)
            }
            BoundSlot::OmittedNative => {
                ExpectedParamBinding::Omitted(BoundSlotKindTag::OmittedNative)
            }
            BoundSlot::TrailingCallable { span, .. } => {
                ExpectedParamBinding::TrailingBlockText(span.str_slice(source).to_owned())
            }
        };
        unedited_expectations.push((pid, exp));
    }

    let expected_sig = variant.signature.clone();
    let was_ambiguous = bind_best_overload_with_ambiguity(call, overloads)
        .map(|(_, _, amb)| amb)
        .unwrap_or(false);
    let overloads_owned = overloads.to_vec();
    let mod_loc_owned = modifier_locator.map(|(m, occ)| (m.to_owned(), occ));
    let pre_modifier_count = {
        let pre_tree = SyntaxTree::parse(source);
        pre_tree
            .ast
            .as_ref()
            .and_then(|p| count_modifiers_at_offset(p, chain_start_offset))
    };

    let postcondition: Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync> =
        Arc::new(move |_orig, patched| {
            let next_tree = SyntaxTree::parse(patched);
            if !next_tree.errors.is_empty() {
                return Err(format!(
                    "post-patch HKS syntax error: {}",
                    next_tree.errors[0].message
                ));
            }
            let Some(next_prog) = &next_tree.ast else {
                return Err("post-patch HKS AST missing".into());
            };

            if let Some(expected_mod_count) = pre_modifier_count
                && count_modifiers_at_offset(next_prog, chain_start_offset)
                    != Some(expected_mod_count)
            {
                return Err("post-patch fluent modifier count changed unexpectedly during argument edit".into());
            }

            let next_call = relocate_call_after_patch(
                next_prog,
                &next_tree.tokens,
                chain_start_offset,
                mod_loc_owned.as_ref().map(|(m, o)| (m.as_str(), *o)),
            )
            .ok_or_else(|| "unable to relocate patched call expression".to_owned())?;

            let (next_variant, next_bound, next_ambiguous) =
                bind_best_overload_with_ambiguity(&next_call, &overloads_owned)
                    .map_err(|e| format!("post-patch call failed bind_call_shape: {e}"))?;

            if next_ambiguous && !was_ambiguous {
                return Err(format!(
                    "post-patch call became ambiguous across multiple overloads on `{}`",
                    next_variant.signature
                ));
            }
            if next_variant.signature != expected_sig {
                return Err(format!(
                    "post-patch overload changed unexpectedly from `{}` to `{}`",
                    expected_sig, next_variant.signature
                ));
            }

            let (next_paren_args, _) =
                split_call_arguments(next_call.arguments, next_call.trailing_block);

            // Verify relative evaluation order of all unedited explicit parameters!
            let actual_eval_order: Vec<ParamId> = next_bound
                .source_to_param
                .iter()
                .map(|p| ParamId(u16::try_from(p.0).unwrap_or(u16::MAX)))
                .filter(|pid| {
                    unedited_expectations
                        .iter()
                        .any(|(u, exp)| u == pid && matches!(exp, ExpectedParamBinding::ExplicitExpr(_)))
                })
                .collect();
            if actual_eval_order != expected_eval_order {
                return Err(format!(
                    "post-patch evaluation order of unedited arguments shifted ({expected_eval_order:?} -> {actual_eval_order:?})"
                ));
            }

            for (pid, exp) in &unedited_expectations {
                let actual_slot = next_bound.slots.get(pid.index()).ok_or_else(|| {
                    format!("missing slot for {:?} after patch", pid)
                })?;
                match (exp, actual_slot) {
                    (
                        ExpectedParamBinding::ExplicitExpr(expected_text),
                        BoundSlot::Explicit {
                            source_arg_index, ..
                        },
                    ) => {
                        let actual_text = next_paren_args[*source_arg_index]
                            .value
                            .span
                            .str_slice(patched);
                        if actual_text != expected_text {
                            return Err(format!(
                                "unedited parameter {:?} changed from `{expected_text}` to `{actual_text}`",
                                pid
                            ));
                        }
                    }
                    (
                        ExpectedParamBinding::Omitted(BoundSlotKindTag::Defaulted),
                        BoundSlot::Defaulted { .. },
                    )
                    | (
                        ExpectedParamBinding::Omitted(BoundSlotKindTag::ImplicitNone),
                        BoundSlot::ImplicitNone,
                    )
                    | (
                        ExpectedParamBinding::Omitted(BoundSlotKindTag::OmittedNative),
                        BoundSlot::OmittedNative,
                    ) => {}
                    (
                        ExpectedParamBinding::TrailingBlockText(expected_block),
                        BoundSlot::TrailingCallable { span, .. },
                    ) => {
                        let actual_block = span.str_slice(patched);
                        if actual_block != expected_block {
                            return Err("unedited trailing callable block text changed".into());
                        }
                    }
                    _ => {
                        return Err(format!(
                            "unedited parameter {:?} changed binding state from `{exp:?}` to `{actual_slot:?}`",
                            pid
                        ));
                    }
                }
            }
            Ok(())
        });

    Ok(PreparedSourceEdit {
        plan,
        changed: true,
        effective_channel_mask,
        postcondition: Some(postcondition),
        pending_item_mutation: None,
    })
}

fn count_modifiers_at_offset(program: &Program, chain_start_offset: usize) -> Option<usize> {
    let mut all_exprs = Vec::new();
    for stmt in &program.statements {
        collect_exprs_in_stmt(stmt, &mut all_exprs);
    }
    let mut receiver_spans = BTreeSet::new();
    for expr in &all_exprs {
        if let ExprKind::Call { callee, .. } = &expr.kind
            && let ExprKind::Member { object, .. } = &callee.kind
            && matches!(object.kind, ExprKind::Call { .. })
        {
            receiver_spans.insert((object.span.start, object.span.end));
        }
    }
    let mut cursor = all_exprs.into_iter().find(|e| {
        matches!(e.kind, ExprKind::Call { .. })
            && e.span.start == chain_start_offset
            && !receiver_spans.contains(&(e.span.start, e.span.end))
    })?;
    let mut count = 0usize;
    while let ExprKind::Call { callee, .. } = &cursor.kind {
        if let ExprKind::Member { object, .. } = &callee.kind
            && matches!(object.kind, ExprKind::Call { .. })
        {
            count += 1;
            cursor = object.as_ref();
        } else {
            break;
        }
    }
    Some(count)
}

fn build_modifier_binding_postcondition(
    chain_start_offset: usize,
    method: &str,
    occurrence: usize,
    overloads: &[InvocationVariantSchema],
) -> Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync> {
    let method_owned = method.to_owned();
    let overloads_owned = overloads.to_vec();
    Arc::new(move |_orig, patched| {
        let next_tree = SyntaxTree::parse(patched);
        if !next_tree.errors.is_empty() {
            return Err(format!(
                "post-insert HKS syntax error: {}",
                next_tree.errors[0].message
            ));
        }
        let Some(next_prog) = &next_tree.ast else {
            return Err("post-insert HKS AST missing".into());
        };
        let next_call = relocate_call_after_patch(
            next_prog,
            &next_tree.tokens,
            chain_start_offset,
            Some((method_owned.as_str(), occurrence)),
        )
        .ok_or_else(|| format!("unable to relocate inserted `.{method_owned}` modifier"))?;
        bind_best_overload(&next_call, &overloads_owned)
            .map(|_| ())
            .map_err(|e| format!("inserted `.{method_owned}` failed bind_call_shape: {e}"))
    })
}

fn relocate_call_after_patch<'a>(
    program: &'a Program,
    tokens: &[SyntaxToken],
    chain_start_offset: usize,
    modifier_locator: Option<(&str, usize)>,
) -> Option<CallNodeView<'a>> {
    let mut all_exprs = Vec::new();
    for stmt in &program.statements {
        collect_exprs_in_stmt(stmt, &mut all_exprs);
    }

    let mut receiver_spans = BTreeSet::new();
    for expr in &all_exprs {
        if let ExprKind::Call { callee, .. } = &expr.kind
            && let ExprKind::Member { object, .. } = &callee.kind
            && matches!(object.kind, ExprKind::Call { .. })
        {
            receiver_spans.insert((object.span.start, object.span.end));
        }
    }

    let outer = all_exprs.into_iter().find(|e| {
        matches!(e.kind, ExprKind::Call { .. })
            && e.span.start == chain_start_offset
            && !receiver_spans.contains(&(e.span.start, e.span.end))
    })?;

    // Unwind chain unconditionally from `outer`.
    let mut rev_links: Vec<(&'a Expr, &'a str, &'a Expr, &'a [Argument], Option<&'a Block>)> =
        Vec::new();
    let mut cursor = outer;
    loop {
        let ExprKind::Call {
            callee,
            arguments,
            trailing_block,
            ..
        } = &cursor.kind
        else {
            return None;
        };
        if let ExprKind::Member { object, name } = &callee.kind
            && matches!(object.kind, ExprKind::Call { .. })
        {
            rev_links.push((
                cursor,
                name.as_str(),
                callee.as_ref(),
                arguments.as_slice(),
                trailing_block.as_ref(),
            ));
            cursor = object.as_ref();
            continue;
        }
        if let Some((target_method, target_occ)) = modifier_locator {
            let matching: Vec<_> = rev_links
                .into_iter()
                .rev()
                .filter(|(_, m, _, _, _)| *m == target_method)
                .collect();
            let &(link_expr, _, link_callee, link_args, link_tb) = matching.get(target_occ)?;
            return Some(build_call_node_view(
                link_expr,
                link_callee,
                link_args,
                link_tb,
                tokens,
            ));
        }
        return Some(build_call_node_view(
            cursor,
            callee,
            arguments,
            trailing_block.as_ref(),
            tokens,
        ));
    }
}

// ============================================================================
// `.{ ... }` Record & `PartialRecord` Patching + `EmptyContainerPolicy` (§5.5 P0!)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn plan_record_expand_write(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    call: &CallNodeView<'_>,
    variant: &InvocationVariantSchema,
    bound: &BoundCall,
    param: ParamId,
    schema_ref: &StructSchemaRef,
    schemas: &[PluginSchemaBundle],
    tail: &[PathSegment],
    property_schema: &PropertySchema,
    write: &LeafWrite,
    extra_protected: &[Range<usize>],
) -> Result<PreparedSourceEdit, SessionError> {
    let root_struct = find_struct_schema(schemas, schema_ref);
    let (paren_args, _) = split_call_arguments(call.arguments, call.trailing_block);

    match &bound.slots[param.index()] {
        BoundSlot::Explicit {
            source_arg_index,
            value_span,
            ..
        } => {
            let arg = &paren_args[*source_arg_index];
            if tail.is_empty() {
                let param_decl = variant.params.get(param.index()).ok_or_else(|| {
                    SessionError::SchemaError("RecordExpand param out of range".into())
                })?;
                let new_text = render_single_write_expr(
                    source,
                    call,
                    bound,
                    paren_args,
                    param,
                    param_decl,
                    property_schema,
                    schemas,
                    write,
                )?;
                if value_span.str_slice(source) == new_text {
                    return Ok(PreparedSourceEdit::unchanged(
                        EditPlan::default().with_expected_generation(source_generation),
                    ));
                }
                let mut plan = EditPlan::new(vec![SourcePatch::replace(
                    value_span.range(),
                    new_text,
                )])
                .with_expected_generation(source_generation);
                for sp in dedup_non_overlapping_protected(extra_protected.to_vec(), &plan.patches) {
                    plan = plan.protect_span(source, sp).map_err(SessionError::EditPlan)?;
                }
                return Ok(PreparedSourceEdit {
                    plan,
                    changed: true,
                    effective_channel_mask: None,
                    postcondition: None,
                    pending_item_mutation: None,
                });
            }

            if !matches!(
                arg.value.kind,
                ExprKind::StructLiteral(_) | ExprKind::TypedStructLiteral { .. }
            ) {
                return Err(SessionError::ReadOnlyProperty {
                    reason: "record parameter is driven by a runtime expression".into(),
                });
            }

            plan_hks_record_write(
                source,
                source_generation,
                tree,
                &arg.value,
                root_struct,
                schemas,
                tail,
                property_schema,
                write,
                extra_protected,
            )
        }
        BoundSlot::Defaulted { .. } | BoundSlot::ImplicitNone | BoundSlot::OmittedNative => {
            // Materialize a new `.{ ... }` argument on the call!
            let nl = detect_newline(source);
            let field_names = extract_record_field_names(tail)?;
            let leaf_text = render_record_leaf_write(write, property_schema, schemas)?;
            let record_text = format_nested_hks_record_snippet(&field_names, &leaf_text, "", nl);
            let Some(patch) = plan_insert_call_argument(
                source,
                &tree.tokens,
                call,
                variant,
                bound,
                paren_args,
                param,
                &record_text,
            )?
            else {
                return Ok(PreparedSourceEdit::unchanged(
                    EditPlan::default().with_expected_generation(source_generation),
                ));
            };
            let mut plan = EditPlan::new(vec![patch]).with_expected_generation(source_generation);
            for sp in dedup_non_overlapping_protected(extra_protected.to_vec(), &plan.patches) {
                plan = plan.protect_span(source, sp).map_err(SessionError::EditPlan)?;
            }
            Ok(PreparedSourceEdit {
                plan,
                changed: true,
                effective_channel_mask: None,
                postcondition: None,
                pending_item_mutation: None,
            })
        }
        BoundSlot::TrailingCallable { .. } => Err(SessionError::InvalidWrite(
            "RecordExpand cannot target trailing callable block".into(),
        )),
    }
}

#[allow(clippy::too_many_arguments)]
fn plan_record_expand_revert(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    chain_start_offset: usize,
    modifier_locator: Option<(&str, usize)>,
    call: &CallNodeView<'_>,
    overloads: &[InvocationVariantSchema],
    variant: &InvocationVariantSchema,
    bound: &BoundCall,
    param: ParamId,
    schema_ref: &StructSchemaRef,
    schemas: &[PluginSchemaBundle],
    tail: &[PathSegment],
    extra_protected: &[Range<usize>],
) -> Result<PreparedSourceEdit, SessionError> {
    let root_struct = find_struct_schema(schemas, schema_ref);
    let (paren_args, _) = split_call_arguments(call.arguments, call.trailing_block);
    let is_root_param_required = variant
        .params
        .get(param.index())
        .is_none_or(|p| !p.omission.is_omittable());

    let BoundSlot::Explicit {
        source_arg_index, ..
    } = &bound.slots[param.index()]
    else {
        return Ok(PreparedSourceEdit::unchanged(
            EditPlan::default().with_expected_generation(source_generation),
        ));
    };
    let arg = &paren_args[*source_arg_index];

    // If `tail` is empty and the root parameter itself is omittable, omit the argument; if required
    // (like `story.withInput`'s required `patch` parameter!), reset to `.{}` — NEVER `story.withInput()`!
    if tail.is_empty() {
        if is_root_param_required {
            if arg.value.span.str_slice(source).trim() == ".{}" {
                return Ok(PreparedSourceEdit::unchanged(
                    EditPlan::default().with_expected_generation(source_generation),
                ));
            }
            let mut plan = EditPlan::new(vec![SourcePatch::replace(
                arg.value.span.range(),
                ".{}".to_owned(),
            )])
            .with_expected_generation(source_generation);
            for sp in dedup_non_overlapping_protected(extra_protected.to_vec(), &plan.patches) {
                plan = plan.protect_span(source, sp).map_err(SessionError::EditPlan)?;
            }
            return Ok(PreparedSourceEdit {
                plan,
                changed: true,
                effective_channel_mask: None,
                postcondition: None,
                pending_item_mutation: None,
            });
        }
        let dummy_schema = PropertySchema::new("patch", ValueDomain::Struct(schema_ref.clone()));
        return plan_omit_call_argument(
            source,
            source_generation,
            tree,
            chain_start_offset,
            modifier_locator,
            call,
            overloads,
            variant,
            bound,
            paren_args,
            param,
            &dummy_schema,
            extra_protected,
        );
    }

    let preserve_root_container = is_root_param_required
        || root_struct.is_none_or(|s| {
            s.empty_container_policy == EmptyContainerPolicy::Preserve
                || s.semantics == RecordSemantics::ReplaceWithDefaults
        });

    if !preserve_root_container
        && let [PathSegment::Field(target_name) | PathSegment::RootProp(target_name)] = tail
        && let Some(fields) = struct_literal_fields(&arg.value)
        && fields.len() == 1
        && fields[0].name == *target_name
        && !has_comment_in_range(&tree.tokens, arg.value.span.start, arg.value.span.end)
    {
        let dummy_schema = PropertySchema::new("patch", ValueDomain::Struct(schema_ref.clone()));
        return plan_omit_call_argument(
            source,
            source_generation,
            tree,
            chain_start_offset,
            modifier_locator,
            call,
            overloads,
            variant,
            bound,
            paren_args,
            param,
            &dummy_schema,
            extra_protected,
        );
    }

    plan_hks_record_revert(
        source,
        source_generation,
        tree,
        &arg.value,
        root_struct,
        schemas,
        tail,
        true,
        extra_protected,
    )
}

#[allow(clippy::too_many_arguments)]
fn plan_hks_record_write(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    root_record_expr: &Expr,
    root_struct: Option<&StructSchema>,
    schemas: &[PluginSchemaBundle],
    segments: &[PathSegment],
    property_schema: &PropertySchema,
    write: &LeafWrite,
    extra_protected: &[Range<usize>],
) -> Result<PreparedSourceEdit, SessionError> {
    let field_chain = extract_record_field_names(segments)?;
    if field_chain.is_empty() {
        return Err(SessionError::InvalidWrite(
            "record write requires a field path".into(),
        ));
    }

    let nl = detect_newline(source);
    let leaf_text = render_record_leaf_write(write, property_schema, schemas)?;

    // Walk down existing `.{ ... }` `StructLiteral` nodes as far as fields exist.
    let mut cur_expr = root_record_expr;
    let mut depth = 0usize;
    let mut sibling_protected = extra_protected.to_vec();

    while depth < field_chain.len() {
        let fields = struct_literal_fields(cur_expr).ok_or_else(|| {
            SessionError::ReadOnlyProperty {
                reason: "intermediate record field is driven by an expression".into(),
            }
        })?;
        let target_key = &field_chain[depth];

        // Protect every untouched sibling field's value span (including `enabled: !isCutscene`!)
        // and every standalone comment inside this record!
        for sib in fields {
            if sib.name != *target_key {
                sibling_protected.push(sib.span.range());
            }
        }

        if let Some(found) = fields.iter().find(|f| f.name == *target_key) {
            if depth + 1 == field_chain.len() {
                if !is_static_literal_expr_for_schema(&found.value, property_schema)
                    && matches!(
                        write,
                        LeafWrite::SetLiteral(_) | LeafWrite::SelectVariant { .. }
                    )
                {
                    return Err(SessionError::ReadOnlyProperty {
                        reason: format!(
                            "record field `{target_key}` is driven by HKS expression `{}`; unbind or replace driver explicitly",
                            found.value.span.str_slice(source)
                        ),
                    });
                }
                // Leaf field exists -> surgical replacement of `found.value.span`!
                if found.value.span.str_slice(source) == leaf_text {
                    return Ok(PreparedSourceEdit::unchanged(
                        EditPlan::default().with_expected_generation(source_generation),
                    ));
                }
                let patches = vec![SourcePatch::replace(found.value.span.range(), leaf_text)];
                return build_protected_hks_record_plan(
                    source,
                    source_generation,
                    tree,
                    root_record_expr.span,
                    patches,
                    sibling_protected,
                    &[],
                );
            }
            cur_expr = &found.value;
            depth += 1;
        } else {
            break;
        }
    }

    // Insert missing `field_chain[depth]` (wrapping any deeper `field_chain[depth + 1..]` in `.{ ... }`)!
    let _ = root_struct;
    let fields = struct_literal_fields(cur_expr).ok_or_else(|| {
        SessionError::InvalidWrite("target container is not a `.{ ... }` record literal".into())
    })?;
    let (lbrace, rbrace) = find_record_braces(&tree.tokens, cur_expr.span).ok_or_else(|| {
        SessionError::InvalidWrite("missing `{ ... }` braces on record literal".into())
    })?;

    let is_multiline = source[lbrace.end..rbrace.start].contains('\n');
    let entry_indent = detect_hks_record_entry_indent(source, cur_expr.span, fields);
    let value_snippet = format_nested_hks_record_snippet(
        &field_chain[depth + 1..],
        &leaf_text,
        if is_multiline { &entry_indent } else { "" },
        nl,
    );
    let key_str = format_hson_key(&field_chain[depth], hiraku_script::hson::HsonKeyStyle::Ident);
    let patches = plan_hks_record_field_insert(
        source,
        &tree.tokens,
        lbrace,
        rbrace,
        fields,
        &key_str,
        &value_snippet,
        is_multiline,
        &entry_indent,
        nl,
    );

    build_protected_hks_record_plan(
        source,
        source_generation,
        tree,
        root_record_expr.span,
        patches,
        sibling_protected,
        &[],
    )
}

#[allow(clippy::too_many_arguments)]
fn plan_hks_record_revert(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    root_record_expr: &Expr,
    root_struct: Option<&StructSchema>,
    schemas: &[PluginSchemaBundle],
    segments: &[PathSegment],
    preserve_root_container: bool,
    extra_protected: &[Range<usize>],
) -> Result<PreparedSourceEdit, SessionError> {
    let _ = preserve_root_container;
    let field_chain = extract_record_field_names(segments)?;
    if field_chain.is_empty() {
        return Err(SessionError::InvalidWrite(
            "cannot revert root `.{ ... }` container directly".into(),
        ));
    }

    struct RecordLevel<'a> {
        container_expr: &'a Expr,
        fields: &'a [MapField],
        field_index: usize,
        map_field: &'a MapField,
        policy: EmptyContainerPolicy,
        is_required_complete: bool,
        required_default: Option<PropertyLiteral>,
    }

    let mut stack: Vec<RecordLevel<'_>> = Vec::new();
    let mut cur_expr = root_record_expr;
    let mut cur_struct = root_struct;
    let mut sibling_protected = extra_protected.to_vec();

    for (idx, field_name) in field_chain.iter().enumerate() {
        let fields = struct_literal_fields(cur_expr).ok_or_else(|| {
            SessionError::InvalidWrite("intermediate record field is not a `.{ ... }` literal".into())
        })?;
        let Some((field_index, map_field)) = fields
            .iter()
            .enumerate()
            .find(|(_, f)| f.name == *field_name)
        else {
            return Ok(PreparedSourceEdit::unchanged(
                EditPlan::default().with_expected_generation(source_generation),
            ));
        };

        for (s_idx, sib) in fields.iter().enumerate() {
            if s_idx != field_index {
                sibling_protected.push(sib.span.range());
            }
        }

        let field_meta = cur_struct.and_then(|s| s.field(field_name));
        let next_struct = field_meta.and_then(|fm| match &fm.property.domain {
            ValueDomain::Struct(sref) => find_struct_schema(schemas, sref),
            _ => None,
        });
        let policy = field_meta
            .map(|fm| resolve_container_policy(fm, next_struct))
            .unwrap_or(EmptyContainerPolicy::Preserve);
        let is_required_complete = cur_struct
            .is_some_and(|s| s.semantics == RecordSemantics::Complete)
            && field_meta.is_some_and(|f| f.required);
        let required_default = if is_required_complete {
            field_meta.and_then(|f| f.default_const.clone())
        } else {
            None
        };

        stack.push(RecordLevel {
            container_expr: cur_expr,
            fields,
            field_index,
            map_field,
            policy,
            is_required_complete,
            required_default,
        });

        if idx + 1 < field_chain.len() {
            cur_expr = &map_field.value;
            cur_struct = next_struct;
        }
    }

    // If leaf is a required field on a Complete struct, reset in-place to its default literal
    // (or reject omission if it declares no default!).
    if let Some(last) = stack.last()
        && last.is_required_complete
    {
        let Some(def_lit) = &last.required_default else {
            return Err(SessionError::InvalidWrite(format!(
                "required Complete struct field `{}` cannot be omitted without a default value",
                last.map_field.name
            )));
        };
        let dummy = PropertySchema::new(&last.map_field.name, ValueDomain::String);
        let formatted = format_hks_literal(def_lit, &dummy, None);
        if last.map_field.value.span.str_slice(source) == formatted {
            return Ok(PreparedSourceEdit::unchanged(
                EditPlan::default().with_expected_generation(source_generation),
            ));
        }
        return build_protected_hks_record_plan(
            source,
            source_generation,
            tree,
            root_record_expr.span,
            vec![SourcePatch::replace(
                last.map_field.value.span.range(),
                formatted,
            )],
            sibling_protected,
            &[],
        );
    }

    let mut delete_level = stack.len() - 1;
    while delete_level > 0 {
        let child_lvl = &stack[delete_level];
        let parent_lvl = &stack[delete_level - 1];
        let has_inner_comments = has_comment_in_range(
            &tree.tokens,
            parent_lvl.map_field.value.span.start,
            parent_lvl.map_field.value.span.end,
        );
        if child_lvl.fields.len() == 1
            && !parent_lvl.is_required_complete
            && parent_lvl.policy == EmptyContainerPolicy::PruneIfEquivalentToAbsent
            && !has_inner_comments
        {
            delete_level -= 1;
        } else {
            break;
        }
    }

    let target_lvl = &stack[delete_level];
    let (lbrace, rbrace) =
        find_record_braces(&tree.tokens, target_lvl.container_expr.span).ok_or_else(|| {
            SessionError::InvalidWrite("missing `{ ... }` braces on record literal".into())
        })?;
    let (del_range, inline_comment) = compute_hks_map_field_deletion_range(
        source,
        &tree.tokens,
        lbrace,
        rbrace,
        target_lvl.fields,
        target_lvl.field_index,
    );
    let mut allowed_comments = Vec::new();
    if let Some(c) = inline_comment {
        allowed_comments.push(c);
    }

    build_protected_hks_record_plan(
        source,
        source_generation,
        tree,
        root_record_expr.span,
        vec![SourcePatch::replace(del_range, "")],
        sibling_protected,
        &allowed_comments,
    )
}

fn compute_hks_map_field_deletion_range(
    source: &str,
    tokens: &[SyntaxToken],
    lbrace: Span,
    rbrace: Span,
    fields: &[MapField],
    field_idx: usize,
) -> (Range<usize>, Option<Range<usize>>) {
    let field = &fields[field_idx];
    let next_bound = fields
        .get(field_idx + 1)
        .map(|f| f.span.start)
        .unwrap_or(rbrace.start);
    let trailing_comma =
        find_token_in_range(tokens, TokenKind::Comma, field.span.end, next_bound);
    let entry_start = field.span.start;
    let entry_end = trailing_comma.map_or(field.span.end, |c| c.end);

    if fields.len() == 1
        && !source[lbrace.end..rbrace.start].contains('\n')
        && !has_comment_in_range(tokens, lbrace.end, rbrace.start)
    {
        return (lbrace.end..rbrace.start, None);
    }

    let bytes = source.as_bytes();
    let mut line_ws_start = entry_start;
    while line_ws_start > lbrace.end && matches!(bytes[line_ws_start - 1], b' ' | b'\t') {
        line_ws_start -= 1;
    }
    let starts_own_line = line_ws_start > lbrace.end && bytes[line_ws_start - 1] == b'\n';

    let mut cursor = entry_end;
    while cursor < rbrace.start && matches!(bytes[cursor], b' ' | b'\t') {
        cursor += 1;
    }
    let mut absorbed_inline_comment = None;
    if let Some(tok) = tokens.iter().find(|t| {
        is_comment_token(t.kind)
            && t.span.start == cursor
            && !source[t.span.range()].contains('\n')
    }) {
        let mut after_c = tok.span.end;
        while after_c < rbrace.start && matches!(bytes[after_c], b' ' | b'\t') {
            after_c += 1;
        }
        if after_c >= rbrace.start || matches!(bytes[after_c], b'\r' | b'\n') {
            cursor = after_c;
            absorbed_inline_comment = Some(tok.span.range());
        }
    }

    let ends_own_line = if cursor < rbrace.start && bytes[cursor] == b'\r' {
        if cursor + 1 < source.len() && bytes[cursor + 1] == b'\n' {
            Some(cursor + 2)
        } else {
            Some(cursor + 1)
        }
    } else if cursor < rbrace.start && bytes[cursor] == b'\n' {
        Some(cursor + 1)
    } else {
        None
    };

    if starts_own_line && let Some(after_nl) = ends_own_line {
        return (line_ws_start..after_nl, absorbed_inline_comment);
    }

    if trailing_comma.is_some() {
        let mut end = entry_end;
        while end < rbrace.start && matches!(bytes[end], b' ' | b'\t') {
            end += 1;
        }
        return (entry_start..end, None);
    }

    if field_idx > 0 {
        let prev = &fields[field_idx - 1];
        if let Some(prev_comma) =
            find_token_in_range(tokens, TokenKind::Comma, prev.span.end, entry_start)
            && !source[prev_comma.end..entry_start].contains('\n')
            && !has_comment_in_range(tokens, prev_comma.end, entry_start)
        {
            return (prev_comma.start..entry_end, None);
        }
    }

    (entry_start..entry_end, None)
}

#[allow(clippy::too_many_arguments)]
fn plan_hks_record_field_insert(
    source: &str,
    tokens: &[SyntaxToken],
    lbrace: Span,
    rbrace: Span,
    fields: &[MapField],
    key_str: &str,
    value_snippet: &str,
    is_multiline: bool,
    entry_indent: &str,
    nl: &str,
) -> Vec<SourcePatch> {
    if fields.is_empty() {
        if has_comment_in_range(tokens, lbrace.end, rbrace.start) {
            let parent_indent = line_indentation_at(source, lbrace.start);
            if is_multiline {
                let before_close = &source[lbrace.end..rbrace.start];
                if before_close.trim_end_matches([' ', '\t']).ends_with('\n') {
                    let close_indent_start =
                        rbrace.start - line_indentation_at(source, rbrace.start).len();
                    return vec![SourcePatch::insert(
                        close_indent_start,
                        format!("{entry_indent}{key_str}: {value_snippet}{nl}"),
                    )];
                }
                return vec![SourcePatch::insert(
                    rbrace.start,
                    format!("{nl}{entry_indent}{key_str}: {value_snippet}{nl}{parent_indent}"),
                )];
            }
            return vec![SourcePatch::insert(
                rbrace.start,
                format!(" {key_str}: {value_snippet} "),
            )];
        }
        if is_multiline {
            let parent_indent = line_indentation_at(source, lbrace.start);
            return vec![SourcePatch::replace(
                lbrace.end..rbrace.start,
                format!("{nl}{entry_indent}{key_str}: {value_snippet}{nl}{parent_indent}"),
            )];
        }
        return vec![SourcePatch::replace(
            lbrace.end..rbrace.start,
            format!(" {key_str}: {value_snippet} "),
        )];
    }

    let last = &fields[fields.len() - 1];
    let last_comma = find_token_in_range(tokens, TokenKind::Comma, last.span.end, rbrace.start);

    if is_multiline {
        let mut patches = Vec::new();
        if last_comma.is_none() {
            patches.push(SourcePatch::insert(last.span.end, ","));
        }
        let anchor_end = last_comma.map_or(last.span.end, |c| c.end);
        let bytes = source.as_bytes();
        let mut line_end = anchor_end;
        while line_end < rbrace.start && !matches!(bytes[line_end], b'\r' | b'\n') {
            line_end += 1;
        }
        let trailing = if last_comma.is_some() { "," } else { "" };
        patches.push(SourcePatch::insert(
            line_end,
            format!("{nl}{entry_indent}{key_str}: {value_snippet}{trailing}"),
        ));
        patches
    } else if let Some(c) = last_comma {
        vec![SourcePatch::insert(
            c.end,
            format!(" {key_str}: {value_snippet},"),
        )]
    } else {
        vec![SourcePatch::insert(
            last.span.end,
            format!(", {key_str}: {value_snippet}"),
        )]
    }
}

fn build_protected_hks_record_plan(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    record_span: Span,
    patches: Vec<SourcePatch>,
    mut protected: Vec<Range<usize>>,
    allowed_deleted_comments: &[Range<usize>],
) -> Result<PreparedSourceEdit, SessionError> {
    for tok in &tree.tokens {
        if is_comment_token(tok.kind)
            && tok.span.start >= record_span.start
            && tok.span.end <= record_span.end
            && !allowed_deleted_comments.contains(&tok.span.range())
        {
            protected.push(tok.span.range());
        }
    }
    let mut plan = EditPlan::new(patches).with_expected_generation(source_generation);
    for r in protected {
        if !r.is_empty() && !plan.protected_spans.iter().any(|p| p.range == r) {
            plan = plan.protect_span(source, r).map_err(SessionError::EditPlan)?;
        }
    }
    Ok(PreparedSourceEdit {
        plan,
        changed: true,
        effective_channel_mask: None,
        postcondition: None,
        pending_item_mutation: None,
    })
}

fn format_nested_hks_record_snippet(
    remaining_fields: &[String],
    leaf_text: &str,
    current_indent: &str,
    nl: &str,
) -> String {
    let Some((first, rest)) = remaining_fields.split_first() else {
        return leaf_text.to_owned();
    };
    let key = format_hson_key(first, hiraku_script::hson::HsonKeyStyle::Ident);
    if current_indent.is_empty() {
        let inner = format_nested_hks_record_snippet(rest, leaf_text, "", nl);
        format!(".{{ {key}: {inner} }}")
    } else {
        let child_indent = format!("{current_indent}    ");
        let inner = format_nested_hks_record_snippet(rest, leaf_text, &child_indent, nl);
        format!(".{{{nl}{child_indent}{key}: {inner}{nl}{current_indent}}}")
    }
}

fn render_record_leaf_write(
    write: &LeafWrite,
    property_schema: &PropertySchema,
    schemas: &[PluginSchemaBundle],
) -> Result<String, SessionError> {
    let _ = schemas;
    match write {
        LeafWrite::SetLiteral(lit) => {
            validate_literal_against_numeric_policy(lit, property_schema)?;
            encode_verified_hks_literal(lit, property_schema, None)
        }
        LeafWrite::SetDriverExpr {
            channel: None,
            expr_source,
            mode,
        } => format_driver_expression_without_param(expr_source, *mode, property_schema),
        LeafWrite::ClearDriver {
            channel: None,
            restore_literal,
        } => {
            validate_literal_against_numeric_policy(restore_literal, property_schema)?;
            encode_verified_hks_literal(restore_literal, property_schema, None)
        }
        LeafWrite::SelectVariant { variant, payload } => {
            let lit = PropertyLiteral::Enum {
                type_name: None,
                variant: variant.clone(),
                payload: payload.clone(),
            };
            Ok(format_hks_literal(&lit, property_schema, None))
        }
        _ => Err(SessionError::InvalidWrite(format!(
            "unsupported record field write `{write:?}`"
        ))),
    }
}

fn extract_record_field_names(segments: &[PathSegment]) -> Result<Vec<String>, SessionError> {
    let mut out = Vec::new();
    for seg in segments {
        match seg {
            PathSegment::Field(name) | PathSegment::RootProp(name) | PathSegment::MapKey(name) => {
                out.push(name.clone());
            }
            other => {
                return Err(SessionError::InvalidWrite(format!(
                    "unexpected segment `{other:?}` inside record path"
                )));
            }
        }
    }
    Ok(out)
}

fn struct_literal_fields(expr: &Expr) -> Option<&[MapField]> {
    match &expr.kind {
        ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => {
            Some(fields.as_slice())
        }
        _ => None,
    }
}

fn find_record_braces(tokens: &[SyntaxToken], span: Span) -> Option<(Span, Span)> {
    let lbrace = tokens
        .iter()
        .find(|t| t.kind == TokenKind::OpenBrace && t.span.start >= span.start && t.span.end <= span.end)?
        .span;
    let rbrace = tokens
        .iter()
        .rfind(|t| t.kind == TokenKind::CloseBrace && t.span.start >= lbrace.end && t.span.end <= span.end)?
        .span;
    Some((lbrace, rbrace))
}

fn detect_hks_record_entry_indent(source: &str, record_span: Span, fields: &[MapField]) -> String {
    if let Some(first) = fields.first() {
        let ind = line_indentation_at(source, first.span.start);
        if !ind.is_empty() {
            return ind;
        }
    }
    let base = line_indentation_at(source, record_span.start);
    format!("{base}    ")
}

// ============================================================================
// OrderedList (`.pose(...)`), ExclusiveGroup & Fluent Chain Helpers
// ============================================================================

fn verify_occurrence_item_identity(
    item_tracker: &StableItemTracker,
    doc: &super::types::DocumentId,
    target: &TargetId,
    method: &str,
    current_count: usize,
    occurrence: usize,
    path_stable_id: Option<StableItemId>,
    anchor_stable_id: Option<StableItemId>,
) -> Result<(), SessionError> {
    let _ = current_count;
    let expected = anchor_stable_id.or(path_stable_id);
    if let Some(exp_id) = expected {
        let actual = item_tracker
            .current_ids(doc, target, method)
            .and_then(|ids| ids.get(occurrence).copied());
        if actual != Some(exp_id) {
            return Err(SessionError::StaleItemIdentity {
                expected: exp_id,
                actual,
            });
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn plan_ordered_list_modifier_mutation(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    chain: &FluentChainView<'_>,
    inv_schema: &InvocationSchema,
    mod_schema: &FluentModifierSchema,
    address: &PropertyAddress,
    property_schema: &PropertySchema,
    write: &LeafWrite,
    anchor: Option<&EditAnchor>,
    item_tracker: &StableItemTracker,
) -> Result<PreparedSourceEdit, SessionError> {
    let method = mod_schema.method_name.as_str();
    let matching: Vec<(usize, &FluentLinkView<'_>)> = chain
        .modifiers
        .iter()
        .enumerate()
        .filter(|(_, m)| m.method_name == method)
        .collect();

    match write {
        LeafWrite::InsertListItem { index, value } => {
            let mut dummy_mask = None;
            let Some(rendered) = render_new_modifier_call(
                mod_schema,
                &[],
                &[],
                property_schema,
                &LeafWrite::SetLiteral(value.clone()),
                &mut dummy_mask,
            )?
            else {
                return Ok(PreparedSourceEdit::unchanged(
                    EditPlan::default().with_expected_generation(source_generation),
                ));
            };
            let idx = index.unwrap_or(matching.len()).min(matching.len());
            let (insert_at, prefix) = if matching.is_empty() {
                choose_modifier_insertion_point(source, chain, inv_schema, mod_schema)
            } else if idx < matching.len() {
                let target_link = matching[idx].1;
                let sep = &source[target_link.preceding_end..target_link.dot_span.start];
                (target_link.preceding_end, sep.to_owned())
            } else {
                let last_link = matching[matching.len() - 1].1;
                let sep = &source[last_link.preceding_end..last_link.dot_span.start];
                (last_link.call.call_span.end, sep.to_owned())
            };

            let extra_protected = collect_all_chain_call_spans_for_insertion(chain, insert_at);
            let mut plan = EditPlan::new(vec![SourcePatch::insert(
                insert_at,
                format!("{prefix}{rendered}"),
            )])
            .with_expected_generation(source_generation);
            for sp in extra_protected {
                plan = plan.protect_span(source, sp).map_err(SessionError::EditPlan)?;
            }
            let postcondition =
                build_modifier_binding_postcondition(chain.full_span.start, method, idx, &mod_schema.overloads);
            Ok(PreparedSourceEdit {
                plan,
                changed: true,
                effective_channel_mask: None,
                postcondition: Some(postcondition),
                pending_item_mutation: Some(PendingItemMutation::Insert {
                    doc: address.document.clone(),
                    target: address.target.clone(),
                    key: method.to_owned(),
                    initial_len: matching.len(),
                    index: idx,
                }),
            })
        }
        LeafWrite::RemoveListItem {
            index,
            expected_item_id,
        } => {
            verify_occurrence_item_identity(
                item_tracker,
                &address.document,
                &address.target,
                method,
                matching.len(),
                *index,
                *expected_item_id,
                anchor.and_then(|a| a.stable_item_id),
            )?;
            let &(link_idx, link) = matching.get(*index).ok_or_else(|| {
                SessionError::InvalidWrite(format!(
                    "RemoveListItem index {index} out of bounds for `.{method}` (len {})",
                    matching.len()
                ))
            })?;
            let del_range = compute_fluent_link_removal_range(source, &tree.tokens, link);
            let extra_protected =
                collect_chain_protected_spans_for_deleted_link(chain, link_idx, &del_range);
            let mut plan = EditPlan::new(vec![SourcePatch::replace(del_range, "")])
                .with_expected_generation(source_generation);
            for sp in extra_protected {
                plan = plan.protect_span(source, sp).map_err(SessionError::EditPlan)?;
            }
            Ok(PreparedSourceEdit {
                plan,
                changed: true,
                effective_channel_mask: None,
                postcondition: None,
                pending_item_mutation: Some(PendingItemMutation::Remove {
                    doc: address.document.clone(),
                    target: address.target.clone(),
                    key: method.to_owned(),
                    initial_len: matching.len(),
                    index: *index,
                }),
            })
        }
        LeafWrite::MoveListItem {
            from,
            to,
            expected_item_id,
        } => {
            verify_occurrence_item_identity(
                item_tracker,
                &address.document,
                &address.target,
                method,
                matching.len(),
                *from,
                *expected_item_id,
                anchor.and_then(|a| a.stable_item_id),
            )?;
            if *from >= matching.len() || *to >= matching.len() {
                return Err(SessionError::InvalidWrite(format!(
                    "MoveListItem ({from} -> {to}) out of bounds for `.{method}` (len {})",
                    matching.len()
                )));
            }
            if from == to {
                return Ok(PreparedSourceEdit::unchanged(
                    EditPlan::default().with_expected_generation(source_generation),
                ));
            }
            let mut link_texts: Vec<&str> = matching
                .iter()
                .map(|(_, l)| &source[l.dot_span.start..l.call.call_span.end])
                .collect();
            let moved = link_texts.remove(*from);
            link_texts.insert(*to, moved);

            let mut patches = Vec::with_capacity(matching.len());
            for ((_, link), replacement) in matching.iter().zip(link_texts) {
                let cur = &source[link.dot_span.start..link.call.call_span.end];
                if cur != replacement {
                    patches.push(SourcePatch::replace(
                        link.dot_span.start..link.call.call_span.end,
                        replacement.to_owned(),
                    ));
                }
            }
            let mut plan = EditPlan::new(patches).with_expected_generation(source_generation);
            plan = plan
                .protect_span(source, chain.root.call_span.range())
                .map_err(SessionError::EditPlan)?;
            Ok(PreparedSourceEdit {
                plan,
                changed: true,
                effective_channel_mask: None,
                postcondition: None,
                pending_item_mutation: Some(PendingItemMutation::Move {
                    doc: address.document.clone(),
                    target: address.target.clone(),
                    key: method.to_owned(),
                    initial_len: matching.len(),
                    from: *from,
                    to: *to,
                }),
            })
        }
        _ => Err(SessionError::InvalidWrite(
            "unexpected write variant in plan_ordered_list_modifier_mutation".into(),
        )),
    }
}

fn find_all_exclusive_group_peers<'a, 'b>(
    chain: &'a FluentChainView<'b>,
    inv_schema: &InvocationSchema,
    group_name: &str,
) -> Vec<(usize, &'a FluentLinkView<'b>)> {
    chain
        .modifiers
        .iter()
        .enumerate()
        .filter(|(_, link)| {
            inv_schema.fluent_modifier(&link.method_name).is_some_and(|ms| {
                matches!(&ms.cardinality, FluentCardinality::ExclusiveGroup(g) if g == group_name)
            })
        })
        .collect()
}

fn collect_chain_protected_spans_excluding_links(
    chain: &FluentChainView<'_>,
    excluded_indices: &[usize],
    patches: &[SourcePatch],
) -> Vec<Range<usize>> {
    let mut raw = vec![chain.root.call_span.range()];
    for (idx, link) in chain.modifiers.iter().enumerate() {
        if !excluded_indices.contains(&idx) {
            raw.push(link.dot_span.start..link.call.call_span.end);
        }
    }
    dedup_non_overlapping_protected(raw, patches)
}

fn plan_remove_exclusive_group_peers(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    chain: &FluentChainView<'_>,
    inv_schema: &InvocationSchema,
    group_name: &str,
) -> Result<PreparedSourceEdit, SessionError> {
    let peers = find_all_exclusive_group_peers(chain, inv_schema, group_name);
    if peers.is_empty() {
        return Ok(PreparedSourceEdit::unchanged(
            EditPlan::default().with_expected_generation(source_generation),
        ));
    }
    let mut patches = Vec::with_capacity(peers.len());
    let mut excluded = Vec::with_capacity(peers.len());
    for &(peer_idx, peer_link) in &peers {
        let dr = compute_fluent_link_removal_range(source, &tree.tokens, peer_link);
        patches.push(SourcePatch::replace(dr, ""));
        excluded.push(peer_idx);
    }
    let mut plan = EditPlan::new(patches).with_expected_generation(source_generation);
    for sp in collect_chain_protected_spans_excluding_links(chain, &excluded, &plan.patches) {
        plan = plan.protect_span(source, sp).map_err(SessionError::EditPlan)?;
    }
    Ok(PreparedSourceEdit {
        plan,
        changed: true,
        effective_channel_mask: None,
        postcondition: None,
        pending_item_mutation: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn plan_select_exclusive_group_member(
    source: &str,
    source_generation: u64,
    tree: &SyntaxTree,
    chain: &FluentChainView<'_>,
    inv_schema: &InvocationSchema,
    schemas: &[PluginSchemaBundle],
    group_name: &str,
    selected_method: &str,
) -> Result<PreparedSourceEdit, SessionError> {
    let target_mod = inv_schema
        .fluent_modifiers
        .iter()
        .find(|m| {
            m.method_name == selected_method
                && matches!(&m.cardinality, FluentCardinality::ExclusiveGroup(g) if g == group_name)
        })
        .ok_or_else(|| {
            SessionError::SchemaError(format!(
                "unknown member `.{selected_method}` in ExclusiveGroup `{group_name}`"
            ))
        })?;

    let peers = find_all_exclusive_group_peers(chain, inv_schema, group_name);
    if peers.len() == 1 && peers[0].1.method_name == selected_method {
        return Ok(PreparedSourceEdit::unchanged(
            EditPlan::default().with_expected_generation(source_generation),
        ));
    }

    let rendered = render_default_exclusive_member_call(target_mod, schemas)?;
    if let Some(&(last_idx, last_link)) = peers.last() {
        let mut patches = Vec::with_capacity(peers.len());
        let mut excluded = Vec::with_capacity(peers.len());
        for &(earlier_idx, earlier_link) in &peers[..peers.len() - 1] {
            let dr = compute_fluent_link_removal_range(source, &tree.tokens, earlier_link);
            patches.push(SourcePatch::replace(dr, ""));
            excluded.push(earlier_idx);
        }
        if last_link.method_name != selected_method {
            let replace_range = last_link.dot_span.start..last_link.call.call_span.end;
            patches.push(SourcePatch::replace(replace_range, rendered));
            excluded.push(last_idx);
        }
        let mut plan = EditPlan::new(patches).with_expected_generation(source_generation);
        for sp in collect_chain_protected_spans_excluding_links(chain, &excluded, &plan.patches) {
            plan = plan.protect_span(source, sp).map_err(SessionError::EditPlan)?;
        }
        let postcondition = build_modifier_binding_postcondition(
            chain.full_span.start,
            selected_method,
            0,
            &target_mod.overloads,
        );
        return Ok(PreparedSourceEdit {
            plan,
            changed: true,
            effective_channel_mask: None,
            postcondition: Some(postcondition),
            pending_item_mutation: None,
        });
    }

    let (insert_at, prefix) =
        choose_modifier_insertion_point(source, chain, inv_schema, target_mod);
    let extra_protected = collect_all_chain_call_spans_for_insertion(chain, insert_at);
    let mut plan = EditPlan::new(vec![SourcePatch::insert(
        insert_at,
        format!("{prefix}{rendered}"),
    )])
    .with_expected_generation(source_generation);
    for sp in extra_protected {
        plan = plan.protect_span(source, sp).map_err(SessionError::EditPlan)?;
    }
    let postcondition = build_modifier_binding_postcondition(
        chain.full_span.start,
        selected_method,
        0,
        &target_mod.overloads,
    );
    Ok(PreparedSourceEdit {
        plan,
        changed: true,
        effective_channel_mask: None,
        postcondition: Some(postcondition),
        pending_item_mutation: None,
    })
}

fn choose_modifier_insertion_point(
    source: &str,
    chain: &FluentChainView<'_>,
    inv_schema: &InvocationSchema,
    new_mod: &FluentModifierSchema,
) -> (usize, String) {
    // Insert before any terminal modifier (like `.await()` or `is_terminal == true`) and before
    // higher-order non-terminal modifiers when orders are monotonic.
    for link in &chain.modifiers {
        let existing_meta = inv_schema.fluent_modifier(&link.method_name);
        let is_terminal = link.method_name == "await"
            || existing_meta.is_some_and(|m| m.is_terminal);
        let higher_order = new_mod.cardinality != FluentCardinality::Sequential
            && !new_mod.is_terminal
            && existing_meta.is_some_and(|m| !m.is_terminal && m.order > new_mod.order);
        if is_terminal || higher_order {
            let trivia = &source[link.preceding_end..link.dot_span.start];
            let prefix = if trivia.chars().all(|c| c.is_whitespace()) {
                trivia.to_owned()
            } else {
                String::new()
            };
            return (link.preceding_end, prefix);
        }
    }

    // Append after the last existing modifier (or right after `chain.root.call_span.end` — which
    // for UI blocks like `button(idx) { text(lbl) }` is right after `}`!).
    if let Some(last) = chain.modifiers.last() {
        let trivia = &source[last.preceding_end..last.dot_span.start];
        let prefix = if trivia.chars().all(|c| c.is_whitespace()) {
            trivia.to_owned()
        } else {
            String::new()
        };
        (last.call.call_span.end, prefix)
    } else {
        (chain.root.call_span.end, String::new())
    }
}

fn render_default_exclusive_member_call(
    mod_schema: &FluentModifierSchema,
    schemas: &[PluginSchemaBundle],
) -> Result<String, SessionError> {
    let variant = mod_schema.overloads.first().ok_or_else(|| {
        SessionError::SchemaError(format!(
            "FluentModifierSchema `.{}` has no overloads",
            mod_schema.method_name
        ))
    })?;
    if variant.params.is_empty() {
        return Ok(format!(".{}()", mod_schema.method_name));
    }
    let mut rendered_args = Vec::new();
    for (p_idx, p_decl) in variant.params.iter().enumerate() {
        if p_decl.omission.is_omittable() || p_decl.is_trailing_callable {
            continue;
        }
        let pid = ParamId(u16::try_from(p_idx).unwrap_or(u16::MAX));
        rendered_args.push(seed_required_param_expr(variant, pid, p_decl, schemas)?);
    }
    Ok(format!(
        ".{}({})",
        mod_schema.method_name,
        rendered_args.join(", ")
    ))
}

fn render_new_modifier_call(
    mod_schema: &FluentModifierSchema,
    schemas: &[PluginSchemaBundle],
    tail: &[PathSegment],
    property_schema: &PropertySchema,
    write: &LeafWrite,
    effective_mask: &mut Option<ChannelMask>,
) -> Result<Option<String>, SessionError> {
    let variant = mod_schema.overloads.first().ok_or_else(|| {
        SessionError::SchemaError(format!(
            "FluentModifierSchema `.{}` has no overloads",
            mod_schema.method_name
        ))
    })?;

    if variant.params.is_empty() {
        return Ok(Some(format!(".{}()", mod_schema.method_name)));
    }

    let prop_id = resolve_modifier_prop_id(mod_schema, tail);
    let projected = variant
        .projections
        .iter()
        .find(|p| p.property.id == prop_id)
        .or_else(|| variant.projections.first())
        .ok_or_else(|| {
            SessionError::SchemaError(format!(
                "FluentModifierSchema `.{}` has no projected properties",
                mod_schema.method_name
            ))
        })?;

    // Build explicit parameter values keyed by formal `ParamId.index()` across `variant.params` so
    // multi-projection modifiers (such as `.colorGrade(r, g, b, a, brightness = 0.0, contrast = 0.0)`)
    // emit every required preceding formal parameter and label any skipped optional parameter!
    let mut param_exprs: Vec<Option<String>> = vec![None; variant.params.len()];

    match &projected.projection {
        ArgProjection::Single { param } => {
            let param_decl = &variant.params[param.index()];
            let val_text = match write {
                LeafWrite::SetLiteral(lit) => {
                    validate_literal_against_numeric_policy(lit, property_schema)?;
                    encode_verified_hks_literal(lit, property_schema, None)?
                }
                LeafWrite::SetDriverExpr {
                    expr_source, mode, ..
                } => format_driver_expression(expr_source, *mode, param_decl, property_schema)?,
                LeafWrite::SelectVariant { variant: v, payload } => {
                    let lit = PropertyLiteral::Enum {
                        type_name: None,
                        variant: v.clone(),
                        payload: payload.clone(),
                    };
                    format_hks_literal(&lit, property_schema, None)
                }
                LeafWrite::ClearDriver {
                    restore_literal, ..
                } => encode_verified_hks_literal(restore_literal, property_schema, None)?,
                _ => {
                    return Err(SessionError::InvalidWrite(format!(
                        "unsupported lazy modifier write `{write:?}`"
                    )));
                }
            };
            param_exprs[param.index()] = Some(val_text);
        }
        ArgProjection::Composite { channels } => {
            let (req_mask, req_vals) =
                extract_composite_channel_request(write, channels.len(), property_schema)?;
            let mask = req_mask & ChannelMask::first_n(channels.len());
            *effective_mask = Some(mask);
            if mask.is_empty() {
                return Ok(None);
            }
            let want_int = is_integer_composite(variant, channels, property_schema);
            for (idx, ch_proj) in channels.iter().enumerate() {
                let is_selected = u8::try_from(idx).is_ok_and(|c| mask.contains(c));
                let param_decl = &variant.params[ch_proj.param.index()];
                if !is_selected && param_decl.omission.is_omittable() {
                    continue;
                }
                let ch_is_int =
                    param_decl.domain.is_integer_only() || param_decl.type_name == "Int" || want_int;
                let ch_policy = ch_proj.numeric.as_ref().or(property_schema.numeric.as_ref());
                let num = if is_selected && let Some(&v) = req_vals.get(idx) {
                    v
                } else if let Some(def_num) =
                    param_decl.omission.default_const().and_then(PropertyLiteral::as_number)
                {
                    def_num
                } else {
                    clamp_or_validate_numeric_seed(
                        ch_proj.suggested_seed,
                        ch_is_int,
                        &ch_proj.channel_label,
                        ch_policy,
                    )?
                };
                validate_single_numeric_with_policy(
                    num,
                    ch_is_int,
                    &ch_proj.channel_label,
                    ch_policy,
                )?;
                param_exprs[ch_proj.param.index()] =
                    Some(format_hks_numeric(num, want_int, property_schema));
            }
        }
        ArgProjection::RecordExpand { param, .. } => {
            let sub_tail = strip_leading_modifier_prop(mod_schema, tail);
            let fields = extract_record_field_names(sub_tail)?;
            let leaf = render_record_leaf_write(write, property_schema, schemas)?;
            let rec = format_nested_hks_record_snippet(&fields, &leaf, "", "\n");
            param_exprs[param.index()] = Some(rec);
        }
    }

    // Populate any remaining REQUIRED formal parameters from their covering projection's seed/default!
    for (p_idx, p_decl) in variant.params.iter().enumerate() {
        if param_exprs[p_idx].is_some() || p_decl.omission.is_omittable() || p_decl.is_trailing_callable
        {
            continue;
        }
        let pid = ParamId(u16::try_from(p_idx).unwrap_or(u16::MAX));
        param_exprs[p_idx] = Some(seed_required_param_expr(variant, pid, p_decl, schemas)?);
    }

    // Emit contiguous positional prefix followed by declaration-ordered labeled suffix!
    let mut rendered_args = Vec::new();
    let mut saw_omitted = false;
    for (p_idx, maybe_val) in param_exprs.into_iter().enumerate() {
        match maybe_val {
            Some(val_str) => {
                if saw_omitted {
                    let ext_label = &variant.params[p_idx].names.external_label;
                    rendered_args.push(format!("{ext_label}: {val_str}"));
                } else {
                    rendered_args.push(val_str);
                }
            }
            None => {
                saw_omitted = true;
            }
        }
    }

    Ok(Some(format!(
        ".{}({})",
        mod_schema.method_name,
        rendered_args.join(", ")
    )))
}

fn clamp_or_validate_numeric_seed(
    raw_seed: f64,
    want_int: bool,
    prop_id: &str,
    policy: Option<&hiraku_schema::NumericPolicy>,
) -> Result<NumericLiteral, SessionError> {
    let mut v = if raw_seed.is_finite() { raw_seed } else { 0.0 };
    if let Some(pol) = policy {
        let mut lo: Option<f64> = pol.authoring.hard_min;
        let mut hi: Option<f64> = pol.authoring.hard_max;
        if let Some(c) = &pol.runtime_contract {
            if let Some(c_min) = c.min {
                lo = Some(lo.map_or(c_min, |l| l.max(c_min)));
            }
            if let Some(c_max) = c.max {
                hi = Some(hi.map_or(c_max, |h| h.min(c_max)));
            }
        }
        if let (Some(l), Some(h)) = (lo, hi)
            && l > h
        {
            return Err(SessionError::InvalidWrite(format!(
                "cannot synthesize valid numeric seed for `{prop_id}`: min {l} > max {h}"
            )));
        }
        if let Some(l) = lo
            && v < l
        {
            v = l;
        }
        if let Some(h) = hi
            && v > h
        {
            v = h;
        }
    }
    let candidate = if want_int {
        NumericLiteral::Int(v.round() as i64)
    } else {
        NumericLiteral::Float(v)
    };
    if validate_single_numeric_with_policy(candidate, want_int, prop_id, policy).is_ok() {
        return Ok(candidate);
    }
    if want_int {
        for alt in [v.ceil() as i64, v.floor() as i64, 1, 0] {
            let alt_lit = NumericLiteral::Int(alt);
            if validate_single_numeric_with_policy(alt_lit, true, prop_id, policy).is_ok() {
                return Ok(alt_lit);
            }
        }
    } else {
        for alt in [1.0, 0.0] {
            let alt_lit = NumericLiteral::Float(alt);
            if validate_single_numeric_with_policy(alt_lit, false, prop_id, policy).is_ok() {
                return Ok(alt_lit);
            }
        }
    }
    validate_single_numeric_with_policy(candidate, want_int, prop_id, policy)?;
    Ok(candidate)
}

fn seed_required_param_expr(
    variant: &InvocationVariantSchema,
    pid: ParamId,
    p_decl: &ParamDecl,
    schemas: &[PluginSchemaBundle],
) -> Result<String, SessionError> {
    let covering_proj = variant
        .projections
        .iter()
        .find(|p| p.projection.covers_param(pid));
    if let Some(proj) = covering_proj {
        if let ArgProjection::Composite { channels } = &proj.projection
            && let Some(ch) = channels.iter().find(|c| c.param == pid)
        {
            let want_int = p_decl.domain.is_integer_only() || p_decl.type_name == "Int";
            let ch_policy = ch.numeric.as_ref().or(proj.property.numeric.as_ref());
            let clamped = clamp_or_validate_numeric_seed(
                ch.suggested_seed,
                want_int,
                &ch.channel_label,
                ch_policy,
            )?;
            return Ok(format_hks_numeric(clamped, want_int, &proj.property));
        }
        if let Some(seed) = &proj.property.meta.suggested_value {
            if matches!(seed, PropertyLiteral::String(s) if s.is_empty())
                && matches!(
                    proj.property.subtype,
                    PropertySubType::AssetPath(_)
                        | PropertySubType::CatalogSymbol(_)
                        | PropertySubType::ScopedCatalog(_)
                )
            {
                return Err(SessionError::InvalidWrite(format!(
                    "cannot auto-seed required asset/catalog parameter `{}` with empty string",
                    p_decl.names.external_label
                )));
            }
            validate_literal_against_numeric_policy(seed, &proj.property)?;
            return encode_verified_hks_literal(seed, &proj.property, None);
        }
    }
    let proj_policy = covering_proj.and_then(|p| p.property.numeric.as_ref());
    let dummy = PropertySchema::new(&p_decl.names.external_label, p_decl.domain.clone());
    match &p_decl.domain {
        ValueDomain::Bool => Ok("false".into()),
        ValueDomain::Int => {
            let num = clamp_or_validate_numeric_seed(
                0.0,
                true,
                &p_decl.names.external_label,
                proj_policy,
            )?;
            Ok(format_hks_numeric(num, true, &dummy))
        }
        ValueDomain::Float => {
            let num = clamp_or_validate_numeric_seed(
                0.0,
                false,
                &p_decl.names.external_label,
                proj_policy,
            )?;
            Ok(format_hks_numeric(num, false, &dummy))
        }
        ValueDomain::String => Err(SessionError::InvalidWrite(format!(
            "cannot auto-seed required string parameter `{}` with empty string without suggested_value",
            p_decl.names.external_label
        ))),
        ValueDomain::Enum(eref) => {
            if let Some(es) = find_enum_schema(schemas, eref)
                && let Some(first_var) = es.variants.first()
                && first_var.is_unit()
            {
                return Ok(format!(".{}", first_var.name));
            }
            Err(SessionError::InvalidWrite(format!(
                "cannot auto-seed required enum parameter `{}` without suggested_value",
                p_decl.names.external_label
            )))
        }
        ValueDomain::Struct(_) | ValueDomain::Map { .. } => Ok(".{}".into()),
        ValueDomain::List { .. } => Ok("[]".into()),
        ValueDomain::Optional(_) => Ok("null".into()),
        ValueDomain::VecN { dim, scalar } => {
            let zero = if matches!(scalar, ScalarKind::Float) {
                "0.0"
            } else {
                "0"
            };
            let parts = vec![zero; usize::from(*dim)];
            Ok(format!("({})", parts.join(", ")))
        }
        ValueDomain::Color => {
            let _ = dummy;
            Ok("(255, 255, 255, 255)".into())
        }
        ValueDomain::Dimension => Ok("0".into()),
        ValueDomain::Union { .. } => Err(SessionError::InvalidWrite(format!(
            "cannot auto-seed required union parameter `{}` without suggested_value",
            p_decl.names.external_label
        ))),
    }
}

fn compute_fluent_link_removal_range(
    source: &str,
    tokens: &[SyntaxToken],
    link: &FluentLinkView<'_>,
) -> Range<usize> {
    if !has_comment_in_range(tokens, link.preceding_end, link.dot_span.start) {
        return link.preceding_end..link.call.call_span.end;
    }
    // Preserve any comments between `preceding_end` and `dot_span.start`, removing only horizontal
    // indentation on `dot_span`'s own line through `call_span.end`!
    let bytes = source.as_bytes();
    let mut start = link.dot_span.start;
    while start > link.preceding_end && matches!(bytes[start - 1], b' ' | b'\t') {
        start -= 1;
    }
    start..link.call.call_span.end
}

fn count_occurrence_up_to(chain: &FluentChainView<'_>, method: &str, link_idx: usize) -> usize {
    chain.modifiers[..link_idx]
        .iter()
        .filter(|m| m.method_name == method)
        .count()
}

fn collect_chain_protected_spans_excluding_root(chain: &FluentChainView<'_>) -> Vec<Range<usize>> {
    let mut out = Vec::with_capacity(chain.modifiers.len());
    for link in &chain.modifiers {
        out.push(link.dot_span.start..link.call.call_span.end);
    }
    out
}

fn collect_chain_protected_spans_excluding_link(
    chain: &FluentChainView<'_>,
    excluded_idx: usize,
) -> Vec<Range<usize>> {
    let mut out = vec![chain.root.call_span.range()];
    for (idx, link) in chain.modifiers.iter().enumerate() {
        if idx != excluded_idx {
            out.push(link.dot_span.start..link.call.call_span.end);
        }
    }
    out
}

fn collect_chain_protected_spans_for_deleted_link(
    chain: &FluentChainView<'_>,
    deleted_idx: usize,
    del_range: &Range<usize>,
) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    if chain.root.call_span.end <= del_range.start {
        out.push(chain.root.call_span.range());
    }
    for (idx, link) in chain.modifiers.iter().enumerate() {
        if idx != deleted_idx {
            let r = link.dot_span.start..link.call.call_span.end;
            if r.end <= del_range.start || r.start >= del_range.end {
                out.push(r);
            }
        }
    }
    out
}

fn collect_all_chain_call_spans_for_insertion(
    chain: &FluentChainView<'_>,
    insert_at: usize,
) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    if chain.root.call_span.end <= insert_at {
        out.push(chain.root.call_span.range());
    }
    for link in &chain.modifiers {
        let r = link.dot_span.start..link.call.call_span.end;
        if r.end <= insert_at || r.start >= insert_at {
            out.push(r);
        }
    }
    out
}

fn collect_unedited_call_spans(
    call: &CallNodeView<'_>,
    bound: &BoundCall,
    paren_args: &[Argument],
    edited_params: &[ParamId],
) -> Vec<Range<usize>> {
    let mut out = vec![call.callee.span.range()];
    for (idx, slot) in bound.slots.iter().enumerate() {
        let pid = ParamId(u16::try_from(idx).unwrap_or(u16::MAX));
        if edited_params.contains(&pid) {
            continue;
        }
        if let BoundSlot::Explicit {
            source_arg_index, ..
        } = slot
            && let Some(arg) = paren_args.get(*source_arg_index)
        {
            out.push(arg.span.range());
        }
    }
    if let Some(tb) = call.trailing_block {
        out.push(tb.span.range());
    }
    out
}

fn dedup_non_overlapping_protected(
    ranges: Vec<Range<usize>>,
    patches: &[SourcePatch],
) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in ranges {
        if r.is_empty() {
            continue;
        }
        let overlaps_patch = patches.iter().any(|p| {
            if p.range.is_empty() {
                p.range.start > r.start && p.range.start < r.end
            } else {
                p.range.start < r.end && r.start < p.range.end
            }
        });
        if !overlaps_patch && !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

// ============================================================================
// Variant Payload Write, Literal Decoding, Driver Formatting & Token Utilities
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn plan_variant_payload_write(
    source: &str,
    source_generation: u64,
    expr: &Expr,
    parent_schema: &PropertySchema,
    schemas: &[PluginSchemaBundle],
    variant_name: &str,
    prop_id: &str,
    property_schema: &PropertySchema,
    write: &LeafWrite,
    extra_protected: &[Range<usize>],
) -> Result<PreparedSourceEdit, SessionError> {
    let clean_target = variant_name.trim_start_matches('.');
    let ExprKind::Call {
        callee, arguments, ..
    } = &expr.kind
    else {
        return Err(SessionError::InvalidWrite(
            "active variant expression is not a payload constructor call".into(),
        ));
    };
    let actual_variant = match &callee.kind {
        ExprKind::Symbol(v) => Some(v.as_str()),
        ExprKind::Member { name, .. } => Some(name.as_str()),
        _ => None,
    };
    if actual_variant != Some(clean_target) {
        return Err(SessionError::InvalidWrite(format!(
            "variant mismatch: expected `.{clean_target}`, found `{actual_variant:?}`"
        )));
    }
    let ValueDomain::Enum(eref) = &parent_schema.domain else {
        return Err(SessionError::SchemaError(
            "VariantPayload requires ValueDomain::Enum".into(),
        ));
    };
    let es = find_enum_schema(schemas, eref).ok_or_else(|| {
        SessionError::SchemaError(format!("EnumSchema `{eref}` not registered"))
    })?;
    let vs = es.variant(clean_target).ok_or_else(|| {
        SessionError::SchemaError(format!("variant `{clean_target}` not found on `{eref}`"))
    })?;
    let slot_idx = vs
        .payload
        .iter()
        .position(|p| p.id == prop_id)
        .ok_or_else(|| {
            SessionError::SchemaError(format!(
                "payload property `{prop_id}` not found on `.{clean_target}`"
            ))
        })?;
    let arg = arguments.get(slot_idx).ok_or_else(|| {
        SessionError::InvalidWrite(format!(
            "payload argument index {slot_idx} missing on `.{clean_target}`"
        ))
    })?;

    let new_text = match write {
        LeafWrite::SetLiteral(lit) => {
            if !is_static_literal_expr_for_schema(&arg.value, property_schema) {
                return Err(SessionError::ReadOnlyProperty {
                    reason: format!(
                        "enum payload `{prop_id}` on `.{clean_target}` is driven by HKS expression `{}`; unbind or replace driver explicitly",
                        arg.value.span.str_slice(source)
                    ),
                });
            }
            validate_literal_against_numeric_policy(lit, property_schema)?;
            encode_verified_hks_literal(
                lit,
                property_schema,
                Some(source[arg.value.span.range()].trim()),
            )?
        }
        LeafWrite::SetDriverExpr {
            expr_source, mode, ..
        } => format_driver_expression_without_param(expr_source, *mode, property_schema)?,
        LeafWrite::ClearDriver {
            restore_literal, ..
        } => {
            validate_literal_against_numeric_policy(restore_literal, property_schema)?;
            encode_verified_hks_literal(restore_literal, property_schema, None)?
        }
        _ => {
            return Err(SessionError::InvalidWrite(
                "unsupported write on enum variant payload".into(),
            ));
        }
    };

    if arg.value.span.str_slice(source) == new_text {
        return Ok(PreparedSourceEdit::unchanged(
            EditPlan::default().with_expected_generation(source_generation),
        ));
    }

    let mut protected = extra_protected.to_vec();
    for (idx, other_arg) in arguments.iter().enumerate() {
        if idx != slot_idx {
            protected.push(other_arg.span.range());
        }
    }
    let mut plan = EditPlan::new(vec![SourcePatch::replace(
        arg.value.span.range(),
        new_text,
    )])
    .with_expected_generation(source_generation);
    for sp in dedup_non_overlapping_protected(protected, &plan.patches) {
        plan = plan.protect_span(source, sp).map_err(SessionError::EditPlan)?;
    }
    Ok(PreparedSourceEdit {
        plan,
        changed: true,
        effective_channel_mask: None,
        postcondition: None,
        pending_item_mutation: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn render_single_write_expr(
    source: &str,
    call: &CallNodeView<'_>,
    bound: &BoundCall,
    paren_args: &[Argument],
    param: ParamId,
    param_decl: &ParamDecl,
    property_schema: &PropertySchema,
    schemas: &[PluginSchemaBundle],
    write: &LeafWrite,
) -> Result<String, SessionError> {
    let _ = (call, schemas);
    let existing_expr = match &bound.slots[param.index()] {
        BoundSlot::Explicit {
            source_arg_index, ..
        } => Some(&paren_args[*source_arg_index].value),
        _ => None,
    };
    let existing_raw = existing_expr.map(|e| e.span.str_slice(source));

    if let Some(expr) = existing_expr
        && !is_static_literal_expr_for_schema(expr, property_schema)
        && matches!(
            write,
            LeafWrite::SetLiteral(_) | LeafWrite::SelectVariant { .. }
        )
    {
        return Err(SessionError::ReadOnlyProperty {
            reason: format!(
                "argument `{}` is driven by HKS expression `{}`; unbind or replace driver explicitly",
                param_decl.names.external_label,
                expr.span.str_slice(source)
            ),
        });
    }

    match write {
        LeafWrite::SetLiteral(lit) => {
            validate_literal_against_numeric_policy(lit, property_schema)?;
            encode_verified_hks_literal(lit, property_schema, existing_raw)
        }
        LeafWrite::SetDriverExpr {
            channel: None,
            expr_source,
            mode,
        } => format_driver_expression(expr_source, *mode, param_decl, property_schema),
        LeafWrite::ClearDriver {
            channel: None,
            restore_literal,
        } => {
            validate_literal_against_numeric_policy(restore_literal, property_schema)?;
            encode_verified_hks_literal(restore_literal, property_schema, None)
        }
        LeafWrite::SelectVariant { variant, payload } => {
            let lit = PropertyLiteral::Enum {
                type_name: None,
                variant: variant.clone(),
                payload: payload.clone(),
            };
            encode_verified_hks_literal(&lit, property_schema, existing_raw)
        }
        _ => Err(SessionError::InvalidWrite(format!(
            "unsupported single-parameter write `{write:?}`"
        ))),
    }
}

fn format_driver_expression(
    expr_source: &str,
    mode: ExpressionMode,
    param_decl: &ParamDecl,
    property_schema: &PropertySchema,
) -> Result<String, SessionError> {
    let modes = effective_expression_modes(&param_decl.expression_modes, property_schema);
    if !property_schema.meta.allow_driver && modes.is_empty() {
        return Err(SessionError::InvalidWrite(format!(
            "parameter `{}` does not allow `fx` driver expressions",
            param_decl.names.external_label
        )));
    }
    format_driver_expression_without_param(expr_source, mode, property_schema)
}

fn format_driver_expression_without_param(
    expr_source: &str,
    mode: ExpressionMode,
    _property_schema: &PropertySchema,
) -> Result<String, SessionError> {
    let trimmed = expr_source.trim();
    if trimmed.is_empty() {
        return Err(SessionError::InvalidWrite(
            "driver expression must not be empty".into(),
        ));
    }
    let formatted = match mode {
        ExpressionMode::ReactiveGetter
            if !(trimmed.starts_with('{') && trimmed.ends_with('}')) =>
        {
            format!("{{ {trimmed} }}")
        }
        _ => trimmed.to_owned(),
    };
    // Verify the driver snippet parses as ONE standalone single-argument expression inside `__probe(...)`
    // (rejecting comma injection like `a, b` and paren-escape/fluent injection like `x).show().time(y`)!
    let probe = format!("__probe({formatted})\n");
    let Ok(prog) = hiraku_script::parse_program(&probe) else {
        return Err(SessionError::InvalidWrite(format!(
            "invalid HKS driver expression `{formatted}`"
        )));
    };
    let valid_single_arg = match prog.statements.as_slice() {
        [Stmt::Expr(call_expr)] if call_expr.span.end == probe.trim_end().len() => {
            match &call_expr.kind {
                ExprKind::Call {
                    callee,
                    arguments,
                    trailing_block: None,
                    ..
                } if matches!(&callee.kind, ExprKind::Ident(n) if n == "__probe")
                    && arguments.len() == 1
                    && arguments[0].label.is_none()
                    && !arguments[0].trailing =>
                {
                    true
                }
                _ => false,
            }
        }
        _ => false,
    };
    if !valid_single_arg {
        return Err(SessionError::InvalidWrite(format!(
            "driver expression `{formatted}` must be a single self-contained HKS expression"
        )));
    }
    Ok(formatted)
}

fn effective_expression_modes(
    param_modes: &[ExpressionMode],
    property_schema: &PropertySchema,
) -> Vec<ExpressionMode> {
    if !param_modes.is_empty() {
        return param_modes.to_vec();
    }
    if !property_schema.meta.expression_modes.is_empty() {
        return property_schema.meta.expression_modes.clone();
    }
    if property_schema.meta.allow_driver {
        return vec![ExpressionMode::Immediate];
    }
    Vec::new()
}

fn classify_driver_mode(expr: &Expr, supported_modes: &[ExpressionMode]) -> ExpressionMode {
    match &expr.kind {
        ExprKind::Lambda { parameters, .. } if parameters.is_empty() => {
            if supported_modes.contains(&ExpressionMode::ReactiveGetter)
                || supported_modes.is_empty()
            {
                ExpressionMode::ReactiveGetter
            } else {
                ExpressionMode::Immediate
            }
        }
        ExprKind::Block(_) => ExpressionMode::ReactiveGetter,
        _ => {
            if supported_modes.contains(&ExpressionMode::ReactiveBinding)
                && matches!(expr.kind, ExprKind::Ident(_))
                && !supported_modes.contains(&ExpressionMode::Immediate)
            {
                ExpressionMode::ReactiveBinding
            } else {
                ExpressionMode::Immediate
            }
        }
    }
}

fn decode_hks_expr_to_read_value(
    source: &str,
    expr: &Expr,
    property_schema: &PropertySchema,
    schemas: &[PluginSchemaBundle],
    supported_modes: &[ExpressionMode],
) -> ReadValue {
    let raw = expr.span.str_slice(source).to_owned();
    if let Some(lit) = decode_static_literal_expr(expr, property_schema, schemas) {
        ReadValue::Literal {
            value: lit,
            raw_spelling: Some(raw),
        }
    } else {
        let mode = classify_driver_mode(expr, supported_modes);
        ReadValue::Driven {
            expr_source: raw,
            mode,
            inferred_type_ok: true,
        }
    }
}

/// Extracts the constant string value of an HKS `ExprKind::String` when and only when it contains
/// ZERO runtime/variable interpolations (recognizing `parse.rs:676`'s internal `${"$"}` constant
/// piece produced by `\${` interpolation escaping!).
fn extract_constant_hks_string(expr: &Expr) -> Option<String> {
    let ExprKind::String {
        value,
        interpolations,
        ..
    } = &expr.kind
    else {
        return None;
    };
    if interpolations.is_empty() {
        return Some(value.clone());
    }
    let all_escaped_dollar = interpolations.iter().all(|interp| {
        matches!(
            &interp.kind,
            ExprKind::String {
                value: iv,
                env: ie,
                interpolations: ii,
            } if iv == "$" && ie.is_empty() && ii.is_empty()
        )
    });
    if all_escaped_dollar {
        Some(value.replace("${\"$\"}", "$"))
    } else {
        None
    }
}

fn is_ui_component_ref_schema(property_schema: &PropertySchema) -> bool {
    matches!(
        property_schema.subtype,
        PropertySubType::CatalogSymbol(hiraku_schema::CatalogDomain::UiComponent)
    )
}

fn extract_hks_module_ref_chain(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::ModuleRef { anchor, name } => {
            let mut out = String::from("@");
            match anchor {
                hiraku_script::ast::ModuleAnchor::Local => out.push_str(name.as_deref()?),
                hiraku_script::ast::ModuleAnchor::Root => out.push_str("root"),
                hiraku_script::ast::ModuleAnchor::Super => out.push_str("super"),
            }
            Some(out)
        }
        ExprKind::Member { object, name } => {
            let prefix = extract_hks_module_ref_chain(object)?;
            Some(format!("{prefix}.{name}"))
        }
        _ => None,
    }
}

/// Extracts a valid HKS function reference (`@module.fn`, `@root.ui.hud.view`, `@super.foo.bar`,
/// or a bare local function identifier) from `expr`. Rejects quoted string literals and arbitrary
/// expressions (R2-P2-9).
fn extract_hks_ui_component_ref(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::Ident(name) => Some(name.clone()),
        ExprKind::Member { object, name } => {
            let prefix = extract_hks_module_ref_chain(object)?;
            Some(format!("{prefix}.{name}"))
        }
        _ => None,
    }
}

fn is_static_literal_expr_for_schema(expr: &Expr, property_schema: &PropertySchema) -> bool {
    if is_ui_component_ref_schema(property_schema) {
        return extract_hks_ui_component_ref(expr).is_some()
            || extract_constant_hks_string(expr).is_some();
    }
    is_static_literal_expr(expr)
}

fn is_static_literal_expr(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Null
        | ExprKind::Bool(_)
        | ExprKind::Integer(_)
        | ExprKind::Duration(_)
        | ExprKind::Number { .. }
        | ExprKind::Symbol(_) => true,
        ExprKind::String { .. } => extract_constant_hks_string(expr).is_some(),
        ExprKind::UnaryMinus(inner) => matches!(
            inner.kind,
            ExprKind::Integer(_) | ExprKind::Duration(_) | ExprKind::Number { .. }
        ),
        ExprKind::Tuple(items) | ExprKind::List(items) => items.iter().all(is_static_literal_expr),
        ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => {
            fields.iter().all(|f| is_static_literal_expr(&f.value))
        }
        ExprKind::Member { object, name }
            if matches!(&object.kind, ExprKind::Ident(ty) if ty == "Length")
                && matches!(name.as_str(), "fit" | "fill") =>
        {
            true
        }
        ExprKind::Call {
            callee,
            arguments,
            trailing_block: None,
            ..
        } if matches!(callee.kind, ExprKind::Symbol(_))
            || matches!(
                &callee.kind,
                ExprKind::Member { object, name }
                    if matches!(&object.kind, ExprKind::Ident(ty) if ty == "Length")
                        && matches!(name.as_str(), "px" | "pct" | "vw" | "vh")
            ) =>
        {
            arguments.iter().all(|a| is_static_literal_expr(&a.value))
        }
        _ => false,
    }
}

fn eval_static_numeric_expr(expr: &Expr) -> Option<NumericLiteral> {
    match &expr.kind {
        ExprKind::Integer(v) => match i64::try_from(*v) {
            Ok(s) => Some(NumericLiteral::Int(s)),
            Err(_) => Some(NumericLiteral::UInt(*v)),
        },
        ExprKind::Duration(nanos) => Some(NumericLiteral::DurationMs(*nanos as f64 / 1_000_000.0)),
        ExprKind::Number { value, .. } => Some(NumericLiteral::Float(*value)),
        ExprKind::UnaryMinus(inner) => match &inner.kind {
            ExprKind::Integer(9_223_372_036_854_775_808) => Some(NumericLiteral::Int(i64::MIN)),
            ExprKind::Integer(v) => i64::try_from(*v)
                .ok()
                .and_then(i64::checked_neg)
                .map(NumericLiteral::Int),
            ExprKind::Duration(nanos) => Some(NumericLiteral::DurationMs(
                -(*nanos as f64) / 1_000_000.0,
            )),
            ExprKind::Number { value, .. } => Some(NumericLiteral::Float(-*value)),
            _ => None,
        },
        _ => None,
    }
}

fn is_dimension_domain(domain: &ValueDomain) -> bool {
    match domain {
        ValueDomain::Dimension => true,
        ValueDomain::Optional(inner) => is_dimension_domain(&inner.domain),
        _ => false,
    }
}

fn decode_static_literal_expr(
    expr: &Expr,
    property_schema: &PropertySchema,
    schemas: &[PluginSchemaBundle],
) -> Option<PropertyLiteral> {
    if is_ui_component_ref_schema(property_schema) {
        return extract_hks_ui_component_ref(expr).map(PropertyLiteral::String);
    }
    let want_dimension = is_dimension_domain(&property_schema.domain);
    if let Some(num) = eval_static_numeric_expr(expr) {
        if want_dimension {
            return (!matches!(num, NumericLiteral::DurationMs(_)))
                .then(|| PropertyLiteral::Dimension(DimensionValue::px(num.to_lossy_f64())));
        }
        return Some(PropertyLiteral::Number(num));
    }
    match &expr.kind {
        ExprKind::Null => Some(PropertyLiteral::Null),
        ExprKind::Bool(b) => Some(PropertyLiteral::Bool(*b)),
        ExprKind::String { .. } => extract_constant_hks_string(expr).map(PropertyLiteral::String),
        ExprKind::Symbol(name) => {
            if want_dimension {
                let unit = DimensionUnit::from_variant_name(name)?;
                return unit
                    .is_keyword()
                    .then(|| PropertyLiteral::Dimension(DimensionValue::from_unit(unit, 0.0)));
            }
            Some(PropertyLiteral::Enum {
                type_name: None,
                variant: name.clone(),
                payload: Vec::new(),
            })
        }
        // Qualified unit enum `Easing.quadOut` or `Length.fit` / `Length.fill`!
        ExprKind::Member { object, name }
            if (matches!(property_schema.domain, ValueDomain::Enum(_)) || want_dimension)
                && matches!(object.kind, ExprKind::Ident(_)) =>
        {
            let ExprKind::Ident(ty_name) = &object.kind else {
                return None;
            };
            if want_dimension {
                if ty_name != "Length" {
                    return None;
                }
                let unit = DimensionUnit::from_variant_name(name)?;
                return unit
                    .is_keyword()
                    .then(|| PropertyLiteral::Dimension(DimensionValue::from_unit(unit, 0.0)));
            }
            Some(PropertyLiteral::Enum {
                type_name: Some(ty_name.clone()),
                variant: name.clone(),
                payload: Vec::new(),
            })
        }
        // Payload enum constructor `.pct(80)` / `Length.vw(50)` or `.abs(120, 340)`!
        ExprKind::Call {
            callee,
            arguments,
            trailing_block: None,
            ..
        } => {
            let (ty_name, variant_name) = match &callee.kind {
                ExprKind::Symbol(v) => (None, v.clone()),
                ExprKind::Member { object, name }
                    if matches!(
                        property_schema.domain,
                        ValueDomain::Enum(_) | ValueDomain::Union { .. }
                    ) || want_dimension =>
                {
                    let ExprKind::Ident(t) = &object.kind else {
                        return None;
                    };
                    (Some(t.clone()), name.clone())
                }
                _ => return None,
            };
            let dummy = PropertySchema::new("payload", ValueDomain::Float);
            let mut payload = Vec::with_capacity(arguments.len());
            for arg in arguments {
                payload.push(decode_static_literal_expr(&arg.value, &dummy, schemas)?);
            }
            let enum_lit = PropertyLiteral::Enum {
                type_name: ty_name,
                variant: variant_name,
                payload,
            };
            if want_dimension {
                DimensionValue::from_property_literal(&enum_lit).map(PropertyLiteral::Dimension)
            } else {
                Some(enum_lit)
            }
        }
        ExprKind::Tuple(items) | ExprKind::List(items) => {
            if matches!(
                property_schema.domain,
                ValueDomain::VecN { .. } | ValueDomain::Color
            ) && items.iter().all(|i| eval_static_numeric_expr(i).is_some())
            {
                let nums = items
                    .iter()
                    .filter_map(eval_static_numeric_expr)
                    .collect();
                return Some(PropertyLiteral::Vector(nums));
            }
            let elem_schema = match &property_schema.domain {
                ValueDomain::List { item, .. } => item.as_ref(),
                _ => property_schema,
            };
            let mut list = Vec::with_capacity(items.len());
            for item in items {
                list.push(decode_static_literal_expr(item, elem_schema, schemas)?);
            }
            Some(PropertyLiteral::List(list))
        }
        ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => {
            let dummy = PropertySchema::new("field", ValueDomain::String);
            let mut map = hiraku_script::IndexMap::new();
            for f in fields {
                map.insert(
                    f.name.clone(),
                    decode_static_literal_expr(&f.value, &dummy, schemas)?,
                );
            }
            Some(PropertyLiteral::Record(map))
        }
        _ => None,
    }
}

fn format_hks_numeric(
    num: NumericLiteral,
    want_int: bool,
    property_schema: &PropertySchema,
) -> String {
    if let PropertySubType::DurationSec {
        literal_syntax: DurationSyntax::HksSuffixed,
    } = &property_schema.subtype
    {
        let ms = match num {
            NumericLiteral::DurationMs(ms) => ms,
            NumericLiteral::Float(sec) => sec * 1000.0,
            NumericLiteral::Int(ms) => ms as f64,
            NumericLiteral::UInt(ms) => ms as f64,
        };
        if (ms - ms.round()).abs() < 1e-6 {
            return format!("{}ms", ms.round() as i64);
        }
        return format!("{}s", format_clean_float(ms / 1000.0, property_schema));
    }

    if matches!(property_schema.subtype, PropertySubType::Percentage) {
        let v = num.to_lossy_f64();
        if (v - v.round()).abs() < 1e-9 {
            return format!("{}%", v.round() as i64);
        }
        return format!("{v}%");
    }

    if want_int {
        return match num {
            NumericLiteral::Int(v) => v.to_string(),
            NumericLiteral::UInt(v) => v.to_string(),
            NumericLiteral::Float(v) | NumericLiteral::DurationMs(v) => {
                (v.round() as i64).to_string()
            }
        };
    }

    match num {
        NumericLiteral::Int(v) => {
            if matches!(property_schema.domain, ValueDomain::Float)
                || matches!(
                    property_schema.domain,
                    ValueDomain::VecN {
                        scalar: ScalarKind::Float,
                        ..
                    }
                )
            {
                format!("{v}.0")
            } else {
                v.to_string()
            }
        }
        NumericLiteral::UInt(v) => v.to_string(),
        NumericLiteral::Float(v) => format_clean_float(v, property_schema),
        NumericLiteral::DurationMs(ms) => {
            if (ms - ms.round()).abs() < 1e-6 {
                format!("{}ms", ms.round() as i64)
            } else {
                format!("{}s", format_clean_float(ms / 1000.0, property_schema))
            }
        }
    }
}

fn format_hks_literal(
    lit: &PropertyLiteral,
    property_schema: &PropertySchema,
    existing_raw: Option<&str>,
) -> String {
    match lit {
        PropertyLiteral::Null => "null".into(),
        PropertyLiteral::Bool(b) => b.to_string(),
        PropertyLiteral::Dimension(dim) => dim.to_hks_preserving_raw(existing_raw),
        PropertyLiteral::Number(num) => {
            // Preserve `0.5s` vs `300ms` unit preference when editing an existing duration literal!
            if let NumericLiteral::DurationMs(ms) = num
                && let Some(raw) = existing_raw
                && raw.ends_with('s')
                && !raw.ends_with("ms")
            {
                let sec = ms / 1000.0;
                return format!("{}s", format_clean_float(sec, property_schema));
            }
            let want_int = property_schema.domain.is_integer_only();
            format_hks_numeric(*num, want_int, property_schema)
        }
        PropertyLiteral::String(s) => {
            if is_ui_component_ref_schema(property_schema) {
                s.trim().to_owned()
            } else {
                quote_hks_double_string(s)
            }
        }
        PropertyLiteral::Enum {
            type_name,
            variant,
            payload,
        } => {
            let clean = variant.trim_start_matches('.');
            let prefix = match type_name {
                Some(ty) if !ty.is_empty() => format!("{ty}.{clean}"),
                _ => {
                    // Preserve existing type qualifier if `existing_raw` used `Type.variant`!
                    if let Some(raw) = existing_raw
                        && !raw.starts_with('.')
                        && let Some((qual, _)) = raw.split_once('.')
                        && qual.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    {
                        format!("{qual}.{clean}")
                    } else {
                        format!(".{clean}")
                    }
                }
            };
            if payload.is_empty() {
                prefix
            } else {
                let dummy = PropertySchema::new("arg", ValueDomain::Int);
                let args: Vec<String> = payload
                    .iter()
                    .map(|p| {
                        if matches!(p, PropertyLiteral::Number(NumericLiteral::Float(_))) {
                            let float_schema = PropertySchema::new("arg", ValueDomain::Float);
                            format_hks_literal(p, &float_schema, None)
                        } else {
                            format_hks_literal(p, &dummy, None)
                        }
                    })
                    .collect();
                format!("{prefix}({})", args.join(", "))
            }
        }
        PropertyLiteral::Vector(nums) => {
            let want_int = property_schema.domain.is_integer_only();
            let parts: Vec<String> = nums
                .iter()
                .map(|n| format_hks_numeric(*n, want_int, property_schema))
                .collect();
            format!("({})", parts.join(", "))
        }
        PropertyLiteral::List(items) => {
            let elem_schema = match &property_schema.domain {
                ValueDomain::List { item, .. } => item.as_ref(),
                _ => property_schema,
            };
            let parts: Vec<String> = items
                .iter()
                .map(|i| format_hks_literal(i, elem_schema, None))
                .collect();
            format!("[{}]", parts.join(", "))
        }
        PropertyLiteral::Record(entries) => {
            if entries.is_empty() {
                return ".{}".into();
            }
            let dummy = PropertySchema::new("field", ValueDomain::String);
            let parts: Vec<String> = entries
                .iter()
                .map(|(k, v)| {
                    let fk =
                        format_hson_key(k, hiraku_script::hson::HsonKeyStyle::Ident);
                    let fv = format_hks_literal(v, &dummy, None);
                    format!("{fk}: {fv}")
                })
                .collect();
            format!(".{{ {} }}", parts.join(", "))
        }
    }
}

/// Encodes an HKS double-quoted string literal, escaping `${` as `\${` (`parse.rs:670-681`) so
/// user text containing `${...}` never becomes an executable HKS string interpolation!
fn quote_hks_double_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    out.push('"');
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '$' if chars.peek() == Some(&'{') => out.push_str("\\$"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Formats `lit` into HKS source text and verifies (for `PropertyLiteral::String`) that reparsing
/// the emitted HKS expression yields either a valid unquoted `@module.fn` reference (for
/// `CatalogDomain::UiComponent`, R2-P2-9) or an exact constant string literal with zero runtime
/// interpolations (Astra P0-04).
fn encode_verified_hks_literal(
    lit: &PropertyLiteral,
    property_schema: &PropertySchema,
    existing_raw: Option<&str>,
) -> Result<String, SessionError> {
    let rendered = format_hks_literal(lit, property_schema, existing_raw);
    if let PropertyLiteral::String(expected) = lit {
        if is_ui_component_ref_schema(property_schema) {
            verify_emitted_hks_ui_component_ref(&rendered, expected)?;
        } else {
            verify_emitted_hks_string_literal(&rendered, expected)?;
        }
    }
    Ok(rendered)
}

fn verify_emitted_hks_ui_component_ref(rendered: &str, expected: &str) -> Result<(), SessionError> {
    let trimmed = expected.trim();
    if trimmed.is_empty() || trimmed.starts_with('"') || trimmed.ends_with('"') {
        return Err(SessionError::InvalidWrite(format!(
            "UI component target must be an unquoted function reference (e.g. `@ui.overlay.view`), got `{expected}`"
        )));
    }
    let probe = format!("let __ref_check = {rendered}\n");
    let program = hiraku_script::parse_program(&probe).map_err(|err| {
        SessionError::InvalidWrite(format!(
            "UI component reference `{rendered}` failed HKS reparse: {err:?}"
        ))
    })?;
    let Some(hiraku_script::ast::Stmt::Let { value, .. }) = program.statements.first() else {
        return Err(SessionError::InvalidWrite(format!(
            "UI component reference `{rendered}` did not reparse as a single expression"
        )));
    };
    let Some(actual) = extract_hks_ui_component_ref(value) else {
        return Err(SessionError::InvalidWrite(format!(
            "UI component target `{rendered}` must be a `@module.fn` reference or function identifier, not a string literal or arbitrary expression"
        )));
    };
    if actual != trimmed {
        return Err(SessionError::InvalidWrite(format!(
            "UI component reference roundtrip mismatch (expected `{trimmed}`, got `{actual}`)"
        )));
    }
    Ok(())
}

fn verify_emitted_hks_string_literal(rendered: &str, expected: &str) -> Result<(), SessionError> {
    let probe = format!("let __str_check = {rendered}\n");
    let program = hiraku_script::parse_program(&probe).map_err(|err| {
        SessionError::InvalidWrite(format!("encoded HKS string failed reparse: {err:?}"))
    })?;
    let Some(hiraku_script::ast::Stmt::Let { value, .. }) = program.statements.first() else {
        return Err(SessionError::InvalidWrite(
            "encoded HKS string did not reparse as a single expression".into(),
        ));
    };
    let Some(actual) = extract_constant_hks_string(value) else {
        return Err(SessionError::InvalidWrite(
            "encoded HKS string unexpectedly produced runtime interpolation expressions".into(),
        ));
    };
    if actual != expected {
        return Err(SessionError::InvalidWrite(format!(
            "encoded HKS string roundtrip mismatch (expected {expected:?}, got {actual:?})"
        )));
    }
    Ok(())
}

fn find_token_in_range(
    tokens: &[SyntaxToken],
    kind: TokenKind,
    start: usize,
    end: usize,
) -> Option<Span> {
    tokens
        .iter()
        .find(|t| t.kind == kind && t.span.start >= start && t.span.end <= end)
        .map(|t| t.span)
}

fn has_comment_in_range(tokens: &[SyntaxToken], start: usize, end: usize) -> bool {
    tokens
        .iter()
        .any(|t| is_comment_token(t.kind) && t.span.start >= start && t.span.end <= end)
}

fn is_comment_token(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
    )
}

fn invalid_hks_snapshot(
    message: String,
    span: Option<Span>,
    property_schema: &PropertySchema,
) -> PropertySnapshot {
    let _ = NumberUnit::Scalar;
    PropertySnapshot {
        value: ReadValue::Invalid {
            raw_text: String::new(),
            message: message.clone(),
        },
        presence: Presence::Absent,
        override_state: OverrideState::DefaultImplicit,
        capabilities: PropertyCapabilities {
            can_write: false,
            can_revert: false,
            allow_driver: false,
            expression_modes: Vec::new(),
            preview: property_schema.meta.preview,
            writable_channels: ChannelMask::NONE,
            read_only_reason: Some(message.clone()),
        },
        diagnostics: vec![PropertyDiagnostic {
            severity: DiagnosticSeverity::Error,
            code: Some("HKS-BIND".into()),
            message,
            span,
        }],
        anchor: None,
    }
}
