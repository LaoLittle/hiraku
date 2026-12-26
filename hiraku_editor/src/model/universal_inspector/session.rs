//! `PropertySession`, `PropertyCursor`, baseline-relative scrub transaction coordinator, and
//! stable list-item identity tracking (Astra Review §7.1–7.7, §8).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hiraku_schema::{
    CallableKey, ConditionExpr, ConditionValue, EnumSchema, EnumSchemaRef, InvocationSchema,
    PluginSchemaBundle, PreviewCapability, PropertySchema, RelativePropPath, StructSchema,
    StructSchemaRef, TruthValue, eval_condition,
};
use hiraku_script::Span;

use super::super::command_list::{EditPlan, EditPlanError, EditSyntaxMode, SourcePatch};
use super::super::project::{EditBatch, EditBatchError, EditorProject};
use super::hks_backend::HksSourceBackend;
use super::hson_backend::HsonSourceBackend;
use super::preview::{NoPreviewSink, PreviewMessage, PreviewPayload, PreviewSink};
use super::types::{
    ChannelMask, DocumentId, EditAnchor, InteractionToken, LeafWrite, OrderedListItemSnapshot,
    OverrideState, Presence, PropertyAddress, PropertyCapabilities, PropertyPath, PropertySnapshot,
    ReadValue, SessionDraftCache, SessionId, StableItemId, TargetId,
};

static NEXT_PROPERTY_SESSION_ID: AtomicU64 = AtomicU64::new(1);

fn alloc_property_session_id() -> SessionId {
    SessionId::new(NEXT_PROPERTY_SESSION_ID.fetch_add(1, Ordering::Relaxed))
}

/// Deferred list-item identity update applied ONLY after an edit plan is verified and committed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PendingItemMutation {
    Insert {
        doc: DocumentId,
        target: TargetId,
        key: String,
        initial_len: usize,
        index: usize,
    },
    Remove {
        doc: DocumentId,
        target: TargetId,
        key: String,
        initial_len: usize,
        index: usize,
    },
    Move {
        doc: DocumentId,
        target: TargetId,
        key: String,
        initial_len: usize,
        from: usize,
        to: usize,
    },
}

/// Verified edit plan and semantic/domain postcondition returned by a `SourceBackend`.
pub struct PreparedSourceEdit {
    pub plan: EditPlan,
    pub changed: bool,
    pub effective_channel_mask: Option<ChannelMask>,
    pub postcondition: Option<Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>>,
    pub(crate) pending_item_mutation: Option<PendingItemMutation>,
}

impl PreparedSourceEdit {
    pub fn unchanged(plan: EditPlan) -> Self {
        Self {
            plan,
            changed: false,
            effective_channel_mask: None,
            postcondition: None,
            pending_item_mutation: None,
        }
    }

    pub fn verify_and_apply(
        &self,
        base_source: &str,
        actual_generation: u64,
    ) -> Result<String, EditPlanError> {
        if let Some(check) = &self.postcondition {
            self.plan
                .apply_with_postconditions(base_source, actual_generation, |orig: &str, out: &str| {
                    check(orig, out)
                })
        } else {
            self.plan
                .apply_with_postconditions(base_source, actual_generation, ())
        }
    }
}

/// Structured failure returned by [`PropertySession`] read/preview/commit/revert operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionError {
    DocumentNotFound(DocumentId),
    StaleInteraction {
        expected_session: SessionId,
        actual_session: SessionId,
        expected_form_generation: u64,
        actual_form_generation: u64,
    },
    StaleAnchor {
        expected_generation: u64,
        actual_generation: u64,
    },
    StaleItemIdentity {
        expected: StableItemId,
        actual: Option<StableItemId>,
    },
    StaleExternalEdit {
        document: DocumentId,
    },
    ReadOnlyProperty {
        reason: String,
    },
    TargetNotFound(String),
    SchemaError(String),
    InvalidWrite(String),
    EditPlan(EditPlanError),
    Batch(EditBatchError),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DocumentNotFound(doc) => write!(formatter, "document `{doc}` not found"),
            Self::StaleInteraction {
                expected_session,
                actual_session,
                expected_form_generation,
                actual_form_generation,
            } => write!(
                formatter,
                "stale interaction token (session {:?} vs {:?}, form generation {} vs {})",
                actual_session, expected_session, actual_form_generation, expected_form_generation
            ),
            Self::StaleAnchor {
                expected_generation,
                actual_generation,
            } => write!(
                formatter,
                "stale edit anchor (expected generation {expected_generation}, actual {actual_generation})"
            ),
            Self::StaleItemIdentity { expected, actual } => write!(
                formatter,
                "stale list item identity (expected {:?}, found {:?})",
                expected, actual
            ),
            Self::StaleExternalEdit { document } => {
                write!(formatter, "document `{document}` was modified externally during scrub")
            }
            Self::ReadOnlyProperty { reason } => write!(formatter, "property is read-only: {reason}"),
            Self::TargetNotFound(msg) => write!(formatter, "target not found: {msg}"),
            Self::SchemaError(msg) => write!(formatter, "schema error: {msg}"),
            Self::InvalidWrite(msg) => write!(formatter, "invalid property write: {msg}"),
            Self::EditPlan(err) => write!(formatter, "edit plan failed: {err:?}"),
            Self::Batch(err) => write!(formatter, "batch edit failed: {err:?}"),
        }
    }
}

impl std::error::Error for SessionError {}

/// Outcome summary of a [`PropertySession`] preview, commit, revert, or multi-target batch write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEditReport {
    pub changed: bool,
    pub new_generation: Option<u64>,
    pub effective_channel_mask: Option<ChannelMask>,
}

/// Baseline snapshot captured at the start of an active scrub transaction so every intermediate
/// drag frame (`255 -> 0 -> 128`) computes patches against the immutable `baseline_source` rather
/// than cumulatively shifting spans (§8).
#[derive(Clone, Debug)]
struct ActiveScrubState {
    document: DocumentId,
    transaction_id: String,
    address: PropertyAddress,
    baseline_source: String,
    baseline_generation: u64,
    baseline_anchor: Option<EditAnchor>,
    last_applied_generation: u64,
    preview_capability: PreviewCapability,
    interaction_id: Option<u64>,
    poisoned_by_external_edit: bool,
}

#[derive(Clone, Debug, Default)]
struct TrackedItemEntry {
    ids: Vec<StableItemId>,
    fingerprints: Vec<String>,
    last_synced_generation: Option<u64>,
    mutated_via_session: bool,
}

/// Tracks session-stable [`StableItemId`]s for repeatable list / `.pose(...)` items across edits (§7.1).
#[derive(Clone, Debug, Default)]
pub struct StableItemTracker {
    next_id: u64,
    slots: BTreeMap<(DocumentId, TargetId, String), TrackedItemEntry>,
}

impl StableItemTracker {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            slots: BTreeMap::new(),
        }
    }

    pub fn alloc_id(&mut self) -> StableItemId {
        let id = StableItemId::new(self.next_id);
        self.next_id += 1;
        id
    }

    /// Synchronizes stable IDs against live `raw_items` and `source_generation`, preserving IDs
    /// across Inspector mutations while minting fresh IDs if an external text edit reordered or
    /// replaced items behind the session's back.
    pub fn sync_with_fingerprints(
        &mut self,
        doc: &DocumentId,
        target: &TargetId,
        key: &str,
        source_generation: u64,
        raw_items: &[String],
    ) -> Vec<StableItemId> {
        let mut next_id = self.next_id;
        let entry = self
            .slots
            .entry((doc.clone(), target.clone(), key.to_owned()))
            .or_default();

        let external_change = entry
            .last_synced_generation
            .is_some_and(|g| g != source_generation)
            && !entry.mutated_via_session
            && entry.fingerprints != raw_items;

        if external_change {
            // Reconcile longest matching subsequence / fresh IDs for externally altered items so
            // stale item IDs referencing externally deleted/reordered slots cannot mis-bind.
            let mut used = vec![false; entry.ids.len()];
            let mut next_ids = Vec::with_capacity(raw_items.len());
            for item_fp in raw_items {
                if let Some((pos, _)) = entry
                    .fingerprints
                    .iter()
                    .enumerate()
                    .find(|(idx, old_fp)| !used[*idx] && *old_fp == item_fp)
                {
                    used[pos] = true;
                    next_ids.push(entry.ids[pos]);
                } else {
                    next_ids.push(StableItemId::new(next_id));
                    next_id += 1;
                }
            }
            entry.ids = next_ids;
        } else {
            while entry.ids.len() < raw_items.len() {
                entry.ids.push(StableItemId::new(next_id));
                next_id += 1;
            }
            if entry.ids.len() > raw_items.len() {
                entry.ids.truncate(raw_items.len());
            }
        }

        entry.fingerprints = raw_items.to_vec();
        entry.last_synced_generation = Some(source_generation);
        entry.mutated_via_session = false;
        self.next_id = next_id;
        entry.ids.clone()
    }

    /// Ensures `count` stable IDs exist for `(doc, target, key)`.
    pub fn sync_len(
        &mut self,
        doc: &DocumentId,
        target: &TargetId,
        key: &str,
        count: usize,
    ) -> Vec<StableItemId> {
        let mut next_id = self.next_id;
        let entry = self
            .slots
            .entry((doc.clone(), target.clone(), key.to_owned()))
            .or_default();
        while entry.ids.len() < count {
            entry.ids.push(StableItemId::new(next_id));
            next_id += 1;
        }
        self.next_id = next_id;
        if entry.ids.len() > count {
            entry.ids.truncate(count);
        }
        entry.ids.clone()
    }

    pub fn current_ids(
        &self,
        doc: &DocumentId,
        target: &TargetId,
        key: &str,
    ) -> Option<&[StableItemId]> {
        self.slots
            .get(&(doc.clone(), target.clone(), key.to_owned()))
            .map(|e| e.ids.as_slice())
    }

    pub fn record_insert(
        &mut self,
        doc: &DocumentId,
        target: &TargetId,
        key: &str,
        index: usize,
    ) -> StableItemId {
        let id = self.alloc_id();
        let entry = self
            .slots
            .entry((doc.clone(), target.clone(), key.to_owned()))
            .or_default();
        let pos = index.min(entry.ids.len());
        entry.ids.insert(pos, id);
        if pos <= entry.fingerprints.len() {
            entry.fingerprints.insert(pos, String::new());
        }
        entry.mutated_via_session = true;
        id
    }

    pub fn record_remove(
        &mut self,
        doc: &DocumentId,
        target: &TargetId,
        key: &str,
        index: usize,
    ) -> Option<StableItemId> {
        let entry = self.slots.get_mut(&(doc.clone(), target.clone(), key.to_owned()))?;
        if index < entry.ids.len() {
            if index < entry.fingerprints.len() {
                entry.fingerprints.remove(index);
            }
            entry.mutated_via_session = true;
            Some(entry.ids.remove(index))
        } else {
            None
        }
    }

    pub fn record_move(
        &mut self,
        doc: &DocumentId,
        target: &TargetId,
        key: &str,
        from: usize,
        to: usize,
    ) {
        if let Some(entry) = self.slots.get_mut(&(doc.clone(), target.clone(), key.to_owned()))
            && from < entry.ids.len()
            && to < entry.ids.len()
            && from != to
        {
            let item = entry.ids.remove(from);
            entry.ids.insert(to, item);
            if from < entry.fingerprints.len() && to < entry.fingerprints.len() {
                let fp = entry.fingerprints.remove(from);
                entry.fingerprints.insert(to, fp);
            }
            entry.mutated_via_session = true;
        }
    }

    pub(crate) fn apply_pending(&mut self, mutation: PendingItemMutation) {
        match mutation {
            PendingItemMutation::Insert {
                doc,
                target,
                key,
                initial_len,
                index,
            } => {
                if self.current_ids(&doc, &target, &key).is_none() {
                    let _ = self.sync_len(&doc, &target, &key, initial_len);
                }
                self.record_insert(&doc, &target, &key, index);
            }
            PendingItemMutation::Remove {
                doc,
                target,
                key,
                initial_len,
                index,
            } => {
                if self.current_ids(&doc, &target, &key).is_none() {
                    let _ = self.sync_len(&doc, &target, &key, initial_len);
                }
                self.record_remove(&doc, &target, &key, index);
            }
            PendingItemMutation::Move {
                doc,
                target,
                key,
                initial_len,
                from,
                to,
            } => {
                if self.current_ids(&doc, &target, &key).is_none() {
                    let _ = self.sync_len(&doc, &target, &key, initial_len);
                }
                self.record_move(&doc, &target, &key, from, to);
            }
        }
    }
}

/// Unified Layer-2 Inspector coordinator connecting Layer-3 Drawers to [`HksSourceBackend`],
/// [`HsonSourceBackend`], [`EditorProject`] transactions, [`SessionDraftCache`], and an orthogonal
/// [`PreviewSink`] (Astra Review §7–§8).
pub struct PropertySession {
    session_id: SessionId,
    form_generation: u64,
    next_interaction_id: u64,
    retired_interactions: BTreeSet<u64>,
    preview_sequence: u64,
    schemas: Vec<PluginSchemaBundle>,
    pub hks_backend: HksSourceBackend,
    pub hson_backend: HsonSourceBackend,
    preview_sink: Box<dyn PreviewSink>,
    draft_cache: SessionDraftCache,
    item_tracker: StableItemTracker,
    active_scrub: Option<ActiveScrubState>,
}

impl Default for PropertySession {
    fn default() -> Self {
        Self::new()
    }
}

impl PropertySession {
    pub fn new() -> Self {
        Self {
            session_id: alloc_property_session_id(),
            form_generation: 1,
            next_interaction_id: 1,
            retired_interactions: BTreeSet::new(),
            preview_sequence: 0,
            schemas: Vec::new(),
            hks_backend: HksSourceBackend::new(),
            hson_backend: HsonSourceBackend::new(),
            preview_sink: Box::new(NoPreviewSink),
            draft_cache: SessionDraftCache::new(),
            item_tracker: StableItemTracker::new(),
            active_scrub: None,
        }
    }

    pub fn with_schema_bundles(mut self, bundles: Vec<PluginSchemaBundle>) -> Self {
        self.schemas = bundles;
        self
    }

    pub fn register_schema_bundle(&mut self, bundle: PluginSchemaBundle) {
        self.schemas.push(bundle);
        self.bump_form_generation();
    }

    pub fn set_schema_bundles(&mut self, bundles: Vec<PluginSchemaBundle>) {
        self.schemas = bundles;
        self.bump_form_generation();
    }

    pub fn schema_bundles(&self) -> &[PluginSchemaBundle] {
        &self.schemas
    }

    pub fn set_preview_sink(&mut self, sink: Box<dyn PreviewSink>) {
        self.preview_sink = sink;
    }

    pub fn session_id(&self) -> SessionId {
        self.session_id
    }

    pub fn form_generation(&self) -> u64 {
        self.form_generation
    }

    pub fn bump_form_generation(&mut self) -> u64 {
        self.form_generation = self.form_generation.wrapping_add(1);
        self.form_generation
    }

    pub fn mint_interaction_token(&mut self) -> InteractionToken {
        let id = self.next_interaction_id;
        self.next_interaction_id = self.next_interaction_id.wrapping_add(1);
        InteractionToken {
            session_id: self.session_id,
            form_generation: self.form_generation,
            interaction_id: id,
        }
    }

    pub fn validate_interaction_token(&self, token: &InteractionToken) -> Result<(), SessionError> {
        if token.session_id != self.session_id
            || token.form_generation != self.form_generation
            || token.interaction_id == 0
            || token.interaction_id >= self.next_interaction_id
            || self.retired_interactions.contains(&token.interaction_id)
        {
            return Err(SessionError::StaleInteraction {
                expected_session: self.session_id,
                actual_session: token.session_id,
                expected_form_generation: self.form_generation,
                actual_form_generation: token.form_generation,
            });
        }
        Ok(())
    }

    pub fn draft_cache(&self) -> &SessionDraftCache {
        &self.draft_cache
    }

    pub fn draft_cache_mut(&mut self) -> &mut SessionDraftCache {
        &mut self.draft_cache
    }

    pub fn item_tracker(&self) -> &StableItemTracker {
        &self.item_tracker
    }

    pub fn item_tracker_mut(&mut self) -> &mut StableItemTracker {
        &mut self.item_tracker
    }

    pub fn resolve_invocation_schema(&self, key: &CallableKey) -> Option<&InvocationSchema> {
        self.schemas.iter().find_map(|bundle| bundle.invocation(key))
    }

    pub fn resolve_struct_schema(&self, id: &StructSchemaRef) -> Option<&StructSchema> {
        self.schemas.iter().find_map(|bundle| bundle.struct_schema(id))
    }

    pub fn resolve_enum_schema(&self, id: &EnumSchemaRef) -> Option<&EnumSchema> {
        self.schemas.iter().find_map(|bundle| bundle.enum_schema(id))
    }

    /// Reads an orthogonal [`PropertySnapshot`] for `address` from `project`.
    pub fn read(
        &self,
        project: &EditorProject,
        address: &PropertyAddress,
        property_schema: &PropertySchema,
    ) -> PropertySnapshot {
        let Some((source, generation)) = read_doc_source_and_generation(project, &address.document) else {
            return missing_document_snapshot(&address.document);
        };
        if matches!(address.target, TargetId::HsonRoot { .. }) || address.document.is_hson() {
            self.hson_backend.read_property(
                &source,
                generation,
                &self.schemas,
                address,
                property_schema,
            )
        } else {
            self.hks_backend.read_property(
                &source,
                generation,
                &self.schemas,
                address,
                property_schema,
                Some(&self.item_tracker),
            )
        }
    }

    /// Aggregates snapshots across multiple selected targets into a multi-edit [`PropertySnapshot`]
    /// (preserving per-channel `Literal` / `Driven` / `Mixed` orthogonality on composite values!).
    pub fn read_multi(
        &self,
        project: &EditorProject,
        addresses: &[PropertyAddress],
        property_schema: &PropertySchema,
    ) -> PropertySnapshot {
        let Some((first, rest)) = addresses.split_first() else {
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
        let mut combined = self.read(project, first, property_schema);
        if rest.is_empty() {
            return combined;
        }
        let mut any_revert = combined.override_state.show_override_accent();
        for addr in rest {
            let next = self.read(project, addr, property_schema);
            any_revert |= next.override_state.show_override_accent();
            if combined.presence != next.presence {
                combined.presence = Presence::Mixed;
            }
            if combined.override_state != next.override_state {
                combined.override_state = OverrideState::Mixed {
                    can_revert_any: any_revert,
                };
            }
            combined.capabilities.can_write &= next.capabilities.can_write;
            combined.capabilities.can_revert |= next.capabilities.can_revert;
            combined.capabilities.allow_driver &= next.capabilities.allow_driver;
            combined.capabilities.writable_channels &= next.capabilities.writable_channels;
            combined.value = merge_read_values(&combined.value, &next.value);
            combined.diagnostics.extend(next.diagnostics);
        }
        combined.anchor = None;
        combined
    }

    /// Enumerates repeatable `OrderedList` fluent items (such as `.pose(...)`) with session-stable
    /// [`StableItemId`]s and generation-stamped [`EditAnchor`]s.
    pub fn read_ordered_list_items(
        &mut self,
        project: &EditorProject,
        base_address: &PropertyAddress,
        method: &str,
        item_schema: &PropertySchema,
    ) -> Vec<OrderedListItemSnapshot> {
        let Some((source, generation)) =
            read_doc_source_and_generation(project, &base_address.document)
        else {
            return Vec::new();
        };
        self.hks_backend.read_ordered_list_items(
            &source,
            generation,
            &self.schemas,
            base_address,
            method,
            item_schema,
            &mut self.item_tracker,
        )
    }

    /// Evaluates a 3-valued [`ConditionExpr`] (`visible_when`, `enabled_when`, `active_when`)
    /// relative to `address` against live sibling properties in `project`.
    pub fn eval_condition_at(
        &self,
        project: &EditorProject,
        address: &PropertyAddress,
        condition: &ConditionExpr,
    ) -> TruthValue {
        let dummy_schema = PropertySchema::new("__cond_probe", hiraku_schema::ValueDomain::String);
        eval_condition(condition, &|rel: &RelativePropPath| {
            let Some(sibling_path) = address.path.resolve_relative(rel) else {
                return ConditionValue::DynamicOrUnknown { is_set: None };
            };
            let sibling_addr = address.with_path(sibling_path);
            let schema = self
                .lookup_property_schema_for_address(&sibling_addr)
                .unwrap_or_else(|| dummy_schema.clone());
            self.read(project, &sibling_addr, &schema)
                .to_condition_value()
        })
    }

    /// Live 60Hz drag/color scrub preview: computes patches relative to the immutable scrub
    /// baseline (`original_source`) so multi-frame drags (`255 -> 0 -> 128`) never accumulate span
    /// drift, never push onto `undo_stack`, and reject mid-scrub external edits (§7.6–7.7, §8).
    pub fn scrub_preview(
        &mut self,
        project: &mut EditorProject,
        address: &PropertyAddress,
        property_schema: &PropertySchema,
        write: LeafWrite,
        anchor: Option<&EditAnchor>,
        token: Option<InteractionToken>,
    ) -> Result<SessionEditReport, SessionError> {
        if let Some(tok) = &token {
            self.validate_interaction_token(tok)?;
        }

        // If switching to a different property address, or starting a brand-new minted interaction
        // after an earlier poisoned scrub, finalize/clear the previous scrub state first.
        if let Some(existing) = &self.active_scrub {
            let new_fresh_interaction = token.is_some_and(|t| {
                Some(t.interaction_id) != existing.interaction_id && existing.poisoned_by_external_edit
            });
            if existing.address != *address {
                if !existing.poisoned_by_external_edit {
                    let prev_doc = existing.document.0.clone();
                    let prev_tx = existing.transaction_id.clone();
                    let _ = project.commit_edit_transaction(&prev_doc, &prev_tx);
                }
                self.active_scrub = None;
            } else if new_fresh_interaction {
                self.active_scrub = None;
            }
        }

        if self.active_scrub.is_none() {
            let (base_source, base_gen) = ensure_and_read_doc(project, &address.document)?;
            if let Some(anc) = anchor
                && anc.source_generation != base_gen
            {
                return Err(SessionError::StaleAnchor {
                    expected_generation: anc.source_generation,
                    actual_generation: base_gen,
                });
            }
            let tx_id = format!("ui-session-{}-{}", self.session_id.0, address.path);
            if !project.begin_edit_transaction(address.document.as_str(), &tx_id) {
                return Err(SessionError::DocumentNotFound(address.document.clone()));
            }
            self.active_scrub = Some(ActiveScrubState {
                document: address.document.clone(),
                transaction_id: tx_id,
                address: address.clone(),
                baseline_source: base_source,
                baseline_generation: base_gen,
                baseline_anchor: anchor.cloned(),
                last_applied_generation: base_gen,
                preview_capability: property_schema.meta.preview,
                interaction_id: token.map(|t| t.interaction_id),
                poisoned_by_external_edit: false,
            });
        }

        // Check whether the active scrub was already poisoned by an earlier external edit!
        if self
            .active_scrub
            .as_ref()
            .is_some_and(|s| s.poisoned_by_external_edit)
        {
            return Err(SessionError::StaleExternalEdit {
                document: address.document.clone(),
            });
        }

        let (
            tx_id,
            baseline_source,
            baseline_gen,
            baseline_anchor,
            expected_live_gen,
            scrub_cap,
            scrub_interaction,
        ) = {
            let scrub = self.active_scrub.as_ref().ok_or_else(|| {
                SessionError::DocumentNotFound(address.document.clone())
            })?;
            (
                scrub.transaction_id.clone(),
                scrub.baseline_source.clone(),
                scrub.baseline_generation,
                scrub.baseline_anchor.clone(),
                scrub.last_applied_generation,
                scrub.preview_capability,
                scrub.interaction_id,
            )
        };

        // Detect external modification mid-scrub! Keep `active_scrub` in a poisoned state so any
        // trailing unanchored pointer-release `commit` from the same gesture is ALSO rejected
        // rather than overwriting the external edit!
        let (_, current_gen) = read_doc_source_and_generation(project, &address.document)
            .ok_or_else(|| SessionError::DocumentNotFound(address.document.clone()))?;
        if current_gen != expected_live_gen {
            if let Some(scrub) = self.active_scrub.as_mut() {
                scrub.poisoned_by_external_edit = true;
            }
            if let Some(id) = scrub_interaction {
                self.retired_interactions.insert(id);
            }
            // Finalize/drop project transaction state without rolling back the external edit!
            let _ = project.commit_edit_transaction(address.document.as_str(), &tx_id);
            self.emit_preview_cancel(project.revision, scrub_cap, Some(address.clone()));
            return Err(SessionError::StaleExternalEdit {
                document: address.document.clone(),
            });
        }

        let effective_anchor = baseline_anchor.as_ref().or(anchor);
        let prepared = self.plan_backend_write(
            &baseline_source,
            baseline_gen,
            address,
            property_schema,
            &write,
            effective_anchor,
        )?;
        let next_source = prepared
            .verify_and_apply(&baseline_source, baseline_gen)
            .map_err(SessionError::EditPlan)?;

        let changed =
            project.preview_transaction_source(address.document.as_str(), &tx_id, next_source);
        let updated_gen = read_doc_source_and_generation(project, &address.document)
            .map(|(_, g)| g)
            .unwrap_or(current_gen);
        if let Some(scrub) = self.active_scrub.as_mut() {
            scrub.last_applied_generation = updated_gen;
        }

        self.emit_preview_if_supported(project, address, property_schema);

        Ok(SessionEditReport {
            changed,
            new_generation: Some(updated_gen),
            effective_channel_mask: prepared.effective_channel_mask,
        })
    }

    /// Commits a property write as a single Undo step (finalizing an active scrub from its
    /// immutable baseline if one is open, or applying an atomic validated edit directly) (§7.6–7.7).
    pub fn commit(
        &mut self,
        project: &mut EditorProject,
        address: &PropertyAddress,
        property_schema: &PropertySchema,
        write: LeafWrite,
        anchor: Option<&EditAnchor>,
        token: Option<InteractionToken>,
    ) -> Result<SessionEditReport, SessionError> {
        if let Some(tok) = &token {
            self.validate_interaction_token(tok)?;
        }

        if let Some(existing) = &self.active_scrub
            && existing.address == *address
        {
            let fresh_superseding_token = token.is_some_and(|t| {
                Some(t.interaction_id) != existing.interaction_id && existing.poisoned_by_external_edit
            });
            if existing.poisoned_by_external_edit && !fresh_superseding_token {
                // Consume the poisoned scrub on release so subsequent discrete clicks work,
                // while rejecting THIS stale gesture release!
                if let Some(id) = existing.interaction_id {
                    self.retired_interactions.insert(id);
                }
                self.active_scrub = None;
                return Err(SessionError::StaleExternalEdit {
                    document: address.document.clone(),
                });
            }
            if fresh_superseding_token {
                self.active_scrub = None;
            }
        }

        self.cache_draft_before_write(project, address, property_schema, &write);

        if self
            .active_scrub
            .as_ref()
            .is_some_and(|s| s.address == *address)
        {
            let report =
                self.scrub_preview(project, address, property_schema, write, anchor, None)?;
            let Some(scrub) = self.active_scrub.take() else {
                return Err(SessionError::StaleExternalEdit {
                    document: address.document.clone(),
                });
            };
            if let Some(id) = scrub.interaction_id {
                self.retired_interactions.insert(id);
            }
            let committed = project
                .commit_edit_transaction(scrub.document.as_str(), &scrub.transaction_id);
            let new_gen = read_doc_source_and_generation(project, &address.document).map(|(_, g)| g);
            return Ok(SessionEditReport {
                changed: committed || report.changed,
                new_generation: new_gen,
                effective_channel_mask: report.effective_channel_mask,
            });
        }

        // Commit any unrelated non-poisoned active scrub before applying a discrete edit.
        if let Some(other) = self.active_scrub.take()
            && !other.poisoned_by_external_edit
        {
            let _ =
                project.commit_edit_transaction(other.document.as_str(), &other.transaction_id);
        }

        let (source, generation) = ensure_and_read_doc(project, &address.document)?;
        if let Some(anc) = anchor
            && anc.source_generation != generation
        {
            return Err(SessionError::StaleAnchor {
                expected_generation: anc.source_generation,
                actual_generation: generation,
            });
        }

        let prepared = self.plan_backend_write(
            &source,
            generation,
            address,
            property_schema,
            &write,
            anchor,
        )?;
        if !prepared.changed || prepared.plan.is_empty() {
            return Ok(SessionEditReport {
                changed: false,
                new_generation: Some(generation),
                effective_channel_mask: prepared.effective_channel_mask,
            });
        }

        let next_source = prepared
            .verify_and_apply(&source, generation)
            .map_err(SessionError::EditPlan)?;
        let applied = apply_committed_source(project, &address.document, next_source)?;
        if applied && let Some(mutation) = prepared.pending_item_mutation {
            self.item_tracker.apply_pending(mutation);
        }
        if let Some(tok) = token {
            self.retired_interactions.insert(tok.interaction_id);
        }
        let new_gen = read_doc_source_and_generation(project, &address.document).map(|(_, g)| g);
        self.emit_preview_if_supported(project, address, property_schema);

        Ok(SessionEditReport {
            changed: applied,
            new_generation: new_gen,
            effective_channel_mask: prepared.effective_channel_mask,
        })
    }

    /// Returns the [`PropertyAddress`] of the currently active scrub transaction, if any.
    pub fn active_scrub_address(&self) -> Option<&PropertyAddress> {
        self.active_scrub.as_ref().map(|s| &s.address)
    }

    /// Cancels an active scrub ONLY if `token` (when supplied) is still valid for the current
    /// session/form generation and `address` owns the active scrub transaction (`P1-04`).
    pub fn cancel_scrub_for(
        &mut self,
        project: &mut EditorProject,
        address: &PropertyAddress,
        token: Option<InteractionToken>,
    ) -> bool {
        if let Some(tok) = &token {
            if self.validate_interaction_token(tok).is_err() {
                return false;
            }
            if let Some(scrub) = &self.active_scrub
                && let Some(owner_id) = scrub.interaction_id
                && owner_id != tok.interaction_id
            {
                return false;
            }
        }
        if !self
            .active_scrub
            .as_ref()
            .is_some_and(|s| s.address == *address)
        {
            return false;
        }
        self.cancel_scrub(project)
    }

    /// Cancels an active scrub (e.g. on `Escape` or `PointerCancel`), restoring pre-scrub source
    /// and dirty flags with zero Undo history eviction even at full 80-entry capacity (§7.6, §13).
    pub fn cancel_scrub(&mut self, project: &mut EditorProject) -> bool {
        let Some(scrub) = self.active_scrub.take() else {
            return false;
        };
        if let Some(id) = scrub.interaction_id {
            self.retired_interactions.insert(id);
        }
        let (_, current_gen) = match read_doc_source_and_generation(project, &scrub.document) {
            Some(pair) => pair,
            None => return false,
        };
        if scrub.poisoned_by_external_edit || current_gen != scrub.last_applied_generation {
            let _ = project.commit_edit_transaction(scrub.document.as_str(), &scrub.transaction_id);
            self.emit_preview_cancel(
                project.revision,
                scrub.preview_capability,
                Some(scrub.address),
            );
            return false;
        }
        let cancelled =
            project.cancel_edit_transaction(scrub.document.as_str(), &scrub.transaction_id);
        self.emit_preview_cancel(
            project.revision,
            scrub.preview_capability,
            Some(scrub.address),
        );
        cancelled
    }

    /// Reverts an overridden property to its default/omitted state (`↺`), recording 1 Undo entry.
    pub fn revert_to_default(
        &mut self,
        project: &mut EditorProject,
        address: &PropertyAddress,
        property_schema: &PropertySchema,
        anchor: Option<&EditAnchor>,
        token: Option<InteractionToken>,
    ) -> Result<SessionEditReport, SessionError> {
        if let Some(tok) = &token {
            self.validate_interaction_token(tok)?;
        }
        if let Some(other) = self.active_scrub.take()
            && !other.poisoned_by_external_edit
        {
            let _ =
                project.commit_edit_transaction(other.document.as_str(), &other.transaction_id);
        }

        let (source, generation) = ensure_and_read_doc(project, &address.document)?;
        if let Some(anc) = anchor
            && anc.source_generation != generation
        {
            return Err(SessionError::StaleAnchor {
                expected_generation: anc.source_generation,
                actual_generation: generation,
            });
        }

        let prepared = if matches!(address.target, TargetId::HsonRoot { .. })
            || address.document.is_hson()
        {
            self.hson_backend.plan_revert(
                &source,
                generation,
                &self.schemas,
                address,
                property_schema,
                anchor,
            )?
        } else {
            self.hks_backend.plan_revert(
                &source,
                generation,
                &self.schemas,
                address,
                property_schema,
                anchor,
                &mut self.item_tracker,
            )?
        };

        if !prepared.changed || prepared.plan.is_empty() {
            return Ok(SessionEditReport {
                changed: false,
                new_generation: Some(generation),
                effective_channel_mask: None,
            });
        }

        let next_source = prepared
            .verify_and_apply(&source, generation)
            .map_err(SessionError::EditPlan)?;
        let applied = apply_committed_source(project, &address.document, next_source)?;
        if applied && let Some(mutation) = prepared.pending_item_mutation {
            self.item_tracker.apply_pending(mutation);
        }
        if let Some(tok) = token {
            self.retired_interactions.insert(tok.interaction_id);
        }
        let new_gen = read_doc_source_and_generation(project, &address.document).map(|(_, g)| g);

        Ok(SessionEditReport {
            changed: applied,
            new_generation: new_gen,
            effective_channel_mask: None,
        })
    }

    /// Commits an atomic multi-selection / cross-document write across `addresses` using
    /// [`EditorProject::apply_atomic_edit_batch`] (`Prepare All -> Validate All -> Apply All -> 1 Undo Group`).
    ///
    /// Supports BOTH cross-document targets AND multiple targets inside the **same** `.hks` or
    /// `.hson` document (handling earlier target byte-length shifts cleanly without postcondition
    /// cross-interference!).
    pub fn commit_multi(
        &mut self,
        project: &mut EditorProject,
        addresses: &[PropertyAddress],
        property_schema: &PropertySchema,
        write: LeafWrite,
    ) -> Result<SessionEditReport, SessionError> {
        if let Some(other) = self.active_scrub.take()
            && !other.poisoned_by_external_edit
        {
            let _ =
                project.commit_edit_transaction(other.document.as_str(), &other.transaction_id);
        }

        let mut by_doc: BTreeMap<DocumentId, Vec<PropertyAddress>> = BTreeMap::new();
        for addr in addresses {
            by_doc
                .entry(addr.document.clone())
                .or_default()
                .push(addr.clone());
        }

        let mut prepared_docs: Vec<(
            String,
            EditPlan,
            Option<Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>>,
        )> = Vec::new();
        let mut deferred_item_mutations: Vec<PendingItemMutation> = Vec::new();
        let mut combined_mask: Option<ChannelMask> = None;

        for (doc_id, mut doc_addrs) in by_doc {
            let (initial_source, generation) = ensure_and_read_doc(project, &doc_id)?;
            let is_hson = doc_id.is_hson();

            if doc_addrs.len() == 1 {
                let prep = self.plan_backend_write(
                    &initial_source,
                    generation,
                    &doc_addrs[0],
                    property_schema,
                    &write,
                    None,
                )?;
                if let Some(m) = prep.effective_channel_mask {
                    combined_mask = Some(combined_mask.map_or(m, |prev| prev | m));
                }
                if prep.changed && !prep.plan.is_empty() {
                    // Verify ahead of batch apply so every single-doc failure surfaces cleanly.
                    let _ = prep
                        .verify_and_apply(&initial_source, generation)
                        .map_err(SessionError::EditPlan)?;
                    if let Some(mut_op) = prep.pending_item_mutation {
                        deferred_item_mutations.push(mut_op);
                    }
                    prepared_docs.push((doc_id.0.clone(), prep.plan, prep.postcondition));
                }
                continue;
            }

            // Multiple targets in the SAME document: sequentially plan & verify each target against
            // `working_source`, remapping remaining target byte spans across each verified patch!
            let mut working_source = initial_source.clone();
            let mut any_doc_change = false;
            for idx in 0..doc_addrs.len() {
                let cur_addr = doc_addrs[idx].clone();
                let prep = self.plan_backend_write(
                    &working_source,
                    generation,
                    &cur_addr,
                    property_schema,
                    &write,
                    None,
                )?;
                if let Some(m) = prep.effective_channel_mask {
                    combined_mask = Some(combined_mask.map_or(m, |prev| prev | m));
                }
                if prep.changed && !prep.plan.is_empty() {
                    let next_working = prep
                        .verify_and_apply(&working_source, generation)
                        .map_err(SessionError::EditPlan)?;
                    for later in doc_addrs.iter_mut().skip(idx + 1) {
                        remap_address_through_patches(later, &prep.plan.patches);
                    }
                    if let Some(mut_op) = prep.pending_item_mutation {
                        deferred_item_mutations.push(mut_op);
                    }
                    working_source = next_working;
                    any_doc_change = true;
                }
            }

            if any_doc_change && working_source != initial_source {
                let syntax_mode = if is_hson {
                    EditSyntaxMode::Hson
                } else {
                    EditSyntaxMode::Hks
                };
                let doc_plan = EditPlan::new(vec![SourcePatch::replace(
                    0..initial_source.len(),
                    working_source,
                )])
                .with_expected_generation(generation)
                .with_syntax_mode(syntax_mode);
                prepared_docs.push((doc_id.0.clone(), doc_plan, None));
            }
        }

        if prepared_docs.is_empty() {
            return Ok(SessionEditReport {
                changed: false,
                new_generation: None,
                effective_channel_mask: combined_mask,
            });
        }

        let mut batch = EditBatch::new().with_label(format!("Edit {}", property_schema.id));
        for (doc_path, plan, maybe_check) in prepared_docs {
            if let Some(chk) = maybe_check {
                batch = batch.add_with_postcondition(doc_path, plan, move |orig, out| chk(orig, out));
            } else {
                batch = batch.add(doc_path, plan);
            }
        }

        let applied_docs = project
            .apply_atomic_edit_batch(batch)
            .map_err(SessionError::Batch)?;

        if !applied_docs.is_empty() {
            for mut_op in deferred_item_mutations {
                self.item_tracker.apply_pending(mut_op);
            }
        }

        Ok(SessionEditReport {
            changed: !applied_docs.is_empty(),
            new_generation: None,
            effective_channel_mask: combined_mask,
        })
    }

    /// Creates a path-scoped [`PropertyCursor`] view bound to `self` for ergonomic Drawer traversal.
    pub fn cursor<'a>(
        &'a mut self,
        address: PropertyAddress,
        schema: PropertySchema,
    ) -> PropertyCursor<'a> {
        PropertyCursor {
            session: self,
            address,
            schema,
        }
    }

    fn plan_backend_write(
        &mut self,
        source: &str,
        generation: u64,
        address: &PropertyAddress,
        property_schema: &PropertySchema,
        write: &LeafWrite,
        anchor: Option<&EditAnchor>,
    ) -> Result<PreparedSourceEdit, SessionError> {
        if matches!(address.target, TargetId::HsonRoot { .. }) || address.document.is_hson() {
            self.hson_backend.plan_write(
                source,
                generation,
                &self.schemas,
                address,
                property_schema,
                write,
                anchor,
            )
        } else {
            self.hks_backend.plan_write(
                source,
                generation,
                &self.schemas,
                address,
                property_schema,
                write,
                anchor,
                &mut self.item_tracker,
            )
        }
    }

    fn cache_draft_before_write(
        &mut self,
        project: &EditorProject,
        address: &PropertyAddress,
        property_schema: &PropertySchema,
        write: &LeafWrite,
    ) {
        match write {
            LeafWrite::SetDriverExpr { channel, .. } => {
                let snap = self.read(project, address, property_schema);
                match (channel, &snap.value) {
                    (None, ReadValue::Literal { value, raw_spelling }) => {
                        self.draft_cache
                            .remember_pre_driver_literal(address, None, value.clone());
                        if let Some(raw) = raw_spelling {
                            self.draft_cache.remember_raw_spelling(address, raw.clone());
                        }
                    }
                    (Some(ch), ReadValue::Composite { channels }) => {
                        if let Some(ch_read) = channels.get(usize::from(*ch))
                            && let Some(num) = ch_read.effective_number()
                        {
                            self.draft_cache.remember_pre_driver_literal(
                                address,
                                Some(*ch),
                                hiraku_schema::PropertyLiteral::Number(num),
                            );
                        }
                    }
                    _ => {}
                }
            }
            LeafWrite::SelectVariant { .. } => {
                let snap = self.read(project, address, property_schema);
                if let ReadValue::Literal {
                    value:
                        hiraku_schema::PropertyLiteral::Enum {
                            variant, payload, ..
                        },
                    ..
                } = snap.value
                    && !payload.is_empty()
                {
                    self.draft_cache
                        .remember_variant_payload(address, variant, payload);
                }
            }
            _ => {}
        }
    }

    fn emit_preview_if_supported(
        &mut self,
        project: &EditorProject,
        address: &PropertyAddress,
        property_schema: &PropertySchema,
    ) {
        let capability = property_schema.meta.preview;
        if !self.preview_sink.supports(capability) {
            return;
        }
        let snap = self.read(project, address, property_schema);
        let effective_literal = snap.value.effective_literal().cloned();
        self.preview_sequence = self.preview_sequence.wrapping_add(1);
        self.preview_sink.push_preview(PreviewMessage {
            session_id: self.session_id,
            sequence: self.preview_sequence,
            project_generation: project.revision,
            capability,
            kind: PreviewPayload::Apply {
                address: address.clone(),
                value: snap.value,
                effective_literal,
            },
        });
    }

    fn emit_preview_cancel(
        &mut self,
        project_revision: u64,
        capability: PreviewCapability,
        address: Option<PropertyAddress>,
    ) {
        if !self.preview_sink.supports(capability) {
            return;
        }
        self.preview_sequence = self.preview_sequence.wrapping_add(1);
        self.preview_sink.push_preview(PreviewMessage {
            session_id: self.session_id,
            sequence: self.preview_sequence,
            project_generation: project_revision,
            capability,
            kind: PreviewPayload::Cancel { address },
        });
    }

    fn lookup_property_schema_for_address(&self, address: &PropertyAddress) -> Option<PropertySchema> {
        match &address.target {
            TargetId::HsonRoot { schema } | TargetId::HksStructLiteral { schema, .. } => {
                self.lookup_in_struct(schema, address.path.segments())
            }
            TargetId::HksInvocation { callable, .. } => {
                let inv = self.resolve_invocation_schema(callable)?;
                match address.path.segments() {
                    [super::types::PathSegment::RootProp(prop_id), rest @ ..] => {
                        let proj = inv
                            .overloads
                            .iter()
                            .flat_map(|ov| &ov.projections)
                            .find(|p| p.property.id == *prop_id)?;
                        if rest.is_empty() {
                            Some(proj.property.clone())
                        } else if let hiraku_schema::ArgProjection::RecordExpand { schema, .. } =
                            &proj.projection
                        {
                            self.lookup_in_struct(schema, rest)
                        } else if let hiraku_schema::ValueDomain::Struct(sref) =
                            &proj.property.domain
                        {
                            self.lookup_in_struct(sref, rest)
                        } else {
                            None
                        }
                    }
                    [super::types::PathSegment::Field(_), ..] => {
                        let rec_schema = inv
                            .overloads
                            .iter()
                            .flat_map(|ov| &ov.projections)
                            .find_map(|p| match &p.projection {
                                hiraku_schema::ArgProjection::RecordExpand { schema, .. } => {
                                    Some(schema)
                                }
                                _ => None,
                            })?;
                        self.lookup_in_struct(rec_schema, address.path.segments())
                    }
                    [super::types::PathSegment::Modifier(method)]
                    | [super::types::PathSegment::ModifierOccurrence { method, .. }] => {
                        let modifier = inv.fluent_modifier(method)?;
                        modifier
                            .overloads
                            .first()
                            .and_then(|ov| ov.projections.first())
                            .map(|p| p.property.clone())
                    }
                    _ => None,
                }
            }
        }
    }

    fn lookup_in_struct(
        &self,
        schema_ref: &StructSchemaRef,
        segments: &[super::types::PathSegment],
    ) -> Option<PropertySchema> {
        let struct_schema = self.resolve_struct_schema(schema_ref)?;
        let (first, rest) = segments.split_first()?;
        let super::types::PathSegment::Field(field_name) = first else {
            return None;
        };
        let field = struct_schema.field(field_name)?;
        if rest.is_empty() {
            return Some(field.property.clone());
        }
        if let hiraku_schema::ValueDomain::Struct(nested_ref) = &field.property.domain {
            return self.lookup_in_struct(nested_ref, rest);
        }
        None
    }
}

/// Path-scoped cursor view over a [`PropertySession`], allowing Layer-3 Structural Drawers to
/// recursively derive child cursors without knowing whether the backing file is `.hks` or `.hson`.
pub struct PropertyCursor<'a> {
    pub session: &'a mut PropertySession,
    pub address: PropertyAddress,
    pub schema: PropertySchema,
}

impl<'a> PropertyCursor<'a> {
    pub fn path(&self) -> &PropertyPath {
        &self.address.path
    }

    pub fn read(&self, project: &EditorProject) -> PropertySnapshot {
        self.session.read(project, &self.address, &self.schema)
    }

    pub fn eval_condition(&self, project: &EditorProject, condition: &ConditionExpr) -> TruthValue {
        self.session
            .eval_condition_at(project, &self.address, condition)
    }

    pub fn scrub_preview(
        &mut self,
        project: &mut EditorProject,
        write: LeafWrite,
        anchor: Option<&EditAnchor>,
        token: Option<InteractionToken>,
    ) -> Result<SessionEditReport, SessionError> {
        self.session.scrub_preview(
            project,
            &self.address,
            &self.schema,
            write,
            anchor,
            token,
        )
    }

    pub fn commit(
        &mut self,
        project: &mut EditorProject,
        write: LeafWrite,
        anchor: Option<&EditAnchor>,
        token: Option<InteractionToken>,
    ) -> Result<SessionEditReport, SessionError> {
        self.session
            .commit(project, &self.address, &self.schema, write, anchor, token)
    }

    pub fn cancel_scrub(&mut self, project: &mut EditorProject) -> bool {
        self.session.cancel_scrub(project)
    }

    pub fn revert_to_default(
        &mut self,
        project: &mut EditorProject,
        anchor: Option<&EditAnchor>,
        token: Option<InteractionToken>,
    ) -> Result<SessionEditReport, SessionError> {
        self.session
            .revert_to_default(project, &self.address, &self.schema, anchor, token)
    }

    pub fn child(
        &mut self,
        segment: super::types::PathSegment,
        child_schema: PropertySchema,
    ) -> PropertyCursor<'_> {
        let next_address = self.address.child(segment);
        PropertyCursor {
            session: self.session,
            address: next_address,
            schema: child_schema,
        }
    }
}

fn remap_offset_through_patches(offset: usize, patches: &[SourcePatch]) -> usize {
    let mut sorted: Vec<&SourcePatch> = patches.iter().collect();
    sorted.sort_by_key(|p| (p.range.start, p.range.end));
    let mut delta = 0isize;
    for p in sorted {
        if p.range.end <= offset {
            delta += p.replacement.len() as isize - (p.range.end - p.range.start) as isize;
        }
    }
    (offset as isize + delta).max(0) as usize
}

fn remap_address_through_patches(address: &mut PropertyAddress, patches: &[SourcePatch]) {
    match &mut address.target {
        TargetId::HksInvocation { expr_range, .. }
        | TargetId::HksStructLiteral { expr_range, .. } => {
            expr_range.0 = remap_offset_through_patches(expr_range.0, patches);
            expr_range.1 = remap_offset_through_patches(expr_range.1, patches);
        }
        TargetId::HsonRoot { .. } => {}
    }
}

fn read_doc_source_and_generation(
    project: &EditorProject,
    doc_id: &DocumentId,
) -> Option<(String, u64)> {
    if doc_id.is_hson() {
        if let Some(hdoc) = project.hson_document(doc_id.as_str()) {
            return Some((hdoc.source.clone(), hdoc.source_generation));
        }
        let text = project.read_hson_text(doc_id.as_str()).ok()?;
        Some((text, 1))
    } else {
        let doc = project.documents.get(doc_id.as_str())?;
        Some((doc.source.clone(), doc.source_generation))
    }
}

fn ensure_and_read_doc(
    project: &mut EditorProject,
    doc_id: &DocumentId,
) -> Result<(String, u64), SessionError> {
    if doc_id.is_hson() {
        if project.hson_document(doc_id.as_str()).is_none() {
            let initial = project
                .read_hson_text(doc_id.as_str())
                .map_err(|_| SessionError::DocumentNotFound(doc_id.clone()))?;
            project
                .sync_hson_working_copy(doc_id.as_str(), &initial)
                .map_err(|_| SessionError::DocumentNotFound(doc_id.clone()))?;
        }
        let hdoc = project
            .hson_document(doc_id.as_str())
            .ok_or_else(|| SessionError::DocumentNotFound(doc_id.clone()))?;
        Ok((hdoc.source.clone(), hdoc.source_generation))
    } else {
        let doc = project
            .documents
            .get(doc_id.as_str())
            .ok_or_else(|| SessionError::DocumentNotFound(doc_id.clone()))?;
        Ok((doc.source.clone(), doc.source_generation))
    }
}

fn apply_committed_source(
    project: &mut EditorProject,
    doc_id: &DocumentId,
    next_source: String,
) -> Result<bool, SessionError> {
    if doc_id.is_hson() {
        project
            .apply_hson_edit(doc_id.as_str(), None, next_source)
            .map_err(SessionError::InvalidWrite)
    } else {
        Ok(project.apply_hks_source_edit(doc_id.as_str(), next_source))
    }
}

fn missing_document_snapshot(doc_id: &DocumentId) -> PropertySnapshot {
    PropertySnapshot {
        value: ReadValue::Invalid {
            raw_text: String::new(),
            message: format!("Document `{doc_id}` not found"),
        },
        presence: Presence::Absent,
        override_state: OverrideState::DefaultImplicit,
        capabilities: PropertyCapabilities {
            can_write: false,
            can_revert: false,
            allow_driver: false,
            expression_modes: Vec::new(),
            preview: hiraku_schema::PreviewCapability::None,
            writable_channels: ChannelMask::NONE,
            read_only_reason: Some(format!("Document `{doc_id}` is not loaded")),
        },
        diagnostics: vec![super::types::PropertyDiagnostic {
            severity: super::super::project::DiagnosticSeverity::Error,
            code: Some("INSPECTOR-DOC-MISSING".into()),
            message: format!("Document `{doc_id}` is not loaded"),
            span: Some(Span::new_with_end(0, 0)),
        }],
        anchor: None,
    }
}

fn merge_read_values(lhs: &ReadValue, rhs: &ReadValue) -> ReadValue {
    if lhs == rhs {
        return lhs.clone();
    }
    if let (
        ReadValue::Composite { channels: a_ch },
        ReadValue::Composite { channels: b_ch },
    ) = (lhs, rhs)
        && a_ch.len() == b_ch.len()
    {
        let merged = a_ch
            .iter()
            .zip(b_ch)
            .map(|(a, b)| {
                if a == b {
                    a.clone()
                } else {
                    super::types::ChannelRead::Mixed
                }
            })
            .collect();
        return ReadValue::Composite { channels: merged };
    }
    ReadValue::Mixed
}
