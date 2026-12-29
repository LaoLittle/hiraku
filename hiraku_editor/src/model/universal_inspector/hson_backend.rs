//! Authoritative lossless `.hson` spanned source backend (Astra Review §7.5, §7.7 P0).
//!
//! Pipeline:
//! `hiraku_hson::parse` + `hiraku_hson::parse_spanned` -> locate target entry/element & trivia ->
//! build `EditPlan` (`EditSyntaxMode::Hson`, `expected_generation`, comment `ProtectedSpan`s) ->
//! postcondition re-parses via `hiraku_hson::parse`, runs domain decoder validation
//! (e.g. `ProjectSettingsDocument::parse` + `validate`), and verifies byte/structural equality of
//! all non-target fields.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use hiraku_schema::{
    ColorEncoding, EmptyContainerPolicy, NumericLiteral, PluginSchemaBundle, PropertyLiteral,
    PropertySchema, PropertySubType, RecordSemantics, ScalarKind, SignatureKey, StructFieldSchema,
    StructSchema, StructSchemaRef, ValueDomain,
};
use hiraku_script::Span;
use hiraku_script::hson::{
    self, HsonKeyStyle, HsonMap, HsonSeqStyle, HsonStringStyle, HsonValue, SpannedHsonDocument,
    SpannedHsonEntry, SpannedHsonKind, SpannedHsonMap, SpannedHsonSeq, SpannedHsonValue,
};

use super::super::command_list::{EditPlan, SourcePatch};
use super::super::project::DiagnosticSeverity;
use super:: super::settings_doc::ProjectSettingsDocument;
use super::session::{PreparedSourceEdit, SessionError};
use super::types::{
    ChannelEdit, ChannelMask, ChannelRead, EditAnchor, LeafWrite, OverrideState, PathSegment,
    Presence, PropertyAddress, PropertyCapabilities, PropertyDiagnostic, PropertySnapshot,
    ReadValue, RevertSemantics, TargetId,
};

/// Optional domain decoder validator registered per `.hson` path or schema ID.
pub type HsonDomainValidator = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Lossless `.hson` source backend built on `hiraku_hson::parse` + `hiraku_hson::parse_spanned`
/// (`SpannedHsonDocument` / `HsonSpanIndex`), preserving preceding `//` / `/* */` comments, CRLF,
/// trailing commas, `(1920, 1080)` tuple parentheses, and `.srgb` / `BlendSpace.linear` symbols.
#[derive(Clone)]
pub struct HsonSourceBackend {
    validators: BTreeMap<String, HsonDomainValidator>,
}

impl Default for HsonSourceBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for HsonSourceBackend {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HsonSourceBackend")
            .field("validators", &self.validators.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl HsonSourceBackend {
    pub fn new() -> Self {
        let mut backend = Self {
            validators: BTreeMap::new(),
        };
        // Built-in domain validator for `settings.hson` (`ProjectSettingsDocument::parse` + `validate`).
        backend.register_validator("settings.hson", |patched| {
            let doc = ProjectSettingsDocument::parse(patched)?;
            doc.validate().map_err(|errs| errs.join("; "))
        });
        backend
    }

    pub fn register_validator(
        &mut self,
        doc_or_schema_key: impl Into<String>,
        validator: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static,
    ) {
        self.validators
            .insert(doc_or_schema_key.into(), Arc::new(validator));
    }

    fn validator_for(&self, address: &PropertyAddress) -> Option<HsonDomainValidator> {
        let doc_path = address.document.as_str();
        if let Some(v) = self.validators.get(doc_path) {
            return Some(Arc::clone(v));
        }
        if let Some(file_name) = doc_path.rsplit('/').next()
            && let Some(v) = self.validators.get(file_name)
        {
            return Some(Arc::clone(v));
        }
        if let TargetId::HsonRoot { schema } = &address.target
            && let Some(v) = self.validators.get(schema.as_str())
        {
            return Some(Arc::clone(v));
        }
        None
    }

    pub fn read_property(
        &self,
        source: &str,
        source_generation: u64,
        schemas: &[PluginSchemaBundle],
        address: &PropertyAddress,
        property_schema: &PropertySchema,
    ) -> PropertySnapshot {
        let spanned = match hson::parse_spanned(source) {
            Ok(doc) => doc,
            Err(err) => {
                return invalid_hson_snapshot(
                    source,
                    format!("HSON parse error: {err}"),
                    property_schema,
                );
            }
        };

        let root_schema = resolve_root_struct_schema(schemas, &address.target);
        let resolved = navigate_hson_path(
            &spanned.root,
            root_schema,
            schemas,
            address.path.segments(),
            property_schema,
        );

        let signature = match &address.target {
            TargetId::HsonRoot { schema } => SignatureKey::new(format!("hson:{}", schema.as_str())),
            _ => SignatureKey::new("hson:root"),
        };

        match resolved {
            HsonResolvedNode::Present {
                value,
                field_meta,
                parent_policy,
                key_for_revert,
            } => {
                let (read_value, writable_channels) =
                    spanned_value_to_read_value(source, value, property_schema, schemas);
                let is_required = field_meta.is_some_and(|f| f.required && f.default_const.is_none());
                let override_state = if is_required {
                    OverrideState::RequiredValue {
                        reset_default: field_meta
                            .and_then(|f| f.default_const.clone())
                            .or_else(|| property_schema.meta.suggested_value.clone()),
                    }
                } else if let Some(key) = key_for_revert {
                    OverrideState::ExplicitOverride {
                        revert: RevertSemantics::RemoveRecordKey { key, parent_policy },
                    }
                } else if let Some(default_lit) = field_meta
                    .and_then(|f| f.default_const.clone())
                    .or_else(|| property_schema.meta.suggested_value.clone())
                {
                    OverrideState::ExplicitOverride {
                        revert: RevertSemantics::WriteDefaultLiteral(default_lit),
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
                        // Astra §6.1: HSON configuration fields strictly disallow runtime `fx` drivers.
                        allow_driver: false,
                        expression_modes: Vec::new(),
                        preview: property_schema.meta.preview,
                        writable_channels,
                        read_only_reason: None,
                    },
                    diagnostics: Vec::new(),
                    anchor: Some(EditAnchor::new(source_generation, signature, value.span)),
                }
            }
            HsonResolvedNode::Absent { effective_default } => {
                let writable_channels = default_channel_mask_for_schema(property_schema);
                PropertySnapshot {
                    value: ReadValue::Omitted { effective_default },
                    presence: Presence::Absent,
                    override_state: OverrideState::DefaultImplicit,
                    capabilities: PropertyCapabilities {
                        can_write: true,
                        can_revert: false,
                        allow_driver: false,
                        expression_modes: Vec::new(),
                        preview: property_schema.meta.preview,
                        writable_channels,
                        read_only_reason: None,
                    },
                    diagnostics: Vec::new(),
                    anchor: None,
                }
            }
            HsonResolvedNode::Error { message, span } => PropertySnapshot {
                value: ReadValue::Invalid {
                    raw_text: span
                        .and_then(|s| source.get(s.range()))
                        .unwrap_or("")
                        .to_owned(),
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
                    code: Some("HSON-PATH".into()),
                    message,
                    span,
                }],
                anchor: None,
            },
        }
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
    ) -> Result<PreparedSourceEdit, SessionError> {
        if let Some(anc) = anchor
            && anc.source_generation != source_generation
        {
            return Err(SessionError::StaleAnchor {
                expected_generation: anc.source_generation,
                actual_generation: source_generation,
            });
        }

        if matches!(
            write,
            LeafWrite::SetDriverExpr { .. } | LeafWrite::ClearDriver { .. }
        ) {
            return Err(SessionError::InvalidWrite(
                "HSON configuration fields do not support runtime `fx` driver expressions".into(),
            ));
        }

        let orig_value = hson::parse(source)
            .map_err(|e| SessionError::InvalidWrite(format!("invalid base HSON: {e}")))?;
        let spanned = hson::parse_spanned(source)
            .map_err(|e| SessionError::InvalidWrite(format!("invalid base spanned HSON: {e}")))?;
        let nl = detect_newline(source);
        let root_schema = resolve_root_struct_schema(schemas, &address.target);

        let segments = address.path.segments();
        if segments.is_empty() {
            return Err(SessionError::InvalidWrite(
                "cannot overwrite root HSON document without a field path".into(),
            ));
        }

        let mut patches = Vec::new();
        let mut allowed_deleted_comments: Vec<Range<usize>> = Vec::new();
        let mut effective_mask = None;

        // Check if the full target node already exists in the document.
        let resolved = navigate_hson_path(
            &spanned.root,
            root_schema,
            schemas,
            segments,
            property_schema,
        );

        match resolved {
            HsonResolvedNode::Present { value: target_val, .. } => {
                match write {
                    LeafWrite::SetChannels(edit) => {
                        let seq = target_val.as_seq().ok_or_else(|| {
                            SessionError::InvalidWrite(
                                "SetChannels in HSON requires a tuple `(...)` or list `[...]` target"
                                    .into(),
                            )
                        })?;
                        let avail_mask = ChannelMask::first_n(seq.len());
                        let mask = edit.changed_mask & avail_mask;
                        effective_mask = Some(mask);
                        plan_hson_seq_channel_patches(
                            source,
                            seq,
                            edit,
                            mask,
                            property_schema,
                            &mut patches,
                        )?;
                    }
                    LeafWrite::SetLiteral(PropertyLiteral::Vector(nums))
                        if target_val.as_seq().is_some() =>
                    {
                        validate_literal_against_numeric_policy(
                            &PropertyLiteral::Vector(nums.clone()),
                            property_schema,
                        )?;
                        let seq = target_val
                            .as_seq()
                            .ok_or_else(|| SessionError::InvalidWrite("expected sequence".into()))?;
                        if seq.len() == nums.len() {
                            let mask = ChannelMask::first_n(nums.len());
                            effective_mask = Some(mask);
                            let edit = ChannelEdit::new(mask, nums.clone());
                            plan_hson_seq_channel_patches(
                                source,
                                seq,
                                &edit,
                                mask,
                                property_schema,
                                &mut patches,
                            )?;
                        } else {
                            let formatted = format_hson_literal(
                                &PropertyLiteral::Vector(nums.clone()),
                                property_schema,
                                Some(target_val),
                                "",
                                nl,
                            );
                            if target_val.span.str_slice(source) != formatted {
                                patches.push(SourcePatch::replace(
                                    target_val.span.range(),
                                    formatted,
                                ));
                            }
                        }
                    }
                    LeafWrite::SetLiteral(lit) => {
                        validate_no_hson_enum_payload(lit)?;
                        validate_literal_against_numeric_policy(lit, property_schema)?;
                        plan_hson_value_replacement(
                            source,
                            target_val,
                            lit,
                            property_schema,
                            nl,
                            &mut patches,
                        );
                    }
                    LeafWrite::SelectVariant { variant, payload } => {
                        if !payload.is_empty() {
                            return Err(SessionError::InvalidWrite(
                                "HSON enum symbols do not support constructor payloads".into(),
                            ));
                        }
                        let lit = PropertyLiteral::Enum {
                            type_name: None,
                            variant: variant.clone(),
                            payload: Vec::new(),
                        };
                        plan_hson_value_replacement(
                            source,
                            target_val,
                            &lit,
                            property_schema,
                            nl,
                            &mut patches,
                        );
                    }
                    LeafWrite::InsertListItem { index, value } => {
                        validate_no_hson_enum_payload(value)?;
                        let seq = target_val.as_seq().ok_or_else(|| {
                            SessionError::InvalidWrite(
                                "InsertListItem requires a list/tuple target in HSON".into(),
                            )
                        })?;
                        let elem_schema = match &property_schema.domain {
                            ValueDomain::List { item, .. } => item.as_ref(),
                            _ => property_schema,
                        };
                        validate_literal_against_numeric_policy(value, elem_schema)?;
                        let item_text = format_hson_literal(value, elem_schema, None, "", nl);
                        if let Some(patch) =
                            plan_hson_seq_insert(source, &spanned.comments, seq, *index, &item_text)
                        {
                            patches.push(patch);
                        }
                    }
                    LeafWrite::RemoveListItem { index, .. } => {
                        let seq = target_val.as_seq().ok_or_else(|| {
                            SessionError::InvalidWrite(
                                "RemoveListItem requires a list/tuple target in HSON".into(),
                            )
                        })?;
                        patches.extend(plan_hson_seq_remove(source, seq, *index)?);
                    }
                    LeafWrite::MoveListItem { from, to, .. } => {
                        let seq = target_val.as_seq().ok_or_else(|| {
                            SessionError::InvalidWrite(
                                "MoveListItem requires a list/tuple target in HSON".into(),
                            )
                        })?;
                        patches.extend(plan_hson_seq_move(source, seq, *from, *to)?);
                    }
                    LeafWrite::SetMapEntry { key, value } => {
                        validate_no_hson_enum_payload(value)?;
                        let map = target_val.as_map().ok_or_else(|| {
                            SessionError::InvalidWrite(
                                "SetMapEntry requires a `.{ ... }` map target in HSON".into(),
                            )
                        })?;
                        let val_schema = match &property_schema.domain {
                            ValueDomain::Map { value: inner, .. } => inner.as_ref(),
                            _ => property_schema,
                        };
                        validate_literal_against_numeric_policy(value, val_schema)?;
                        if let Some(existing) = map.get(key) {
                            plan_hson_value_replacement(
                                source,
                                &existing.value,
                                value,
                                val_schema,
                                nl,
                                &mut patches,
                            );
                        } else {
                            let val_str = format_hson_literal(value, val_schema, None, "", nl);
                            patches.extend(plan_hson_map_insert(
                                source,
                                &spanned.comments,
                                map,
                                key,
                                &val_str,
                                nl,
                            ));
                        }
                    }
                    LeafWrite::RemoveMapEntry { key } => {
                        let map = target_val.as_map().ok_or_else(|| {
                            SessionError::InvalidWrite(
                                "RemoveMapEntry requires a `.{ ... }` map target in HSON".into(),
                            )
                        })?;
                        if let Some(entry) = map.get(key) {
                            let (del_range, inline_comment) = compute_hson_entry_deletion_range(
                                source,
                                &spanned,
                                map,
                                entry,
                            );
                            if let Some(c) = inline_comment {
                                allowed_deleted_comments.push(c);
                            }
                            patches.push(SourcePatch::replace(del_range, ""));
                        }
                    }
                    LeafWrite::SetDriverExpr { .. } | LeafWrite::ClearDriver { .. } => {}
                    LeafWrite::AppendSequentialModifier(_) => {
                        return Err(SessionError::InvalidWrite(
                            "AppendSequentialModifier is only supported on HKS fluent chains"
                                .into(),
                        ));
                    }
                }
            }
            HsonResolvedNode::Absent { effective_default } => {
                let Some(literal_to_insert) = materialize_absent_write(
                    write,
                    property_schema,
                    effective_default.as_ref(),
                    &mut effective_mask,
                )?
                else {
                    return Ok(PreparedSourceEdit {
                        plan: EditPlan::default()
                            .for_hson()
                            .with_expected_generation(source_generation),
                        changed: false,
                        effective_channel_mask: effective_mask,
                        postcondition: None,
                        pending_item_mutation: None,
                    });
                };
                validate_no_hson_enum_payload(&literal_to_insert)?;
                validate_literal_against_numeric_policy(&literal_to_insert, property_schema)?;
                patches.extend(plan_hson_absent_field_insertion(
                    source,
                    &spanned,
                    segments,
                    &literal_to_insert,
                    property_schema,
                    nl,
                )?);
            }
            HsonResolvedNode::Error { message, .. } => {
                return Err(SessionError::TargetNotFound(message));
            }
        }

        if patches.is_empty() {
            return Ok(PreparedSourceEdit {
                plan: EditPlan::default()
                    .for_hson()
                    .with_expected_generation(source_generation),
                changed: false,
                effective_channel_mask: effective_mask,
                postcondition: None,
                pending_item_mutation: None,
            });
        }

        let plan = build_protected_hson_plan(
            source,
            source_generation,
            &spanned,
            patches,
            &allowed_deleted_comments,
        )?;
        let edited_segments = segments.to_vec();
        let validator = self.validator_for(address);

        let postcondition: Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync> =
            Arc::new(move |_orig, patched| {
                let next_val =
                    hson::parse(patched).map_err(|e| format!("post-patch HSON parse failed: {e}"))?;
                verify_non_target_hson_path_unchanged(&orig_value, &next_val, &edited_segments)?;
                if let Some(validate) = &validator {
                    validate(patched)?;
                }
                Ok(())
            });

        Ok(PreparedSourceEdit {
            plan,
            changed: true,
            effective_channel_mask: effective_mask,
            postcondition: Some(postcondition),
            pending_item_mutation: None,
        })
    }

    pub fn plan_revert(
        &self,
        source: &str,
        source_generation: u64,
        schemas: &[PluginSchemaBundle],
        address: &PropertyAddress,
        property_schema: &PropertySchema,
        anchor: Option<&EditAnchor>,
    ) -> Result<PreparedSourceEdit, SessionError> {
        if let Some(anc) = anchor
            && anc.source_generation != source_generation
        {
            return Err(SessionError::StaleAnchor {
                expected_generation: anc.source_generation,
                actual_generation: source_generation,
            });
        }

        let orig_value = hson::parse(source)
            .map_err(|e| SessionError::InvalidWrite(format!("invalid base HSON: {e}")))?;
        let spanned = hson::parse_spanned(source)
            .map_err(|e| SessionError::InvalidWrite(format!("invalid base spanned HSON: {e}")))?;
        let root_schema = resolve_root_struct_schema(schemas, &address.target);
        let segments = address.path.segments();

        // Check if this is a required field that resets in-place instead of deleting its key.
        let resolved = navigate_hson_path(
            &spanned.root,
            root_schema,
            schemas,
            segments,
            property_schema,
        );
        let HsonResolvedNode::Present {
            value: present_val,
            field_meta,
            ..
        } = resolved
        else {
            return Ok(PreparedSourceEdit::unchanged(
                EditPlan::default()
                    .for_hson()
                    .with_expected_generation(source_generation),
            ));
        };

        if let Some(meta) = field_meta
            && meta.required
        {
            if let Some(default_lit) = &meta.default_const {
                return self.plan_write(
                    source,
                    source_generation,
                    schemas,
                    address,
                    property_schema,
                    &LeafWrite::SetLiteral(default_lit.clone()),
                    anchor,
                );
            }
            return Err(SessionError::InvalidWrite(format!(
                "required HSON field `{}` cannot be omitted without a default value",
                meta.name
            )));
        }

        // If reverting an individual channel/element (e.g. `canvasSize[0]`), rewrite that channel to default if known.
        if matches!(
            segments.last(),
            Some(PathSegment::Channel(_) | PathSegment::ListIndex(_))
        ) {
            if let Some(default_lit) = property_schema.meta.suggested_value.clone() {
                let nl = detect_newline(source);
                let mut patches = Vec::new();
                plan_hson_value_replacement(
                    source,
                    present_val,
                    &default_lit,
                    property_schema,
                    nl,
                    &mut patches,
                );
                if patches.is_empty() {
                    return Ok(PreparedSourceEdit::unchanged(
                        EditPlan::default()
                            .for_hson()
                            .with_expected_generation(source_generation),
                    ));
                }
                let plan =
                    build_protected_hson_plan(source, source_generation, &spanned, patches, &[])?;
                let edited_segments = segments.to_vec();
                let validator = self.validator_for(address);
                let postcondition: Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync> =
                    Arc::new(move |_orig, patched| {
                        let next_val = hson::parse(patched)
                            .map_err(|e| format!("post-revert HSON parse failed: {e}"))?;
                        verify_non_target_hson_path_unchanged(
                            &orig_value,
                            &next_val,
                            &edited_segments,
                        )?;
                        if let Some(validate) = &validator {
                            validate(patched)?;
                        }
                        Ok(())
                    });
                return Ok(PreparedSourceEdit {
                    plan,
                    changed: true,
                    effective_channel_mask: None,
                    postcondition: Some(postcondition),
                    pending_item_mutation: None,
                });
            }
            return Err(SessionError::InvalidWrite(
                "cannot revert individual sequence element without a default literal".into(),
            ));
        }

        // Build ancestor path (supporting intermediate `ListIndex` steps such as `items[0].name`!)
        // so we apply `EmptyContainerPolicy` cascade pruning ONLY across nested maps without ever
        // truncating at `ListIndex`!
        if segments.is_empty() {
            return Err(SessionError::InvalidWrite(
                "cannot revert root HSON map".into(),
            ));
        }

        let (del_range, pruned_segments, inline_comment) = plan_hson_key_deletion_with_pruning(
            source,
            &spanned,
            root_schema,
            schemas,
            segments,
        )?;
        let mut allowed_comments = Vec::new();
        if let Some(c) = inline_comment {
            allowed_comments.push(c);
        }

        let patches = vec![SourcePatch::replace(del_range, "")];
        let plan = build_protected_hson_plan(
            source,
            source_generation,
            &spanned,
            patches,
            &allowed_comments,
        )?;
        let validator = self.validator_for(address);
        let target_segments = segments.to_vec();

        let postcondition: Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync> =
            Arc::new(move |_orig, patched| {
                let next_val = hson::parse(patched)
                    .map_err(|e| format!("post-revert HSON parse failed: {e}"))?;
                verify_non_target_hson_path_unchanged(&orig_value, &next_val, &pruned_segments)?;
                if hson_lookup_by_segments(&next_val, &target_segments).is_some() {
                    return Err("reverted HSON field is still present after revert".into());
                }
                if let Some(validate) = &validator {
                    validate(patched)?;
                }
                Ok(())
            });

        Ok(PreparedSourceEdit {
            plan,
            changed: true,
            effective_channel_mask: None,
            postcondition: Some(postcondition),
            pending_item_mutation: None,
        })
    }
}

enum HsonResolvedNode<'a> {
    Present {
        value: &'a SpannedHsonValue,
        field_meta: Option<&'a StructFieldSchema>,
        parent_policy: EmptyContainerPolicy,
        key_for_revert: Option<String>,
    },
    Absent {
        effective_default: Option<PropertyLiteral>,
    },
    Error {
        message: String,
        span: Option<Span>,
    },
}

fn resolve_root_struct_schema<'a>(
    schemas: &'a [PluginSchemaBundle],
    target: &TargetId,
) -> Option<&'a StructSchema> {
    match target {
        TargetId::HsonRoot { schema } | TargetId::HksStructLiteral { schema, .. } => {
            find_struct_schema(schemas, schema)
        }
        TargetId::HksInvocation { .. } => None,
    }
}

fn find_struct_schema<'a>(
    schemas: &'a [PluginSchemaBundle],
    id: &StructSchemaRef,
) -> Option<&'a StructSchema> {
    schemas.iter().find_map(|b| b.struct_schema(id))
}

fn navigate_hson_path<'a>(
    root: &'a SpannedHsonValue,
    root_schema: Option<&'a StructSchema>,
    schemas: &'a [PluginSchemaBundle],
    segments: &[PathSegment],
    leaf_schema: &PropertySchema,
) -> HsonResolvedNode<'a> {
    let mut current_val = Some(root);
    let mut current_struct = root_schema;
    let mut last_field_meta: Option<&'a StructFieldSchema> = None;
    let mut parent_policy = root_schema
        .map(|s| s.empty_container_policy)
        .unwrap_or(EmptyContainerPolicy::Preserve);
    let mut key_for_revert: Option<String> = None;
    let mut fallback_default: Option<PropertyLiteral> = None;

    for (idx, seg) in segments.iter().enumerate() {
        let is_last = idx + 1 == segments.len();
        match seg {
            PathSegment::Field(name) | PathSegment::RootProp(name) => {
                let field_meta = current_struct.and_then(|s| s.field(name));
                if let Some( container_struct ) = current_struct {
                    parent_policy = container_struct.empty_container_policy;
                }
                let next_struct = field_meta.and_then(|fm| match &fm.property.domain {
                    ValueDomain::Struct(sref) => find_struct_schema(schemas, sref),
                    _ => None,
                });

                if let Some(val) = current_val {
                    let Some(map) = val.as_map() else {
                        return HsonResolvedNode::Error {
                            message: format!(
                                "expected `.{{ ... }}` map before field `{name}` in HSON"
                            ),
                            span: Some(val.span),
                        };
                    };
                    if let Some(entry) = map.get(name) {
                        current_val = Some(&entry.value);
                        last_field_meta = field_meta;
                        if is_last {
                            key_for_revert = Some(name.clone());
                        } else if let Some(fm) = field_meta {
                            parent_policy = resolve_container_policy(fm, next_struct);
                        }
                    } else {
                        current_val = None;
                        last_field_meta = field_meta;
                        fallback_default = compute_omitted_field_default(field_meta, next_struct);
                    }
                } else {
                    last_field_meta = field_meta;
                    fallback_default = compute_omitted_field_default(field_meta, next_struct);
                }
                current_struct = next_struct;
            }
            PathSegment::MapKey(key) => {
                if let Some(val) = current_val {
                    let Some(map) = val.as_map() else {
                        return HsonResolvedNode::Error {
                            message: format!("expected `.{{ ... }}` map before key `{key}`"),
                            span: Some(val.span),
                        };
                    };
                    if let Some(entry) = map.get(key) {
                        current_val = Some(&entry.value);
                        last_field_meta = None;
                        if is_last {
                            key_for_revert = Some(key.clone());
                        }
                    } else {
                        return HsonResolvedNode::Absent {
                            effective_default: None,
                        };
                    }
                } else {
                    return HsonResolvedNode::Absent {
                        effective_default: None,
                    };
                }
                current_struct = None;
            }
            PathSegment::Channel(ch) => {
                let index = usize::from(*ch);
                if let Some(val) = current_val {
                    let Some(seq) = val.as_seq() else {
                        return HsonResolvedNode::Error {
                            message: format!("expected tuple or list for channel {ch}"),
                            span: Some(val.span),
                        };
                    };
                    let Some(el) = seq.get(index) else {
                        return HsonResolvedNode::Absent {
                            effective_default: extract_channel_default(
                                fallback_default.as_ref().or_else(|| {
                                    last_field_meta.and_then(|f| f.default_const.as_ref())
                                }),
                                index,
                            ),
                        };
                    };
                    current_val = Some(&el.value);
                    key_for_revert = None;
                } else {
                    return HsonResolvedNode::Absent {
                        effective_default: extract_channel_default(
                            fallback_default.as_ref(),
                            index,
                        ),
                    };
                }
            }
            PathSegment::ListIndex(index) => {
                if let Some(val) = current_val {
                    let Some(seq) = val.as_seq() else {
                        return HsonResolvedNode::Error {
                            message: format!("expected list or tuple for index {index}"),
                            span: Some(val.span),
                        };
                    };
                    let Some(el) = seq.get(*index) else {
                        return HsonResolvedNode::Absent {
                            effective_default: None,
                        };
                    };
                    current_val = Some(&el.value);
                    key_for_revert = None;
                } else {
                    return HsonResolvedNode::Absent {
                        effective_default: None,
                    };
                }
            }
            PathSegment::Modifier(_)
            | PathSegment::ExclusiveGroup(_)
            | PathSegment::ModifierOccurrence { .. }
            | PathSegment::VariantPayload { .. } => {
                return HsonResolvedNode::Error {
                    message: format!("unsupported path segment `{seg:?}` in HSON document"),
                    span: current_val.map(|v| v.span),
                };
            }
        }
    }

    let _ = leaf_schema;
    match current_val {
        Some(value) => HsonResolvedNode::Present {
            value,
            field_meta: last_field_meta,
            parent_policy,
            key_for_revert,
        },
        None => HsonResolvedNode::Absent {
            effective_default: fallback_default,
        },
    }
}

fn compute_omitted_field_default(
    field_meta: Option<&StructFieldSchema>,
    nested_struct: Option<&StructSchema>,
) -> Option<PropertyLiteral> {
    if let Some(fm) = field_meta
        && let Some(def) = &fm.default_const
    {
        return Some(def.clone());
    }
    if let Some(st) = nested_struct
        && st.semantics != RecordSemantics::SparseMerge
    {
        let mut rec = hiraku_script::IndexMap::new();
        for f in &st.fields {
            if let Some(d) = &f.default_const {
                rec.insert(f.name.clone(), d.clone());
            }
        }
        if !rec.is_empty() {
            return Some(PropertyLiteral::Record(rec));
        }
    }
    None
}

fn extract_channel_default(
    parent_default: Option<&PropertyLiteral>,
    index: usize,
) -> Option<PropertyLiteral> {
    match parent_default? {
        PropertyLiteral::Vector(nums) => nums.get(index).copied().map(PropertyLiteral::Number),
        PropertyLiteral::List(items) => items.get(index).cloned(),
        _ => None,
    }
}

pub(crate) fn resolve_container_policy(
    field_meta: &StructFieldSchema,
    nested_struct: Option<&StructSchema>,
) -> EmptyContainerPolicy {
    if field_meta.property.empty_container_policy == EmptyContainerPolicy::PruneIfEquivalentToAbsent
    {
        return EmptyContainerPolicy::PruneIfEquivalentToAbsent;
    }
    if let Some(st) = nested_struct {
        if st.semantics == RecordSemantics::ReplaceWithDefaults {
            return EmptyContainerPolicy::Preserve;
        }
        if st.empty_container_policy == EmptyContainerPolicy::PruneIfEquivalentToAbsent {
            return EmptyContainerPolicy::PruneIfEquivalentToAbsent;
        }
    }
    EmptyContainerPolicy::Preserve
}

fn default_channel_mask_for_schema(property_schema: &PropertySchema) -> ChannelMask {
    match &property_schema.domain {
        ValueDomain::VecN { dim, .. } => ChannelMask::first_n(usize::from(*dim)),
        ValueDomain::Color => match &property_schema.subtype {
            PropertySubType::ColorSrgb { alpha: false, .. }
            | PropertySubType::ColorLinear { alpha: false, .. } => ChannelMask::RGB,
            _ => ChannelMask::RGBA,
        },
        _ => ChannelMask::CH0,
    }
}

fn spanned_value_to_read_value(
    source: &str,
    val: &SpannedHsonValue,
    property_schema: &PropertySchema,
    schemas: &[PluginSchemaBundle],
) -> (ReadValue, ChannelMask) {
    let raw = val.span.str_slice(source).to_owned();

    // Composite VecN / Color tuple or list in HSON (e.g. `canvasSize: (1920, 1080)`).
    if matches!(
        property_schema.domain,
        ValueDomain::VecN { .. } | ValueDomain::Color
    ) && let Some(seq) = val.as_seq()
    {
        let mut channels = Vec::with_capacity(seq.len());
        let mut mask = ChannelMask::NONE;
        for (idx, el) in seq.elements.iter().enumerate() {
            let el_raw = el.value_span.str_slice(source).to_owned();
            if let Some(num) = spanned_to_numeric_literal(&el.value) {
                channels.push(ChannelRead::Literal {
                    value: num,
                    raw_spelling: el_raw,
                });
                if let Ok(ch) = u8::try_from(idx) {
                    mask.insert(ch);
                }
            } else {
                channels.push(ChannelRead::Invalid { raw_text: el_raw });
            }
        }
        return (ReadValue::Composite { channels }, mask);
    }

    // Hex string color in HSON (`"#FF8040"`).
    if matches!(property_schema.domain, ValueDomain::Color)
        && let SpannedHsonKind::String { value: hex, .. } = &val.kind
        && let Some((rgba, has_a)) = parse_hex_color_bytes(hex)
    {
        let count = if has_a { 4 } else { 3 };
        let encoding = color_encoding_of(property_schema);
        let channels = rgba[..count]
            .iter()
            .map(|&b| {
                let num = match encoding {
                    ColorEncoding::Float01 => NumericLiteral::Float(f64::from(b) / 255.0),
                    ColorEncoding::Byte255 | ColorEncoding::HexString => {
                        NumericLiteral::Int(i64::from(b))
                    }
                };
                ChannelRead::Literal {
                    value: num,
                    raw_spelling: b.to_string(),
                }
            })
            .collect();
        return (
            ReadValue::Composite { channels },
            ChannelMask::first_n(count),
        );
    }

    let _ = schemas;
    let lit = spanned_to_property_literal(val);
    (
        ReadValue::Literal {
            value: lit,
            raw_spelling: Some(raw),
        },
        default_channel_mask_for_schema(property_schema),
    )
}

fn spanned_to_numeric_literal(val: &SpannedHsonValue) -> Option<NumericLiteral> {
    match &val.kind {
        SpannedHsonKind::Integer { value, .. } => Some(NumericLiteral::Int(*value)),
        SpannedHsonKind::Unsigned { value, .. } => Some(NumericLiteral::UInt(*value)),
        SpannedHsonKind::Float { value, .. } => Some(NumericLiteral::Float(*value)),
        _ => None,
    }
}

fn spanned_to_property_literal(val: &SpannedHsonValue) -> PropertyLiteral {
    match &val.kind {
        SpannedHsonKind::Null => PropertyLiteral::Null,
        SpannedHsonKind::Bool(b) => PropertyLiteral::Bool(*b),
        SpannedHsonKind::Integer { value, .. } => PropertyLiteral::Number(NumericLiteral::Int(*value)),
        SpannedHsonKind::Unsigned { value, .. } => {
            PropertyLiteral::Number(NumericLiteral::UInt(*value))
        }
        SpannedHsonKind::Float { value, .. } => {
            PropertyLiteral::Number(NumericLiteral::Float(*value))
        }
        SpannedHsonKind::String { value, .. } => PropertyLiteral::String(value.clone()),
        SpannedHsonKind::Symbol(sym) => PropertyLiteral::Enum {
            type_name: sym.qualifier.clone(),
            variant: sym.variant.clone(),
            payload: Vec::new(),
        },
        SpannedHsonKind::List(seq) | SpannedHsonKind::Tuple(seq) => {
            let items = seq
                .elements
                .iter()
                .map(|el| spanned_to_property_literal(&el.value))
                .collect();
            PropertyLiteral::List(items)
        }
        SpannedHsonKind::Map(map) => {
            let entries = map
                .entries
                .iter()
                .map(|(k, entry)| (k.clone(), spanned_to_property_literal(&entry.value)))
                .collect();
            PropertyLiteral::Record(entries)
        }
    }
}

fn plan_hson_seq_channel_patches(
    source: &str,
    seq: &SpannedHsonSeq,
    edit: &ChannelEdit,
    effective_mask: ChannelMask,
    property_schema: &PropertySchema,
    patches: &mut Vec<SourcePatch>,
) -> Result<(), SessionError> {
    let want_int = property_schema.domain.is_integer_only()
        || matches!(
            color_encoding_of(property_schema),
            ColorEncoding::Byte255
        ) && matches!(property_schema.domain, ValueDomain::Color);

    for (idx, el) in seq.elements.iter().enumerate() {
        let Ok(ch) = u8::try_from(idx) else {
            break;
        };
        if !effective_mask.contains(ch) {
            continue;
        }
        let Some(&num) = edit.values.get(idx) else {
            continue;
        };
        validate_single_numeric(num, property_schema)?;
        let formatted = format_numeric_for_hson(num, want_int, property_schema);
        if el.value_span.str_slice(source) != formatted {
            patches.push(SourcePatch::replace(el.value_span.range(), formatted));
        }
    }
    Ok(())
}

fn plan_hson_value_replacement(
    source: &str,
    existing: &SpannedHsonValue,
    new_lit: &PropertyLiteral,
    property_schema: &PropertySchema,
    nl: &str,
    patches: &mut Vec<SourcePatch>,
) {
    // Preserve `.srgb` vs `BlendSpace.srgb` qualifier when editing an existing symbol!
    if let (
        SpannedHsonKind::Symbol(sym),
        PropertyLiteral::Enum {
            type_name: None,
            variant,
            payload,
        },
    ) = (&existing.kind, new_lit)
        && payload.is_empty()
    {
        let clean_variant = variant.trim_start_matches('.');
        if sym.variant != clean_variant {
            patches.push(SourcePatch::replace(
                sym.variant_span.range(),
                clean_variant.to_owned(),
            ));
        }
        return;
    }

    let indent = line_indentation_at(source, existing.span.start);
    let formatted = format_hson_literal(new_lit, property_schema, Some(existing), &indent, nl);
    if existing.span.str_slice(source) != formatted {
        patches.push(SourcePatch::replace(existing.span.range(), formatted));
    }
}

fn materialize_absent_write(
    write: &LeafWrite,
    property_schema: &PropertySchema,
    effective_default: Option<&PropertyLiteral>,
    effective_mask: &mut Option<ChannelMask>,
) -> Result<Option<PropertyLiteral>, SessionError> {
    match write {
        LeafWrite::SetLiteral(lit) => Ok(Some(lit.clone())),
        LeafWrite::SelectVariant { variant, payload } => {
            if !payload.is_empty() {
                return Err(SessionError::InvalidWrite(
                    "HSON enum symbols do not support constructor payloads".into(),
                ));
            }
            Ok(Some(PropertyLiteral::Enum {
                type_name: None,
                variant: variant.clone(),
                payload: Vec::new(),
            }))
        }
        LeafWrite::SetChannels(edit) => {
            let dim = match &property_schema.domain {
                ValueDomain::VecN { dim, .. } => usize::from(*dim),
                ValueDomain::Color => match &property_schema.subtype {
                    PropertySubType::ColorSrgb { alpha: false, .. }
                    | PropertySubType::ColorLinear { alpha: false, .. } => 3,
                    _ => 4,
                },
                _ => edit.values.len().max(1),
            };
            let mask = edit.changed_mask & ChannelMask::first_n(dim);
            *effective_mask = Some(mask);
            if mask.is_empty() {
                return Ok(None);
            }
            let mut vec = match effective_default {
                Some(PropertyLiteral::Vector(v)) if v.len() == dim => v.clone(),
                Some(PropertyLiteral::List(items)) if items.len() == dim => items
                    .iter()
                    .map(|i| i.as_number().unwrap_or(NumericLiteral::Int(0)))
                    .collect(),
                _ => vec![NumericLiteral::Int(0); dim],
            };
            for (i, slot) in vec.iter_mut().enumerate() {
                if let Ok(ch) = u8::try_from(i)
                    && mask.contains(ch)
                    && let Some(&v) = edit.values.get(i)
                {
                    *slot = v;
                }
            }
            Ok(Some(PropertyLiteral::Vector(vec)))
        }
        LeafWrite::InsertListItem { value, .. } => {
            Ok(Some(PropertyLiteral::List(vec![value.clone()])))
        }
        LeafWrite::SetMapEntry { key, value } => {
            let mut map = hiraku_script::IndexMap::new();
            map.insert(key.clone(), value.clone());
            Ok(Some(PropertyLiteral::Record(map)))
        }
        _ => Err(SessionError::InvalidWrite(
            "cannot apply remove/move write on an absent HSON property".into(),
        )),
    }
}

fn plan_hson_absent_field_insertion(
    source: &str,
    spanned: &SpannedHsonDocument,
    segments: &[PathSegment],
    leaf_lit: &PropertyLiteral,
    property_schema: &PropertySchema,
    nl: &str,
) -> Result<Vec<SourcePatch>, SessionError> {
    let mut cur_val = &spanned.root;
    let mut depth = 0usize;

    while depth < segments.len() {
        match &segments[depth] {
            PathSegment::Field(key) | PathSegment::RootProp(key) | PathSegment::MapKey(key) => {
                let map = cur_val.as_map().ok_or_else(|| {
                    SessionError::InvalidWrite("expected `.{ ... }` map in HSON path".into())
                })?;
                if let Some(entry) = map.get(key) {
                    if depth + 1 == segments.len() {
                        return Ok(Vec::new());
                    }
                    cur_val = &entry.value;
                    depth += 1;
                } else {
                    break;
                }
            }
            PathSegment::ListIndex(idx) => {
                let seq = cur_val.as_seq().ok_or_else(|| {
                    SessionError::InvalidWrite("expected list/tuple for ListIndex in HSON".into())
                })?;
                let el = seq.get(*idx).ok_or_else(|| {
                    SessionError::InvalidWrite(format!("ListIndex {idx} out of bounds in HSON"))
                })?;
                cur_val = &el.value;
                depth += 1;
            }
            other => {
                return Err(SessionError::InvalidWrite(format!(
                    "cannot materialize absent HSON segment `{other:?}`"
                )));
            }
        }
    }

    if depth >= segments.len() {
        return Ok(Vec::new());
    }

    let cur_map = cur_val.as_map().ok_or_else(|| {
        SessionError::InvalidWrite("absent HSON insertion parent must be a `.{ ... }` map".into())
    })?;

    let mut remaining_fields = Vec::with_capacity(segments.len() - depth);
    for seg in &segments[depth..] {
        match seg {
            PathSegment::Field(k) | PathSegment::RootProp(k) | PathSegment::MapKey(k) => {
                remaining_fields.push(k.clone());
            }
            other => {
                return Err(SessionError::InvalidWrite(format!(
                    "cannot materialize non-field HSON segment `{other:?}` inside absent parent"
                )));
            }
        }
    }

    let missing_key = &remaining_fields[0];
    let base_indent = detect_map_entry_indent(source, cur_map);
    let value_text = format_nested_absent_hson_value(
        &remaining_fields[1..],
        leaf_lit,
        property_schema,
        &base_indent,
        nl,
    );
    Ok(plan_hson_map_insert(
        source,
        &spanned.comments,
        cur_map,
        missing_key,
        &value_text,
        nl,
    ))
}

fn format_nested_absent_hson_value(
    remaining_fields: &[String],
    leaf_lit: &PropertyLiteral,
    property_schema: &PropertySchema,
    current_indent: &str,
    nl: &str,
) -> String {
    let Some((first, rest)) = remaining_fields.split_first() else {
        return format_hson_literal(leaf_lit, property_schema, None, current_indent, nl);
    };
    let child_indent = format!("{current_indent}    ");
    let inner =
        format_nested_absent_hson_value(rest, leaf_lit, property_schema, &child_indent, nl);
    let formatted_key = format_hson_key(first, HsonKeyStyle::Ident);
    format!(".{{{nl}{child_indent}{formatted_key}: {inner},{nl}{current_indent}}}")
}

fn plan_hson_map_insert(
    source: &str,
    comments: &[hson::HsonCommentSpan],
    map: &SpannedHsonMap,
    key: &str,
    value_text: &str,
    nl: &str,
) -> Vec<SourcePatch> {
    let formatted_key = format_hson_key(key, HsonKeyStyle::Ident);
    let is_multiline = source[map.open_brace_span.end..map.close_brace_span.start].contains('\n');

    if map.entries.is_empty() {
        let has_inner_comments = comments.iter().any(|c| {
            c.span.start >= map.inner_span.start && c.span.end <= map.inner_span.end
        });
        if has_inner_comments {
            let parent_indent = line_indentation_at(source, map.span.start);
            let entry_indent = format!("{parent_indent}    ");
            if is_multiline {
                let before_close = &source[map.open_brace_span.end..map.close_brace_span.start];
                let leading = if before_close.trim_end_matches([' ', '\t']).ends_with('\n') {
                    // Insert right before `close_brace_span`'s own line indentation!
                    let close_line_indent_start =
                        map.close_brace_span.start - line_indentation_at(source, map.close_brace_span.start).len();
                    return vec![SourcePatch::insert(
                        close_line_indent_start,
                        format!("{entry_indent}{formatted_key}: {value_text},{nl}"),
                    )];
                } else {
                    format!("{nl}{entry_indent}{formatted_key}: {value_text},{nl}{parent_indent}")
                };
                return vec![SourcePatch::insert(map.close_brace_span.start, leading)];
            }
            return vec![SourcePatch::insert(
                map.close_brace_span.start,
                format!(" {formatted_key}: {value_text} "),
            )];
        }
        if is_multiline {
            let parent_indent = line_indentation_at(source, map.span.start);
            let entry_indent = format!("{parent_indent}    ");
            let text = format!("{nl}{entry_indent}{formatted_key}: {value_text},{nl}{parent_indent}");
            return vec![SourcePatch::replace(map.inner_span.range(), text)];
        }
        return vec![SourcePatch::replace(
            map.inner_span.range(),
            format!(" {formatted_key}: {value_text} "),
        )];
    }

    let Some((_, last_entry)) = map.entries.last() else {
        return Vec::new();
    };
    let any_trailing_comma = map
        .entries
        .values()
        .any(|e| e.trailing_comma_span.is_some());

    if is_multiline {
        let entry_indent = detect_map_entry_indent(source, map);
        let trailing = if any_trailing_comma { "," } else { "" };
        let mut patches = Vec::new();
        if last_entry.trailing_comma_span.is_none() && any_trailing_comma {
            patches.push(SourcePatch::insert(last_entry.value_span.end, ","));
            let line_end = end_of_entry_line_before_newline(
                source,
                last_entry.entry_span.end,
                map.close_brace_span.start,
            );
            patches.push(SourcePatch::insert(
                line_end,
                format!("{nl}{entry_indent}{formatted_key}: {value_text}{trailing}"),
            ));
        } else {
            let insert_at = end_of_entry_line_before_newline(
                source,
                last_entry.entry_span.end,
                map.close_brace_span.start,
            );
            let comma_prefix = if last_entry.trailing_comma_span.is_none() && !any_trailing_comma {
                ""
            } else {
                ""
            };
            patches.push(SourcePatch::insert(
                insert_at,
                format!("{comma_prefix}{nl}{entry_indent}{formatted_key}: {value_text}{trailing}"),
            ));
        }
        patches
    } else if last_entry.trailing_comma_span.is_some() {
        vec![SourcePatch::insert(
            last_entry.entry_span.end,
            format!(" {formatted_key}: {value_text},"),
        )]
    } else {
        vec![SourcePatch::insert(
            last_entry.entry_span.end,
            format!(", {formatted_key}: {value_text}"),
        )]
    }
}

fn plan_hson_key_deletion_with_pruning(
    source: &str,
    spanned: &SpannedHsonDocument,
    root_schema: Option<&StructSchema>,
    schemas: &[PluginSchemaBundle],
    segments: &[PathSegment],
) -> Result<(Range<usize>, Vec<PathSegment>, Option<Range<usize>>), SessionError> {
    struct MapChainLevel<'a> {
        seg_index: usize,
        parent_map: &'a SpannedHsonMap,
        entry: &'a SpannedHsonEntry,
        policy: EmptyContainerPolicy,
        is_required: bool,
    }

    let mut map_stack: Vec<MapChainLevel<'_>> = Vec::new();
    let mut cur_val = &spanned.root;
    let mut cur_struct = root_schema;

    for (idx, seg) in segments.iter().enumerate() {
        match seg {
            PathSegment::Field(field_name)
            | PathSegment::RootProp(field_name)
            | PathSegment::MapKey(field_name) => {
                let cur_map = cur_val.as_map().ok_or_else(|| {
                    SessionError::InvalidWrite("expected `.{ ... }` map in HSON path".into())
                })?;
                let entry = cur_map.get(field_name).ok_or_else(|| {
                    SessionError::TargetNotFound(format!(
                        "HSON field `{field_name}` is not present"
                    ))
                })?;
                let field_meta = cur_struct.and_then(|s| s.field(field_name));
                let next_struct = field_meta.and_then(|fm| match &fm.property.domain {
                    ValueDomain::Struct(sref) => find_struct_schema(schemas, sref),
                    _ => None,
                });
                let policy = field_meta
                    .map(|fm| resolve_container_policy(fm, next_struct))
                    .unwrap_or(EmptyContainerPolicy::Preserve);
                let is_required = field_meta.is_some_and(|fm| fm.required);
                map_stack.push(MapChainLevel {
                    seg_index: idx,
                    parent_map: cur_map,
                    entry,
                    policy,
                    is_required,
                });
                cur_val = &entry.value;
                cur_struct = next_struct;
            }
            PathSegment::ListIndex(list_idx) => {
                // Stepping through a list element resets cascade map pruning above the list
                // (never delete a list or its parent map key when reverting an inner field of `items[0]`!).
                map_stack.clear();
                let seq = cur_val.as_seq().ok_or_else(|| {
                    SessionError::InvalidWrite("expected list/tuple for ListIndex in HSON".into())
                })?;
                let el = seq.get(*list_idx).ok_or_else(|| {
                    SessionError::TargetNotFound(format!(
                        "HSON list index {list_idx} out of bounds"
                    ))
                })?;
                cur_val = &el.value;
                cur_struct = None;
            }
            other => {
                return Err(SessionError::InvalidWrite(format!(
                    "cannot revert unsupported HSON segment `{other:?}`"
                )));
            }
        }
    }

    if map_stack.is_empty() {
        return Err(SessionError::InvalidWrite(
            "HSON revert path must terminate on a map field".into(),
        ));
    }

    let mut delete_level = map_stack.len() - 1;
    while delete_level > 0 {
        let child = &map_stack[delete_level];
        let parent = &map_stack[delete_level - 1];
        let has_inner_comments = spanned.comments.iter().any(|c| {
            c.span.start >= parent.entry.value_span.start
                && c.span.end <= parent.entry.value_span.end
        });
        if child.parent_map.len() == 1
            && !parent.is_required
            && parent.policy == EmptyContainerPolicy::PruneIfEquivalentToAbsent
            && !has_inner_comments
        {
            delete_level -= 1;
        } else {
            break;
        }
    }

    let chosen = &map_stack[delete_level];
    let (del_range, inline_comment) =
        compute_hson_entry_deletion_range(source, spanned, chosen.parent_map, chosen.entry);
    let pruned_segments = segments[..=chosen.seg_index].to_vec();
    Ok((del_range, pruned_segments, inline_comment))
}

/// Computes the exact byte range to delete for `entry` inside `map` together with any absorbed
/// same-line trailing comment span belonging exclusively to `entry`.
fn compute_hson_entry_deletion_range(
    source: &str,
    spanned: &SpannedHsonDocument,
    map: &SpannedHsonMap,
    entry: &SpannedHsonEntry,
) -> (Range<usize>, Option<Range<usize>>) {
    let bytes = source.as_bytes();
    let entry_start = entry.entry_span.start;
    let entry_end = entry.entry_span.end;

    // 1. Scan left on the same line through pure horizontal whitespace (`' '` / `'\t'`).
    let mut line_ws_start = entry_start;
    while line_ws_start > map.open_brace_span.end
        && matches!(bytes[line_ws_start - 1], b' ' | b'\t')
    {
        line_ws_start -= 1;
    }
    let starts_own_line =
        line_ws_start > map.open_brace_span.end && bytes[line_ws_start - 1] == b'\n';

    // 2. Scan right on the same line after `entry_end` (up to `map.close_brace_span.start`).
    let mut cursor = entry_end;
    while cursor < map.close_brace_span.start && matches!(bytes[cursor], b' ' | b'\t') {
        cursor += 1;
    }

    let mut absorbed_inline_comment = None;
    if let Some(comment) = spanned
        .comments
        .iter()
        .find(|c| c.span.start == cursor && !source[c.span.range()].contains('\n'))
    {
        let mut after_comment = comment.span.end;
        while after_comment < map.close_brace_span.start
            && matches!(bytes[after_comment], b' ' | b'\t')
        {
            after_comment += 1;
        }
        if after_comment >= map.close_brace_span.start
            || matches!(bytes[after_comment], b'\r' | b'\n')
        {
            cursor = after_comment;
            absorbed_inline_comment = Some(comment.span.range());
        }
    }

    let ends_own_line_with_newline = if cursor < map.close_brace_span.start && bytes[cursor] == b'\r'
    {
        if cursor + 1 < source.len() && bytes[cursor + 1] == b'\n' {
            Some(cursor + 2)
        } else {
            Some(cursor + 1)
        }
    } else if cursor < map.close_brace_span.start && bytes[cursor] == b'\n' {
        Some(cursor + 1)
    } else {
        None
    };

    if starts_own_line && let Some(after_nl) = ends_own_line_with_newline {
        return (line_ws_start..after_nl, absorbed_inline_comment);
    }

    let entry_index = map.entries.get_index_of(&entry.key);
    if entry.trailing_comma_span.is_some() {
        let mut end = entry_end;
        while end < map.close_brace_span.start && matches!(bytes[end], b' ' | b'\t') {
            end += 1;
        }
        return (entry_start..end, None);
    }

    if let Some(idx) = entry_index
        && idx > 0
        && let Some((_, prev_entry)) = map.entries.get_index(idx - 1)
        && let Some(prev_comma) = prev_entry.trailing_comma_span
    {
        let between = &source[prev_comma.end..entry_start];
        let has_comment_between = spanned
            .comments
            .iter()
            .any(|c| c.span.start >= prev_comma.end && c.span.end <= entry_start);
        if !between.contains('\n') && !has_comment_between {
            return (prev_comma.start..entry_end, None);
        }
    }

    if map.len() == 1 && !source[map.inner_span.range()].contains('\n') {
        let has_comment = spanned.comments.iter().any(|c| {
            c.span.start >= map.inner_span.start && c.span.end <= map.inner_span.end
        });
        if !has_comment {
            return (map.inner_span.range(), None);
        }
    }

    (entry_start..entry_end, None)
}

fn plan_hson_seq_insert(
    source: &str,
    comments: &[hson::HsonCommentSpan],
    seq: &SpannedHsonSeq,
    index: Option<usize>,
    item_text: &str,
) -> Option<SourcePatch> {
    if seq.is_empty() {
        let text = if seq.style == HsonSeqStyle::Tuple {
            format!("{item_text},")
        } else {
            item_text.to_owned()
        };
        let has_inner_comments = comments
            .iter()
            .any(|c| c.span.start >= seq.inner_span.start && c.span.end <= seq.inner_span.end);
        if has_inner_comments {
            return Some(SourcePatch::insert(seq.close_span.start, text));
        }
        return Some(SourcePatch::replace(seq.inner_span.range(), text));
    }
    let idx = index.unwrap_or(seq.len()).min(seq.len());
    if idx < seq.len() {
        let target = &seq.elements[idx];
        Some(SourcePatch::insert(
            target.value_span.start,
            format!("{item_text}, "),
        ))
    } else {
        let last = seq.elements.last()?;
        let _ = source;
        if last.trailing_comma_span.is_some() {
            Some(SourcePatch::insert(
                last.element_span.end,
                format!(" {item_text},"),
            ))
        } else {
            Some(SourcePatch::insert(
                last.element_span.end,
                format!(", {item_text}"),
            ))
        }
    }
}

fn plan_hson_seq_remove(
    source: &str,
    seq: &SpannedHsonSeq,
    index: usize,
) -> Result<Vec<SourcePatch>, SessionError> {
    let Some(el) = seq.get(index) else {
        return Err(SessionError::InvalidWrite(format!(
            "list index {index} out of bounds (len {})",
            seq.len()
        )));
    };
    let bytes = source.as_bytes();
    // Preserve 1-tuple trailing comma `(remaining,)` when removing from a 2-element tuple `(a, b)`!
    let becomes_singleton_tuple = seq.style == HsonSeqStyle::Tuple && seq.len() == 2;

    if el.trailing_comma_span.is_some() {
        let mut end = el.element_span.end;
        while end < seq.close_span.start && matches!(bytes[end], b' ' | b'\t') {
            end += 1;
        }
        let mut patches = vec![SourcePatch::replace(el.element_span.start..end, "")];
        if becomes_singleton_tuple
            && let Some(other) = seq.get(1)
            && other.trailing_comma_span.is_none()
        {
            patches.push(SourcePatch::insert(other.value_span.end, ","));
        }
        Ok(patches)
    } else if index > 0
        && let Some(prev) = seq.get(index - 1)
        && let Some(prev_comma) = prev.trailing_comma_span
    {
        if becomes_singleton_tuple {
            // Keep `prev_comma` so `(a, b)` -> `(a,)` remains a valid 1-element tuple!
            let mut start = prev_comma.end;
            while start < el.element_span.start && matches!(bytes[start], b' ' | b'\t') {
                start += 1;
            }
            Ok(vec![SourcePatch::replace(
                prev_comma.end..el.element_span.end,
                "",
            )])
        } else {
            Ok(vec![SourcePatch::replace(
                prev_comma.start..el.element_span.end,
                "",
            )])
        }
    } else {
        Ok(vec![SourcePatch::replace(el.element_span.range(), "")])
    }
}

fn plan_hson_seq_move(
    source: &str,
    seq: &SpannedHsonSeq,
    from: usize,
    to: usize,
) -> Result<Vec<SourcePatch>, SessionError> {
    if from >= seq.len() || to >= seq.len() {
        return Err(SessionError::InvalidWrite(format!(
            "MoveListItem ({from} -> {to}) out of bounds (len {})",
            seq.len()
        )));
    }
    if from == to {
        return Ok(Vec::new());
    }
    // Replace only individual `value_span`s so all intervening comments, commas, and CRLF line breaks survive!
    let mut texts: Vec<&str> = seq
        .elements
        .iter()
        .map(|el| el.value_span.str_slice(source))
        .collect();
    let moved = texts.remove(from);
    texts.insert(to, moved);

    let mut patches = Vec::new();
    for (el, next_text) in seq.elements.iter().zip(texts) {
        if el.value_span.str_slice(source) != next_text {
            patches.push(SourcePatch::replace(
                el.value_span.range(),
                next_text.to_owned(),
            ));
        }
    }
    Ok(patches)
}

fn build_protected_hson_plan(
    source: &str,
    source_generation: u64,
    spanned: &SpannedHsonDocument,
    patches: Vec<SourcePatch>,
    allowed_deleted_comments: &[Range<usize>],
) -> Result<EditPlan, SessionError> {
    let mut plan = EditPlan::new(patches)
        .for_hson()
        .with_expected_generation(source_generation);

    // Protect EVERY comment in the HSON document EXCEPT an entry's own absorbed end-of-line comment!
    for comment in &spanned.comments {
        let cr = comment.span.range();
        if !allowed_deleted_comments.contains(&cr) {
            plan = plan
                .protect_span(source, cr)
                .map_err(SessionError::EditPlan)?;
        }
    }
    Ok(plan)
}

fn verify_non_target_hson_path_unchanged(
    orig: &HsonValue,
    patched: &HsonValue,
    edited_segments: &[PathSegment],
) -> Result<(), String> {
    let Some((head, tail)) = edited_segments.split_first() else {
        return Ok(());
    };
    match head {
        PathSegment::Field(name) | PathSegment::RootProp(name) | PathSegment::MapKey(name) => {
            let (Some(orig_map), Some(patched_map)) = (orig.as_map(), patched.as_map()) else {
                return Ok(());
            };
            for (k, orig_v) in orig_map {
                if k == name {
                    continue;
                }
                let Some(patched_v) = patched_map.get(k) else {
                    return Err(format!(
                        "untouched HSON field `{k}` disappeared during patch"
                    ));
                };
                if !hson_values_identical(orig_v, patched_v) {
                    return Err(format!(
                        "untouched HSON field `{k}` changed from `{orig_v:?}` to `{patched_v:?}`"
                    ));
                }
            }
            for k in patched_map.keys() {
                if k != name && !orig_map.contains_key(k) {
                    return Err(format!("unexpected extra HSON field `{k}` introduced"));
                }
            }
            if !tail.is_empty()
                && let (Some(orig_child), Some(patched_child)) =
                    (orig_map.get(name), patched_map.get(name))
            {
                verify_non_target_hson_path_unchanged(orig_child, patched_child, tail)?;
            }
            Ok(())
        }
        PathSegment::ListIndex(idx) => {
            let (Some(orig_arr), Some(patched_arr)) = (orig.as_array(), patched.as_array()) else {
                return Ok(());
            };
            if !tail.is_empty() {
                if orig_arr.len() != patched_arr.len() {
                    return Err("HSON list length changed unexpectedly during inner element edit".into());
                }
                for (i, (ov, pv)) in orig_arr.iter().zip(patched_arr).enumerate() {
                    if i == *idx {
                        verify_non_target_hson_path_unchanged(ov, pv, tail)?;
                    } else if !hson_values_identical(ov, pv) {
                        return Err(format!("untouched HSON list element [{i}] changed"));
                    }
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn hson_values_identical(a: &HsonValue, b: &HsonValue) -> bool {
    match (a, b) {
        (HsonValue::Float(fa), HsonValue::Float(fb)) => fa.to_bits() == fb.to_bits(),
        (HsonValue::Array(aa), HsonValue::Array(ab)) => {
            aa.len() == ab.len()
                && aa
                    .iter()
                    .zip(ab)
                    .all(|(x, y)| hson_values_identical(x, y))
        }
        (HsonValue::Map(ma), HsonValue::Map(mb)) => {
            ma.len() == mb.len()
                && ma
                    .iter()
                    .all(|(k, va)| mb.get(k).is_some_and(|vb| hson_values_identical(va, vb)))
        }
        _ => a == b,
    }
}

fn hson_lookup_by_segments<'a>(
    root: &'a HsonValue,
    segments: &[PathSegment],
) -> Option<&'a HsonValue> {
    let mut cur = root;
    for seg in segments {
        match seg {
            PathSegment::Field(f) | PathSegment::RootProp(f) | PathSegment::MapKey(f) => {
                let map: &HsonMap = cur.as_map()?;
                cur = map.get(f)?;
            }
            PathSegment::ListIndex(i) => {
                cur = cur.as_array()?.get(*i)?;
            }
            PathSegment::Channel(c) => {
                cur = cur.as_array()?.get(usize::from(*c))?;
            }
            _ => return None,
        }
    }
    Some(cur)
}

fn validate_no_hson_enum_payload(lit: &PropertyLiteral) -> Result<(), SessionError> {
    match lit {
        PropertyLiteral::Enum { payload, .. } if !payload.is_empty() => {
            Err(SessionError::InvalidWrite(
                "HSON enum symbols do not support constructor payloads".into(),
            ))
        }
        PropertyLiteral::List(items) => {
            for item in items {
                validate_no_hson_enum_payload(item)?;
            }
            Ok(())
        }
        PropertyLiteral::Record(entries) => {
            for val in entries.values() {
                validate_no_hson_enum_payload(val)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub(crate) fn validate_literal_against_numeric_policy(
    lit: &PropertyLiteral,
    property_schema: &PropertySchema,
) -> Result<(), SessionError> {
    match lit {
        PropertyLiteral::Number(num) => validate_single_numeric(*num, property_schema),
        PropertyLiteral::Dimension(dim) => {
            let constraints = match (&property_schema.subtype, &property_schema.domain) {
                (PropertySubType::Dimension(c), _) => Some(*c),
                (_, ValueDomain::Optional(inner)) => match inner.subtype {
                    PropertySubType::Dimension(c) => Some(c),
                    _ => None,
                },
                _ => None,
            };
            if let Some(c) = constraints {
                c.validate_value(*dim)
                    .map_err(|e| SessionError::InvalidWrite(e.to_string()))
            } else {
                dim.validate()
                    .map_err(|e| SessionError::InvalidWrite(e.to_string()))
            }
        }
        PropertyLiteral::Vector(nums) => {
            for &n in nums {
                validate_single_numeric(n, property_schema)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub(crate) fn validate_single_numeric(
    num: NumericLiteral,
    property_schema: &PropertySchema,
) -> Result<(), SessionError> {
    validate_single_numeric_with_policy(
        num,
        property_schema.domain.is_integer_only(),
        &property_schema.id,
        property_schema.numeric.as_ref(),
    )
}

pub(crate) fn validate_single_numeric_with_policy(
    num: NumericLiteral,
    is_integer_only: bool,
    prop_id: &str,
    policy: Option<&hiraku_schema::NumericPolicy>,
) -> Result<(), SessionError> {
    if !num.is_finite() {
        return Err(SessionError::InvalidWrite(
            "numeric literal must be finite".into(),
        ));
    }
    if is_integer_only && matches!(num, NumericLiteral::Float(v) if v.fract() != 0.0) {
        return Err(SessionError::InvalidWrite(format!(
            "integer property `{prop_id}` cannot accept fractional float {num:?}"
        )));
    }
    if let Some(policy) = policy {
        // Enforce real runtime contract strictly using exact integer-aware `accepts_literal` (Astra §2.2, §6.2).
        if let Some(contract) = &policy.runtime_contract
            && !contract.accepts_literal(num)
        {
            return Err(SessionError::InvalidWrite(format!(
                "value {num:?} violates engine runtime contract on `{prop_id}`"
            )));
        }
        if let Some(hard_min) = policy.authoring.hard_min
            && num.partial_cmp_numeric(NumericLiteral::Float(hard_min))
                == Some(std::cmp::Ordering::Less)
        {
            return Err(SessionError::InvalidWrite(format!(
                "value {num:?} is below authoring hard_min {hard_min} on `{prop_id}`"
            )));
        }
        if let Some(hard_max) = policy.authoring.hard_max
            && num.partial_cmp_numeric(NumericLiteral::Float(hard_max))
                == Some(std::cmp::Ordering::Greater)
        {
            return Err(SessionError::InvalidWrite(format!(
                "value {num:?} exceeds authoring hard_max {hard_max} on `{prop_id}`"
            )));
        }
    }
    Ok(())
}

fn color_encoding_of(property_schema: &PropertySchema) -> ColorEncoding {
    match &property_schema.subtype {
        PropertySubType::ColorSrgb { encoding, .. }
        | PropertySubType::ColorLinear { encoding, .. } => *encoding,
        _ => ColorEncoding::Byte255,
    }
}

pub(crate) fn parse_hex_color_bytes(raw: &str) -> Option<([u8; 4], bool)> {
    let hex = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    if !hex.is_ascii() {
        return None;
    }
    match hex.len() {
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some(([r, g, b, 255], false))
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some(([r, g, b, a], true))
        }
        _ => None,
    }
}

fn format_numeric_for_hson(
    num: NumericLiteral,
    want_int: bool,
    property_schema: &PropertySchema,
) -> String {
    if want_int {
        match num {
            NumericLiteral::Int(v) => return v.to_string(),
            NumericLiteral::UInt(v) => return v.to_string(),
            NumericLiteral::Float(v) | NumericLiteral::DurationMs(v) => {
                return (v.round() as i64).to_string();
            }
        }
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
        NumericLiteral::DurationMs(ms) => match property_schema.subtype {
            PropertySubType::DurationSec {
                literal_syntax: hiraku_schema::DurationSyntax::PlainSeconds,
            } => format_clean_float(ms / 1000.0, property_schema),
            _ => format_clean_float(ms, property_schema),
        },
    }
}

pub(crate) fn format_clean_float(value: f64, property_schema: &PropertySchema) -> String {
    let v = if value == 0.0 { 0.0 } else { value };
    if let Some(precision) = property_schema
        .numeric
        .as_ref()
        .and_then(|p| p.authoring.precision)
    {
        let formatted = format!("{:.prec$}", v, prec = usize::from(precision));
        if formatted.contains('.') {
            let trimmed = formatted.trim_end_matches('0');
            if trimmed.ends_with('.') {
                return format!("{trimmed}0");
            }
            return trimmed.to_owned();
        }
        return formatted;
    }
    if v.fract() == 0.0 {
        format!("{v:.1}")
    } else {
        v.to_string()
    }
}

fn format_hson_literal(
    lit: &PropertyLiteral,
    property_schema: &PropertySchema,
    existing: Option<&SpannedHsonValue>,
    indent: &str,
    nl: &str,
) -> String {
    match lit {
        PropertyLiteral::Null => "null".into(),
        PropertyLiteral::Bool(b) => b.to_string(),
        PropertyLiteral::Dimension(dim) => dim.to_hks_canonical(),
        PropertyLiteral::Number(num) => {
            let want_int = property_schema.domain.is_integer_only();
            format_numeric_for_hson(*num, want_int, property_schema)
        }
        PropertyLiteral::String(s) => {
            if let Some(SpannedHsonValue {
                kind:
                    SpannedHsonKind::String {
                        style: HsonStringStyle::SingleQuoted,
                        ..
                    },
                ..
            }) = existing
                && !s.contains('\'')
                && !s.contains('\n')
                && !s.contains('\r')
                && !s.contains('\\')
            {
                return format!("'{s}'");
            }
            quote_double_string(s)
        }
        PropertyLiteral::Enum {
            type_name,
            variant,
            payload,
        } => {
            let clean = variant.trim_start_matches('.');
            let _ = payload;
            match type_name {
                Some(ty) if !ty.is_empty() => format!("{ty}.{clean}"),
                _ => format!(".{clean}"),
            }
        }
        PropertyLiteral::Vector(nums) => {
            if matches!(property_schema.domain, ValueDomain::Color)
                && matches!(color_encoding_of(property_schema), ColorEncoding::HexString)
            {
                let bytes: Vec<u8> = nums
                    .iter()
                    .map(|n| n.to_lossy_f64().round().clamp(0.0, 255.0) as u8)
                    .collect();
                if bytes.len() >= 4 {
                    return format!(
                        "\"#{:02X}{:02X}{:02X}{:02X}\"",
                        bytes[0], bytes[1], bytes[2], bytes[3]
                    );
                } else if bytes.len() == 3 {
                    return format!("\"#{:02X}{:02X}{:02X}\"", bytes[0], bytes[1], bytes[2]);
                }
            }

            let want_int = property_schema.domain.is_integer_only()
                || (matches!(property_schema.domain, ValueDomain::Color)
                    && matches!(color_encoding_of(property_schema), ColorEncoding::Byte255));
            let parts: Vec<String> = nums
                .iter()
                .map(|n| format_numeric_for_hson(*n, want_int, property_schema))
                .collect();
            let use_tuple = match existing.and_then(SpannedHsonValue::as_seq) {
                Some(seq) => seq.style == HsonSeqStyle::Tuple,
                None => true,
            };
            if use_tuple {
                if parts.len() == 1 {
                    format!("({},)", parts[0])
                } else {
                    format!("({})", parts.join(", "))
                }
            } else {
                format!("[{}]", parts.join(", "))
            }
        }
        PropertyLiteral::List(items) => {
            let elem_schema = match &property_schema.domain {
                ValueDomain::List { item, .. } => item.as_ref(),
                _ => property_schema,
            };
            let parts: Vec<String> = items
                .iter()
                .map(|item| format_hson_literal(item, elem_schema, None, indent, nl))
                .collect();
            let use_tuple = existing
                .and_then(SpannedHsonValue::as_seq)
                .is_some_and(|s| s.style == HsonSeqStyle::Tuple);
            if use_tuple {
                if parts.len() == 1 {
                    format!("({},)", parts[0])
                } else {
                    format!("({})", parts.join(", "))
                }
            } else {
                format!("[{}]", parts.join(", "))
            }
        }
        PropertyLiteral::Record(entries) => {
            if entries.is_empty() {
                return ".{}".into();
            }
            let child_indent = format!("{indent}    ");
            let mut out = format!(".{{{nl}");
            for (k, v) in entries {
                let fk = format_hson_key(k, HsonKeyStyle::Ident);
                let fv = format_hson_literal(v, property_schema, None, &child_indent, nl);
                out.push_str(&format!("{child_indent}{fk}: {fv},{nl}"));
            }
            out.push_str(indent);
            out.push('}');
            out
        }
    }
}

pub(crate) fn format_hson_key(key: &str, preferred: HsonKeyStyle) -> String {
    let is_valid_ident = {
        let mut chars = key.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !matches!(key, "true" | "false" | "null")
    };
    if preferred == HsonKeyStyle::Ident && is_valid_ident {
        key.to_owned()
    } else {
        quote_double_string(key)
    }
}

pub(crate) fn quote_double_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(crate) fn detect_newline(source: &str) -> &'static str {
    if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

pub(crate) fn line_indentation_at(source: &str, offset: usize) -> String {
    let clamped = offset.min(source.len());
    let line_start = source[..clamped].rfind('\n').map_or(0, |pos| pos + 1);
    source[line_start..clamped]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

fn detect_map_entry_indent(source: &str, map: &SpannedHsonMap) -> String {
    if let Some((_, first)) = map.entries.first() {
        let ind = line_indentation_at(source, first.entry_span.start);
        if !ind.is_empty() {
            return ind;
        }
    }
    let parent = line_indentation_at(source, map.span.start);
    format!("{parent}    ")
}

fn end_of_entry_line_before_newline(source: &str, from: usize, limit: usize) -> usize {
    let bytes = source.as_bytes();
    let mut pos = from;
    while pos < limit && !matches!(bytes[pos], b'\r' | b'\n') {
        pos += 1;
    }
    pos
}

fn invalid_hson_snapshot(
    source: &str,
    message: String,
    property_schema: &PropertySchema,
) -> PropertySnapshot {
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
            code: Some("HSON-PARSE".into()),
            message,
            span: Some(Span::new_with_end(0, source.len())),
        }],
        anchor: None,
    }
}
