//! Execution-owned object storage. Values copy IDs, never object contents.
//! No locks or Rust pointers enter bytecode or snapshots.
use crate::{IndexMap, Value};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[cfg(test)]
mod boundary_tests;
#[cfg(test)]
mod byte_tests;
mod decode;
pub(crate) mod graph;
mod table;
mod validation;
use crate::limits::{MAX_GRAPH_VALUES, MAX_VALUE_BYTES, MAX_VALUE_DEPTH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ObjectId(pub u32);

#[derive(Clone)]
pub struct ObjectHeap {
    objects: table::ObjectTable,
    storage: Arc<crate::value_heap::ValueHeap>,
    validation: Arc<validation::ValidationCache>,
    // IDs are never reused, including after collection or snapshot restore.
    next_id: u32,
    last_collection: u32,
    last_collection_work: usize,
    last_live_work: usize,
    last_collection_bytes: usize,
    last_live_bytes: usize,
    immediate_objects: usize,
    immediate_bytes: usize,
    read_only: Arc<BTreeSet<ObjectId>>,
    /// Transient execution scope guard: any `ObjectId` with `id.0 < read_only_below`
    /// is treated as read-only without mutating `read_only`. Never serialized.
    read_only_below: u32,
    mutation_revision: u64,
}

impl Default for ObjectHeap {
    fn default() -> Self {
        static EMPTY: std::sync::OnceLock<ObjectHeap> = std::sync::OnceLock::new();
        EMPTY
            .get_or_init(|| Self {
                objects: table::ObjectTable::default(),
                storage: Arc::new(crate::value_heap::ValueHeap::default()),
                validation: Arc::new(validation::ValidationCache::default()),
                next_id: 0,
                last_collection: 0,
                last_collection_work: 0,
                last_live_work: 0,
                last_collection_bytes: 0,
                last_live_bytes: 0,
                immediate_objects: 0,
                immediate_bytes: 0,
                read_only: Arc::new(BTreeSet::new()),
                read_only_below: 0,
                mutation_revision: 0,
            })
            .clone()
    }
}

impl std::fmt::Debug for ObjectHeap {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ObjectHeap")
            .field("objects", &self.objects.len())
            .field("next_id", &self.next_id)
            .field("payload_bytes", &self.value_bytes())
            .finish_non_exhaustive()
    }
}

#[derive(Serialize)]
struct HeapSnapshot {
    objects: Vec<(ObjectId, Value)>,
    next_id: u32,
    read_only: BTreeSet<ObjectId>,
}

impl PartialEq for ObjectHeap {
    fn eq(&self, other: &Self) -> bool {
        self.shares_snapshot_with(other)
            || (self.next_id == other.next_id
                && self.read_only == other.read_only
                && self.objects.len() == other.objects.len()
                && self
                    .objects
                    .keys()
                    .all(|id| self.get(*id) == other.get(*id)))
    }
}
impl Serialize for ObjectHeap {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        HeapSnapshot {
            objects: self
                .objects
                .iter()
                .map(|(id, slot)| (*id, self.storage.unpack(*slot)))
                .collect(),
            next_id: self.next_id,
            read_only: (*self.read_only).clone(),
        }
        .serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for ObjectHeap {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        HeapSnapshot::deserialize(deserializer)?.into_heap()
    }
}

impl HeapSnapshot {
    // Validation/packing scratch must not remain on nested serde call stacks.
    #[inline(never)]
    fn into_heap<E: serde::de::Error>(self) -> Result<ObjectHeap, E> {
        let saved = self;
        if let Err(error) = graph::admit_roots(saved.objects.iter().map(|(_, value)| value)) {
            for (_, value) in saved.objects {
                graph::discard(value);
            }
            return Err(serde::de::Error::custom(error));
        }
        // Validate logical values before packing them into the runtime heap.
        // Object references can form cycles, but may not refer outside this
        // heap (portable closures have a distinct, explicitly owned scope).
        let ids: BTreeSet<_> = saved.objects.iter().map(|(id, _)| *id).collect();
        if ids.len() != saved.objects.len() {
            return Err(serde::de::Error::custom(
                "duplicate object ID in heap snapshot",
            ));
        }
        let mut validator = GraphValidator::default();
        validator
            .scope(IdScope::Snapshot(&ids), saved.next_id, &saved.read_only)
            .map_err(serde::de::Error::custom)?;
        for (_, value) in &saved.objects {
            validator
                .value(value, IdScope::Snapshot(&ids), 0)
                .map_err(serde::de::Error::custom)?;
        }
        let mut heap = ObjectHeap {
            next_id: saved.next_id,
            read_only: Arc::new(saved.read_only),
            ..ObjectHeap::default()
        };
        for (id, value) in saved.objects {
            let value = Arc::make_mut(&mut heap.storage)
                .pack(value)
                .map_err(serde::de::Error::custom)?;
            heap.immediate_objects += usize::from(!crate::value_heap::has_payload(value));
            heap.immediate_bytes += heap.storage.immediate_bytes(value);
            heap.objects.insert(id, value);
        }
        Ok(heap)
    }
}

impl ObjectHeap {
    /// Conservative, constant-time invalidation for aliased graph mutations.
    pub(crate) fn mutation_revision(&self) -> u64 {
        self.mutation_revision
    }

    #[inline]
    pub(crate) fn is_read_only(&self, id: ObjectId) -> bool {
        id.0 < self.read_only_below || self.read_only.contains(&id)
    }

    pub(crate) fn next_id(&self) -> u32 {
        self.next_id
    }

    pub(crate) fn set_read_only_below(&mut self, watermark: u32) -> u32 {
        std::mem::replace(&mut self.read_only_below, watermark)
    }

    /// Whether both snapshots retain the same immutable storage generation.
    /// This identity is process-local; save files use table indices instead.
    pub fn shares_snapshot_with(&self, other: &Self) -> bool {
        self.next_id == other.next_id
            && self.objects.shares_with(&other.objects)
            && Arc::ptr_eq(&self.storage, &other.storage)
            && Arc::ptr_eq(&self.read_only, &other.read_only)
    }
    /// Validate an entire execution-owned graph and its external roots before
    /// activation. Aliases and cycles are valid; dangling IDs are not. Every
    /// stored object is checked, including unreachable objects retained until
    /// the next collection. This does not grant host capabilities or validate
    /// module/function identities, which belong to the embedding/linker.
    pub fn validate_roots<'a>(
        &self,
        roots: impl IntoIterator<Item = &'a Value>,
    ) -> Result<(), crate::VmError> {
        GraphValidator::default().heap(self, roots, 0)
    }

    pub fn with_strings(strings: crate::SharedStrings) -> Self {
        Self {
            storage: Arc::new(crate::value_heap::ValueHeap::with_strings(strings)),
            ..Self::default()
        }
    }
    /// Apply an owned host update without breaking aliases to an existing record.
    pub fn update(&mut self, old: &Value, new: Value) -> Result<Value, crate::VmError> {
        if let Err(error) = graph::admit(&new) {
            graph::discard(new);
            return Err(error);
        }
        self.update_inner(old, new)
    }

    fn update_inner(&mut self, old: &Value, new: Value) -> Result<Value, crate::VmError> {
        let Value::Object(id) = old else {
            return self.import(new);
        };
        if matches!(new, Value::Object(_)) {
            return Ok(new);
        }
        let previous = self.get(*id)?;
        let merge =
            |heap: &mut Self, old: IndexMap<String, Value>, new: IndexMap<String, Value>| {
                new.into_iter()
                    .map(|(key, value)| {
                        let value = match old.get(&key) {
                            Some(old) => heap.update_inner(old, value)?,
                            None => heap.import(value)?,
                        };
                        Ok((key, value))
                    })
                    .collect::<Result<IndexMap<_, _>, crate::VmError>>()
            };
        let replacement = match (previous, new) {
            (Value::Map(old), Value::Map(new)) => Value::Map(merge(self, old, new)?),
            (
                Value::Typed {
                    type_id: old_type,
                    value: old,
                },
                Value::Typed {
                    type_id,
                    value: new,
                },
            ) if old_type == type_id => match (*old, *new) {
                (Value::Map(old), Value::Map(new)) => Value::Typed {
                    type_id,
                    value: Box::new(Value::Map(merge(self, old, new)?)),
                },
                (_, new) => {
                    return self.import(Value::Typed {
                        type_id,
                        value: Box::new(new),
                    });
                }
            },
            (_, new) => return self.import(new),
        };
        self.replace(*id, replacement)?;
        Ok(Value::Object(*id))
    }
    pub fn allocate(&mut self, value: Value) -> Result<Value, crate::VmError> {
        let Some(next) = self.next_id.checked_add(1).filter(|next| *next < u32::MAX) else {
            graph::discard(value);
            return Err(crate::VmError::ResourceLimit(
                "object identifier space exhausted",
            ));
        };
        if self.objects.len() >= MAX_GRAPH_VALUES {
            graph::discard(value);
            return Err(graph::budget_error());
        }
        let admitted = graph::admit_work(&value).and_then(|work| {
            if self.graph_work().saturating_add(work.values) > MAX_GRAPH_VALUES
                || self.value_bytes().saturating_add(work.bytes) > MAX_VALUE_BYTES
            {
                Err(graph::budget_error())
            } else {
                Ok(())
            }
        });
        if let Err(error) = admitted {
            graph::discard(value);
            return Err(error);
        }
        self.invalidate_validation()?;
        let slot = if let Some(slot) = crate::nanbox::Slot::immediate(&value) {
            slot
        } else {
            Arc::make_mut(&mut self.storage).pack(value)?
        };
        self.immediate_objects += usize::from(!crate::value_heap::has_payload(slot));
        self.immediate_bytes += self.storage.immediate_bytes(slot);
        let id = ObjectId(self.next_id);
        self.objects.insert(id, slot);
        self.next_id = next;
        Ok(Value::Object(id))
    }

    pub fn get(&self, id: ObjectId) -> Result<Value, crate::VmError> {
        self.objects
            .get(&id)
            .map(|slot| self.storage.unpack(*slot))
            .ok_or(crate::VmError::InvalidObject(id))
    }

    #[inline]
    pub(crate) fn slot_and_heap(
        &self,
        id: ObjectId,
    ) -> Result<(crate::nanbox::Slot, &crate::value_heap::ValueHeap), crate::VmError> {
        let slot = *self
            .objects
            .get(&id)
            .ok_or(crate::VmError::InvalidObject(id))?;
        Ok((slot, &self.storage))
    }

    pub(crate) fn object_bytes(&self, id: ObjectId) -> Result<usize, crate::VmError> {
        self.objects
            .get(&id)
            .map(|slot| self.storage.value_bytes(*slot))
            .ok_or(crate::VmError::InvalidObject(id))
    }

    pub(crate) fn optional_member_bytes(
        &self,
        id: ObjectId,
        name: &str,
    ) -> Result<Option<usize>, crate::VmError> {
        let slot = *self
            .objects
            .get(&id)
            .ok_or(crate::VmError::InvalidObject(id))?;
        self.storage.optional_member_bytes(slot, name)
    }

    pub(crate) fn member(&self, id: ObjectId, name: &str) -> Result<Value, crate::VmError> {
        let slot = self
            .objects
            .get(&id)
            .ok_or(crate::VmError::InvalidObject(id))?;
        self.storage.member(*slot, name)
    }

    pub(crate) fn optional_member(
        &self,
        id: ObjectId,
        name: &str,
    ) -> Result<Option<Value>, crate::VmError> {
        let slot = self
            .objects
            .get(&id)
            .ok_or(crate::VmError::InvalidObject(id))?;
        self.storage.optional_member(*slot, name)
    }

    pub(crate) fn set_member(
        &mut self,
        id: ObjectId,
        name: &str,
        value: Value,
    ) -> Result<(), crate::VmError> {
        let Some(revision) = self.mutation_revision.checked_add(1) else {
            graph::discard(value);
            return Err(crate::VmError::ResourceLimit(
                "object mutation revision exhausted",
            ));
        };
        if self.is_read_only(id) {
            graph::discard(value);
            return Err(crate::VmError::ReadOnlyValue);
        }
        let Some(slot) = self.objects.get(&id).copied() else {
            graph::discard(value);
            return Err(crate::VmError::InvalidObject(id));
        };
        if let Err(error) = self.invalidate_validation() {
            graph::discard(value);
            return Err(error);
        }
        Arc::make_mut(&mut self.storage).set_member(
            slot,
            name,
            value,
            (
                MAX_GRAPH_VALUES - self.immediate_objects,
                MAX_VALUE_BYTES - self.immediate_bytes,
            ),
        )?;
        self.mutation_revision = revision;
        Ok(())
    }

    pub fn replace(&mut self, id: ObjectId, value: Value) -> Result<(), crate::VmError> {
        let Some(revision) = self.mutation_revision.checked_add(1) else {
            graph::discard(value);
            return Err(crate::VmError::ResourceLimit(
                "object mutation revision exhausted",
            ));
        };
        if self.is_read_only(id) {
            graph::discard(value);
            return Err(crate::VmError::ReadOnlyValue);
        }
        let Some(previous) = self.objects.get(&id).copied() else {
            graph::discard(value);
            return Err(crate::VmError::InvalidObject(id));
        };
        let outside_values =
            self.immediate_objects - usize::from(!crate::value_heap::has_payload(previous));
        let outside_bytes = self.immediate_bytes - self.storage.immediate_bytes(previous);
        if let Err(error) = self.invalidate_validation() {
            graph::discard(value);
            return Err(error);
        }
        let storage = Arc::make_mut(&mut self.storage);
        let next = storage.replace(previous, value, outside_values, outside_bytes)?;
        self.immediate_objects =
            outside_values + usize::from(!crate::value_heap::has_payload(next));
        self.immediate_bytes = outside_bytes + storage.immediate_bytes(next);
        *self.objects.get_mut(&id).expect("validated object") = next;
        self.mutation_revision = revision;
        Ok(())
    }

    /// Rewrite only program coordinates, including inside frozen records. The
    /// candidate heap is private to navigation; the live heap is never mutated.
    pub(crate) fn rebase_values<E: From<crate::VmError>>(
        &mut self,
        mut rebase: impl FnMut(&mut Value) -> Result<bool, E>,
    ) -> Result<(), E> {
        let table = self.objects.clone();
        let frozen = std::mem::take(&mut self.read_only);
        let result = table.keys().try_for_each(|&id| {
            let mut value = self.get(id)?;
            if rebase(&mut value)? {
                self.replace(id, value)?;
            }
            Ok(())
        });
        self.read_only = frozen;
        result
    }

    /// Freeze a reachable graph, including aliases, nested records and cycles.
    /// Portable closures retain this property when their heaps are relocated.
    pub fn freeze(&mut self, root: &Value) -> Result<(), crate::VmError> {
        match root {
            Value::Unit
            | Value::Null
            | Value::Ellipsis
            | Value::Bool(_)
            | Value::Int(_)
            | Value::UInt(_)
            | Value::Number(_)
            | Value::Duration(_)
            | Value::String(_)
            | Value::Symbol(_)
            | Value::Selector(_)
            | Value::Module(_)
            | Value::Function { .. }
            | Value::Handle { .. }
            | Value::Task(_)
            | Value::Uninitialized => {
                graph::admit(root)?;
                return Ok(());
            }
            Value::Object(id) if id.0 < self.read_only_below => return Ok(()),
            _ => {}
        }
        graph::admit(root)?;
        let mut pending = Vec::new();
        crate::value_heap::visit_value_objects(root, &mut |id| pending.push(id));
        if pending.is_empty() {
            return Ok(());
        }
        let mut marked = BTreeSet::new();
        let mut slots = Vec::new();
        while let Some(id) = pending.pop() {
            if id.0 < self.read_only_below {
                continue;
            }
            if marked.insert(id) {
                if marked.len() > MAX_GRAPH_VALUES {
                    return Err(graph::budget_error());
                }
                let slot = *self
                    .objects
                    .get(&id)
                    .ok_or(crate::VmError::InvalidObject(id))?;
                self.storage
                    .visit_objects(slot, &mut slots, &mut |id| pending.push(id));
                if pending.len() > MAX_GRAPH_VALUES {
                    return Err(graph::budget_error());
                }
            }
        }
        if marked.is_empty() {
            return Ok(());
        }
        self.invalidate_validation()?;
        Arc::make_mut(&mut self.read_only).extend(marked);
        Ok(())
    }

    /// Bring owned host records into this execution. Existing object IDs are
    /// already part of the execution and must retain their identity.
    pub fn import(&mut self, value: Value) -> Result<Value, crate::VmError> {
        match &value {
            Value::Unit
            | Value::Null
            | Value::Ellipsis
            | Value::Bool(_)
            | Value::Int(_)
            | Value::UInt(_)
            | Value::Number(_)
            | Value::Duration(_)
            | Value::Symbol(_)
            | Value::Selector(_)
            | Value::Module(_)
            | Value::Function { .. }
            | Value::Handle { .. }
            | Value::Task(_)
            | Value::Uninitialized
            | Value::Object(_) => return Ok(value),
            Value::String(text) => {
                if text.len().saturating_add(graph::STRING_OVERHEAD) > MAX_VALUE_BYTES {
                    graph::discard(value);
                    return Err(graph::budget_error());
                }
                return Ok(value);
            }
            _ => {}
        }
        let admitted = match graph::admit_work(&value) {
            Ok(work) => work,
            Err(error) => {
                graph::discard(value);
                return Err(error);
            }
        };
        self.import_admitted_with_work(value, admitted)
    }

    /// Fast path when the caller has already admitted `value` via `graph::admit_work`.
    pub(crate) fn import_admitted_with_work(
        &mut self,
        value: Value,
        admitted: graph::ValueWork,
    ) -> Result<Value, crate::VmError> {
        match value {
            Value::Unit
            | Value::Null
            | Value::Ellipsis
            | Value::Bool(_)
            | Value::Int(_)
            | Value::UInt(_)
            | Value::Number(_)
            | Value::Duration(_)
            | Value::String(_)
            | Value::Symbol(_)
            | Value::Selector(_)
            | Value::Module(_)
            | Value::Function { .. }
            | Value::Handle { .. }
            | Value::Task(_)
            | Value::Uninitialized
            | Value::Object(_) => return Ok(value),
            Value::Closure {
                type_bindings,
                module,
                region,
                captures,
                objects: Some(objects),
            } => {
                return self.import_closure_heap(type_bindings, module, region, captures, objects);
            }
            _ => {}
        }
        let mut budget = graph::RewriteBudget::default();
        budget.charge_bytes(admitted.copy_bytes)?;
        // Every record is admitted before its ID is committed. Failed imports
        // may leave unreachable records for the next safe-point collection.
        let staged = self;
        let result = graph::rewrite(
            value,
            |id, _| Ok(graph::ObjectAction::Keep(Value::Object(id))),
            |value, _| match value {
                Value::Map(_) => staged.allocate(value),
                Value::Typed { type_id, value } => match *value {
                    Value::Map(fields) => staged.allocate(Value::Typed {
                        type_id,
                        value: Box::new(Value::Map(fields)),
                    }),
                    value => Ok(Value::Typed {
                        type_id,
                        value: Box::new(value),
                    }),
                },
                Value::Closure {
                    type_bindings,
                    module,
                    region,
                    captures,
                    objects: Some(objects),
                } => staged.import_closure_heap(type_bindings, module, region, captures, objects),
                value => Ok(value),
            },
            true,
            &mut budget,
            false,
        )?;
        Ok(result)
    }

    fn import_closure_heap(
        &mut self,
        type_bindings: Vec<(crate::SymbolId, crate::ScriptType)>,
        module: Option<u32>,
        region: u32,
        captures: Vec<Value>,
        objects: Box<ObjectHeap>,
    ) -> Result<Value, crate::VmError> {
        if objects.objects.len() == 0 && objects.next_id == 0 {
            return Ok(Value::Closure {
                type_bindings,
                module,
                region,
                captures,
                objects: None,
            });
        }
        let base = self.next_id;
        let next = base
            .checked_add(objects.next_id)
            .filter(|next| *next < u32::MAX)
            .ok_or(crate::VmError::ResourceLimit(
                "object identifier space exhausted",
            ))?;
        if self.objects.len().saturating_add(objects.objects.len()) > MAX_GRAPH_VALUES
            || self.graph_work().saturating_add(objects.graph_work()) > MAX_GRAPH_VALUES
            || self.value_bytes().saturating_add(objects.value_bytes()) > MAX_VALUE_BYTES
        {
            return Err(graph::budget_error());
        }
        self.invalidate_validation()?;
        for (id, slot) in objects.objects.iter() {
            let unpacked = objects.storage.unpack(*slot);
            let value = if base == 0 {
                unpacked
            } else {
                relocate(unpacked, base)?
            };
            let slot = Arc::make_mut(&mut self.storage).pack(value)?;
            self.immediate_objects += usize::from(!crate::value_heap::has_payload(slot));
            self.immediate_bytes += self.storage.immediate_bytes(slot);
            self.objects.insert(ObjectId(id.0 + base), slot);
        }
        Arc::make_mut(&mut self.read_only)
            .extend(objects.read_only.iter().map(|id| ObjectId(id.0 + base)));
        self.next_id = next;
        let captures = if base == 0 {
            captures
        } else {
            captures
                .into_iter()
                .map(|value| relocate(value, base))
                .collect::<Result<_, _>>()?
        };
        Ok(Value::Closure {
            type_bindings,
            module,
            region,
            captures,
            objects: None,
        })
    }

    /// Read an owned view at a host boundary. Cyclic graphs remain supported in
    /// the VM/snapshot, but cannot be flattened to a host record tree.
    pub fn export(&self, value: &Value) -> Result<Value, crate::VmError> {
        let admitted = graph::admit_work(value)?;
        let mut budget = graph::RewriteBudget::default();
        budget.charge_bytes(admitted.copy_bytes)?;
        self.export_admitted(value.clone(), &mut budget)
    }

    /// Export one host operation in place with a cumulative copy/work budget.
    /// On failure the caller must discard the bounded partial result.
    pub fn export_values<'a>(
        &self,
        values: impl IntoIterator<Item = &'a mut Value>,
    ) -> Result<(), crate::VmError> {
        let mut budget = graph::RewriteBudget::default();
        for value in values {
            let admitted = graph::admit_work(value)?;
            budget.charge_bytes(admitted.copy_bytes)?;
            let owned = std::mem::replace(value, Value::Unit);
            *value = self.export_admitted(owned, &mut budget)?;
        }
        Ok(())
    }

    pub(crate) fn export_admitted(
        &self,
        value: Value,
        budget: &mut graph::RewriteBudget,
    ) -> Result<Value, crate::VmError> {
        match value {
            Value::Unit
            | Value::Null
            | Value::Ellipsis
            | Value::Bool(_)
            | Value::Int(_)
            | Value::UInt(_)
            | Value::Number(_)
            | Value::Duration(_)
            | Value::String(_)
            | Value::Symbol(_)
            | Value::Selector(_)
            | Value::Module(_)
            | Value::Function { .. }
            | Value::Handle { .. }
            | Value::Task(_)
            | Value::Uninitialized => return Ok(value),
            Value::Closure {
                type_bindings,
                module,
                region,
                captures,
                objects: None,
            } => {
                if !slice_has_object_ref(&captures) {
                    let heap_overhead =
                        graph::closure_bytes(0, 0, true) - graph::closure_bytes(0, 0, false);
                    budget.charge_bytes(heap_overhead)?;
                    return Ok(Value::Closure {
                        type_bindings,
                        module,
                        region,
                        captures,
                        objects: Some(Box::new(Self::default())),
                    });
                }
                let mut heap = Self::default();
                let captures = self.copy_reachable(captures, &mut heap, budget)?;
                let result = Value::Closure {
                    type_bindings,
                    module,
                    region,
                    captures,
                    objects: Some(Box::new(heap)),
                };
                graph::admit(&result)?;
                return Ok(result);
            }
            _ => {}
        }
        let result = graph::rewrite(
            value,
            |id, budget| {
                let slot = *self
                    .objects
                    .get(&id)
                    .ok_or(crate::VmError::InvalidObject(id))?;
                budget.charge_bytes(self.storage.copy_bytes(slot))?;
                self.get(id).map(graph::ObjectAction::Expand)
            },
            |value, budget| {
                if let Value::Closure {
                    type_bindings,
                    module,
                    region,
                    captures,
                    objects: None,
                } = value
                {
                    if !slice_has_object_ref(&captures) {
                        return Ok(Value::Closure {
                            type_bindings,
                            module,
                            region,
                            captures,
                            objects: Some(Box::new(Self::default())),
                        });
                    }
                    let mut heap = Self::default();
                    let captures = self.copy_reachable(captures, &mut heap, budget)?;
                    Ok(Value::Closure {
                        type_bindings,
                        module,
                        region,
                        captures,
                        objects: Some(Box::new(heap)),
                    })
                } else {
                    Ok(value)
                }
            },
            false,
            budget,
            false,
        )?;
        graph::admit(&result)?;
        Ok(result)
    }

    /// Collect unreachable records at an embedding-controlled safe point.
    /// The caller must supply roots from *every* VM sharing this heap as well
    /// as any values retained by the host. Portable closures own separate heaps.
    /// Validation finishes before sweeping, so an invalid root never causes a
    /// partially applied collection. IDs remain stable and are never recycled.
    pub fn collect<'a>(
        &mut self,
        roots: impl IntoIterator<Item = &'a Value>,
    ) -> Result<usize, crate::VmError> {
        self.collect_with_roots(|visit| {
            for root in roots {
                graph::admit(root)?;
                crate::value_heap::visit_value_objects(root, visit);
            }
            Ok(())
        })
    }

    /// Enumerate execution-owned roots directly from compact frame storage.
    pub fn collect_with_roots(
        &mut self,
        roots: impl FnOnce(&mut dyn FnMut(ObjectId)) -> Result<(), crate::VmError>,
    ) -> Result<usize, crate::VmError> {
        let mut marked = BTreeSet::new();
        let mut pending = Vec::new();
        roots(&mut |id| {
            if marked.insert(id) {
                pending.push(id);
            }
        })?;
        let mut slots = Vec::new();
        while let Some(id) = pending.pop() {
            if marked.len() > MAX_GRAPH_VALUES {
                return Err(graph::budget_error());
            }
            let slot = *self
                .objects
                .get(&id)
                .ok_or(crate::VmError::InvalidObject(id))?;
            self.storage.visit_objects(slot, &mut slots, &mut |id| {
                if marked.insert(id) {
                    pending.push(id);
                }
            });
        }
        let previous = self.objects.len();
        if marked.len() == previous {
            self.last_collection = self.next_id;
            self.last_collection_work = self.storage.total_allocated_work();
            self.last_live_work = self
                .objects
                .len()
                .saturating_add(self.storage.allocated_work());
            self.last_collection_bytes = self.storage.total_allocated_bytes();
            self.last_live_bytes = self.value_bytes();
            return Ok(0);
        }
        self.invalidate_validation()?;
        let storage = Arc::make_mut(&mut self.storage);
        let mut removed_immediates = 0usize;
        let mut removed_bytes = 0usize;
        self.objects.retain(|id, slot| {
            if marked.contains(id) {
                true
            } else {
                removed_immediates += usize::from(!crate::value_heap::has_payload(*slot));
                removed_bytes += storage.immediate_bytes(*slot);
                storage.release(*slot);
                false
            }
        });
        self.immediate_objects -= removed_immediates;
        self.immediate_bytes -= removed_bytes;
        Arc::make_mut(&mut self.read_only).retain(|id| marked.contains(id));
        self.last_collection = self.next_id;
        self.last_collection_work = self.storage.total_allocated_work();
        self.last_live_work = self
            .objects
            .len()
            .saturating_add(self.storage.allocated_work());
        self.last_collection_bytes = self.storage.total_allocated_bytes();
        self.last_live_bytes = self.value_bytes();
        Ok(previous - self.objects.len())
    }

    pub(crate) fn graph_work(&self) -> usize {
        self.immediate_objects
            .saturating_add(self.storage.allocated_work())
    }

    pub fn value_bytes(&self) -> usize {
        self.immediate_bytes
            .saturating_add(self.storage.allocated_bytes())
    }

    pub fn live_objects(&self) -> usize {
        self.objects.len()
    }

    pub fn collection_due(&self) -> bool {
        let allocated = (self.next_id.saturating_sub(self.last_collection) as usize)
            .saturating_add(
                self.storage
                    .total_allocated_work()
                    .saturating_sub(self.last_collection_work),
            );
        let bytes = self
            .storage
            .total_allocated_bytes()
            .saturating_sub(self.last_collection_bytes);
        allocated >= self.last_live_work.max(1024).min(MAX_GRAPH_VALUES / 4)
            || bytes >= self.last_live_bytes.max(64 * 1024).min(MAX_VALUE_BYTES / 4)
            || ((allocated > 0 || bytes > 0)
                && (self.graph_work() >= MAX_GRAPH_VALUES * 3 / 4
                    || self.value_bytes() >= MAX_VALUE_BYTES * 3 / 4))
    }

    /// Reserve IDs while walking an explicit object worklist. Inline rewrites
    /// never recurse through object edges, preserving long chains and cycles.
    fn copy_reachable(
        &self,
        captures: Vec<Value>,
        target: &mut Self,
        budget: &mut graph::RewriteBudget,
    ) -> Result<Vec<Value>, crate::VmError> {
        let mut ids = BTreeMap::new();
        let mut pending = Vec::new();
        let copy = |value: Value,
                    target: &mut Self,
                    ids: &mut BTreeMap<ObjectId, ObjectId>,
                    pending: &mut Vec<ObjectId>,
                    budget: &mut graph::RewriteBudget| -> Result<Value, crate::VmError> {
            match value {
                Value::Unit
                | Value::Null
                | Value::Ellipsis
                | Value::Bool(_)
                | Value::Int(_)
                | Value::UInt(_)
                | Value::Number(_)
                | Value::Duration(_)
                | Value::String(_)
                | Value::Symbol(_)
                | Value::Selector(_)
                | Value::Module(_)
                | Value::Function { .. }
                | Value::Handle { .. }
                | Value::Task(_)
                | Value::Uninitialized => return Ok(value),
                Value::Object(id) => {
                    let target_id = if let Some(id) = ids.get(&id) {
                        *id
                    } else {
                        if ids.len() >= MAX_GRAPH_VALUES {
                            return Err(graph::budget_error());
                        }
                        let Value::Object(target_id) = target.allocate(Value::Unit)? else {
                            unreachable!("object allocation")
                        };
                        ids.insert(id, target_id);
                        pending.push(id);
                        target_id
                    };
                    return Ok(Value::Object(target_id));
                }
                _ => {}
            }
            graph::rewrite(
                value,
                |id, _| {
                    let target_id = if let Some(id) = ids.get(&id) {
                        *id
                    } else {
                        if ids.len() >= MAX_GRAPH_VALUES {
                            return Err(graph::budget_error());
                        }
                        let Value::Object(target_id) = target.allocate(Value::Unit)? else {
                            unreachable!("object allocation")
                        };
                        ids.insert(id, target_id);
                        pending.push(id);
                        target_id
                    };
                    Ok(graph::ObjectAction::Keep(Value::Object(target_id)))
                },
                |value, _| Ok(value),
                true,
                budget,
                false,
            )
        };
        let captures = captures
            .into_iter()
            .map(|value| copy(value, target, &mut ids, &mut pending, budget))
            .collect::<Result<_, _>>()?;
        while let Some(id) = pending.pop() {
            let slot = *self
                .objects
                .get(&id)
                .ok_or(crate::VmError::InvalidObject(id))?;
            budget.charge_bytes(self.storage.copy_bytes(slot))?;
            let value = copy(self.get(id)?, target, &mut ids, &mut pending, budget)?;
            let target_id = ids[&id];
            target.replace(target_id, value)?;
            if self.is_read_only(id) {
                target.invalidate_validation()?;
                Arc::make_mut(&mut target.read_only).insert(target_id);
            }
        }
        Ok(captures)
    }
}

// A graph is validated one stored value at a time, not by recursive traversal
// of ObjectIds. Consequently both cycles and arbitrarily long reference chains
// cost linear work and do not consume the Rust call stack. Inline containers
// and portable heap nesting are bounded separately.

#[derive(Clone, Copy)]
enum IdScope<'a> {
    Snapshot(&'a BTreeSet<ObjectId>),
    Heap(&'a table::ObjectTable),
}
impl IdScope<'_> {
    fn len(self) -> usize {
        match self {
            Self::Snapshot(ids) => ids.len(),
            Self::Heap(table) => table.len(),
        }
    }
    fn contains(self, id: &ObjectId) -> bool {
        match self {
            Self::Snapshot(ids) => ids.contains(id),
            Self::Heap(table) => table.get(id).is_some(),
        }
    }
    fn exceeds_boundary(self, next: u32) -> bool {
        match self {
            Self::Snapshot(ids) => ids.last().is_some_and(|id| id.0 >= next),
            Self::Heap(table) => table.keys().any(|id| id.0 >= next),
        }
    }
}

struct GraphValidator {
    remaining: usize,
    remaining_bytes: usize,
    max_depth: usize,
    copy_bytes: usize,
}

impl Default for GraphValidator {
    fn default() -> Self {
        Self {
            remaining: MAX_GRAPH_VALUES,
            remaining_bytes: MAX_VALUE_BYTES,
            max_depth: 0,
            copy_bytes: 0,
        }
    }
}

impl GraphValidator {
    fn scope(
        &self,
        ids: IdScope<'_>,
        next_id: u32,
        read_only: &BTreeSet<ObjectId>,
    ) -> Result<(), crate::VmError> {
        if next_id == u32::MAX {
            return Err(crate::VmError::ResourceLimit(
                "object identifier space exhausted",
            ));
        }
        if ids.len() > self.remaining {
            return Err(crate::VmError::InvalidSnapshot(
                "object graph exceeds the value budget".into(),
            ));
        }
        if ids.exceeds_boundary(next_id) {
            return Err(crate::VmError::InvalidSnapshot(
                "object ID exceeds the heap allocation boundary".into(),
            ));
        }
        if let Some(id) = read_only.iter().find(|id| !ids.contains(id)) {
            return Err(crate::VmError::InvalidObject(*id));
        }
        Ok(())
    }

    fn heap<'a>(
        &mut self,
        heap: &ObjectHeap,
        roots: impl IntoIterator<Item = &'a Value>,
        depth: usize,
    ) -> Result<(), crate::VmError> {
        let proof = heap.internal_proof()?;
        if proof.values > self.remaining
            || proof.bytes > self.remaining_bytes
            || (proof.values != 0 && depth.saturating_add(proof.depth) > MAX_VALUE_DEPTH)
        {
            return Err(graph::budget_error());
        }
        self.remaining -= proof.values;
        self.remaining_bytes -= proof.bytes;
        self.copy_bytes = self.copy_bytes.saturating_add(proof.copy_bytes);
        if proof.values != 0 {
            self.max_depth = self.max_depth.max(depth + proof.depth);
        }
        let ids = IdScope::Heap(&heap.objects);
        let scalar_copy = std::mem::size_of::<Value>();
        for root in roots {
            match root {
                Value::Unit
                | Value::Null
                | Value::Ellipsis
                | Value::Bool(_)
                | Value::Int(_)
                | Value::UInt(_)
                | Value::Number(_)
                | Value::Duration(_)
                | Value::Function { .. }
                | Value::Handle { .. }
                | Value::Task(_)
                | Value::Uninitialized => {
                    if depth > MAX_VALUE_DEPTH || self.remaining == 0 {
                        return Err(graph::budget_error());
                    }
                    self.remaining -= 1;
                    self.max_depth = self.max_depth.max(depth);
                    self.copy_bytes = self.copy_bytes.saturating_add(scalar_copy);
                }
                Value::String(text)
                | Value::Symbol(text)
                | Value::Selector(text)
                | Value::Module(text) => {
                    if depth > MAX_VALUE_DEPTH || self.remaining == 0 {
                        return Err(graph::budget_error());
                    }
                    let bytes = text.len().saturating_add(graph::STRING_OVERHEAD);
                    if bytes > self.remaining_bytes {
                        return Err(graph::budget_error());
                    }
                    self.remaining -= 1;
                    self.remaining_bytes -= bytes;
                    self.max_depth = self.max_depth.max(depth);
                    self.copy_bytes = self
                        .copy_bytes
                        .saturating_add(bytes)
                        .saturating_add(scalar_copy);
                }
                _ => self.value(root, ids, depth)?,
            }
        }
        Ok(())
    }

    fn value(
        &mut self,
        value: &Value,
        ids: IdScope<'_>,
        depth: usize,
    ) -> Result<(), crate::VmError> {
        if depth > MAX_VALUE_DEPTH || self.remaining == 0 {
            return Err(crate::VmError::InvalidSnapshot(
                "object graph exceeds the nesting or value budget".into(),
            ));
        }
        self.remaining -= 1;
        self.max_depth = self.max_depth.max(depth);
        let bytes = graph::shallow_bytes(value)?;
        self.copy_bytes = self
            .copy_bytes
            .saturating_add(bytes)
            .saturating_add(graph::copy_metadata(value));
        self.remaining_bytes = self
            .remaining_bytes
            .checked_sub(bytes)
            .ok_or_else(graph::budget_error)?;
        match value {
            Value::Object(id) if !ids.contains(id) => {
                return Err(crate::VmError::InvalidObject(*id));
            }
            Value::Map(fields) => {
                for value in fields.values() {
                    self.value(value, ids, depth + 1)?;
                }
            }
            Value::List(values) | Value::Tuple(values) => {
                for value in values {
                    self.value(value, ids, depth + 1)?;
                }
            }
            Value::Typed { value, .. } | Value::Optional(Some(value)) => {
                self.value(value, ids, depth + 1)?
            }
            Value::TextTemplate(template) => {
                for value in template.captures.values() {
                    self.value(value, ids, depth + 1)?;
                }
            }
            Value::Closure {
                captures,
                objects: Some(heap),
                ..
            } => self.heap(heap, captures, depth + 1)?,
            Value::Closure {
                captures,
                objects: None,
                ..
            } => {
                for value in captures {
                    self.value(value, ids, depth + 1)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn slice_has_object_ref(values: &[Value]) -> bool {
    let mut stack = Vec::new();
    for v in values {
        match v {
            Value::Object(_) => return true,
            Value::Optional(Some(inner)) | Value::Typed { value: inner, .. } => {
                stack.push(inner.as_ref())
            }
            Value::Tuple(items) | Value::List(items) => stack.extend(items.iter()),
            Value::Map(fields) => stack.extend(fields.values()),
            Value::TextTemplate(tpl) => stack.extend(tpl.captures.values()),
            Value::Closure {
                captures,
                objects: None,
                ..
            } => stack.extend(captures.iter()),
            _ => {}
        }
    }
    while let Some(v) = stack.pop() {
        match v {
            Value::Object(_) => return true,
            Value::Optional(Some(inner)) | Value::Typed { value: inner, .. } => {
                stack.push(inner.as_ref())
            }
            Value::Tuple(items) | Value::List(items) => stack.extend(items.iter()),
            Value::Map(fields) => stack.extend(fields.values()),
            Value::TextTemplate(tpl) => stack.extend(tpl.captures.values()),
            Value::Closure {
                captures,
                objects: None,
                ..
            } => stack.extend(captures.iter()),
            _ => {}
        }
    }
    false
}

fn relocate(value: Value, base: u32) -> Result<Value, crate::VmError> {
    match value {
        Value::Unit
        | Value::Null
        | Value::Ellipsis
        | Value::Bool(_)
        | Value::Int(_)
        | Value::UInt(_)
        | Value::Number(_)
        | Value::Duration(_)
        | Value::String(_)
        | Value::Symbol(_)
        | Value::Selector(_)
        | Value::Module(_)
        | Value::Function { .. }
        | Value::Handle { .. }
        | Value::Task(_)
        | Value::Uninitialized => return Ok(value),
        Value::Object(id) => {
            return id
                .0
                .checked_add(base)
                .map(|id| Value::Object(ObjectId(id)))
                .ok_or(crate::VmError::ResourceLimit(
                    "object identifier space exhausted",
                ));
        }
        _ => {}
    }
    graph::rewrite(
        value,
        |id, _| {
            id.0.checked_add(base)
                .map(|id| graph::ObjectAction::Keep(Value::Object(ObjectId(id))))
                .ok_or(crate::VmError::ResourceLimit(
                    "object identifier space exhausted",
                ))
        },
        |value, _| Ok(value),
        true,
        &mut graph::RewriteBudget::default(),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_share_storage_until_a_field_or_allocator_changes() {
        let mut heap = ObjectHeap::default();
        let value = heap
            .import(Value::Map(IndexMap::from([(
                "score".into(),
                Value::Int(1),
            )])))
            .expect("import admitted value");
        let Value::Object(id) = value else {
            panic!("record identity")
        };
        let snapshot = heap.clone();
        let repeated = heap.clone();
        assert!(snapshot.shares_snapshot_with(&repeated));
        assert!(snapshot.shares_snapshot_with(&heap));
        heap.set_member(id, "score", Value::Int(2))
            .expect("field write");
        assert!(!snapshot.shares_snapshot_with(&heap));
        assert_eq!(
            snapshot.member(id, "score").expect("saved score"),
            Value::Int(1)
        );
        assert_eq!(heap.member(id, "score").expect("live score"), Value::Int(2));
        let written = heap.clone();
        heap.allocate(Value::Int(3))
            .expect("allocate admitted value");
        assert!(!heap.shares_snapshot_with(&written));
        assert_eq!(written.live_objects(), 1);
        assert_eq!(heap.live_objects(), 2);
        let restored: ObjectHeap =
            crate::hson::from_str(&crate::hson::to_string(&snapshot).expect("serialize"))
                .expect("restore saved heap");
        assert_eq!(restored, snapshot);
    }

    fn closure(captures: Vec<Value>, objects: Option<ObjectHeap>) -> Value {
        Value::Closure {
            type_bindings: vec![],
            module: None,
            region: 0,
            captures,
            objects: objects.map(Box::new),
        }
    }

    #[test]
    fn portable_closure_references_are_validated_in_their_own_heap() {
        let mut outer = ObjectHeap::default();
        let outer_ref = outer
            .allocate(Value::String("Alice".into()))
            .expect("allocate admitted value");
        let invalid = closure(vec![outer_ref.clone()], Some(ObjectHeap::default()));
        assert!(
            outer.validate_roots([&invalid]).is_err(),
            "matching outer ID must not authorize a portable capture"
        );
        let mut inner = ObjectHeap::default();
        let inner_ref = inner
            .allocate(Value::String("Bob".into()))
            .expect("allocate admitted value");
        let portable = closure(vec![inner_ref.clone(), inner_ref], Some(inner));
        ObjectHeap::default()
            .validate_roots([&portable])
            .expect("portable captures need no outer objects");
        outer
            .validate_roots([&portable, &outer_ref])
            .expect("same numeric IDs remain independent");
    }

    #[test]
    fn heap_snapshot_checks_allocator_and_readonly_ids() {
        for saved in [
            HeapSnapshot {
                objects: vec![(ObjectId(0), Value::Unit)],
                next_id: 0,
                read_only: BTreeSet::new(),
            },
            HeapSnapshot {
                objects: vec![(ObjectId(0), Value::Unit), (ObjectId(0), Value::Unit)],
                next_id: 1,
                read_only: BTreeSet::new(),
            },
            HeapSnapshot {
                objects: vec![],
                next_id: 1,
                read_only: BTreeSet::from([ObjectId(0)]),
            },
        ] {
            let saved = crate::hson::to_string(&saved).expect("encode malformed metadata");
            assert!(crate::hson::from_str::<ObjectHeap>(&saved).is_err());
        }
    }

    #[test]
    fn collection_reclaims_cycles_and_never_reuses_stale_ids() {
        let mut heap = ObjectHeap::default();
        let live = heap
            .import(Value::Map(IndexMap::from([(
                "name".into(),
                Value::String("alice".into()),
            )])))
            .expect("import admitted value");
        let dead = heap.allocate(Value::Unit).expect("allocate admitted value");
        let Value::Object(dead_id) = dead else {
            panic!("expected reference")
        };
        heap.replace(dead_id, Value::Map(IndexMap::from([("self".into(), dead)])))
            .expect("allocated object");
        let callback = Value::Closure {
            type_bindings: Vec::new(),
            module: None,
            region: 0,
            captures: vec![live.clone()],
            objects: None,
        };
        assert_eq!(heap.collect([&callback]).expect("collection succeeds"), 1);
        assert_eq!(heap.live_objects(), 1);
        assert!(matches!(
            heap.get(dead_id),
            Err(crate::VmError::InvalidObject(_))
        ));
        let encoded = crate::hson::to_string(&heap).expect("sparse heap serializes");
        let mut heap: ObjectHeap = crate::hson::from_str(&encoded).expect("sparse heap restores");
        assert_ne!(
            heap.allocate(Value::Unit).expect("allocate admitted value"),
            Value::Object(dead_id)
        );
        assert!(heap.export(&live).is_ok());
        let before = heap.live_objects();
        assert!(heap.collect([&Value::Object(dead_id)]).is_err());
        assert_eq!(
            heap.live_objects(),
            before,
            "invalid roots must not partially collect the heap"
        );
    }

    #[test]
    fn stored_template_keeps_nested_captured_records_alive() {
        let mut heap = ObjectHeap::default();
        let captured = heap
            .import(Value::Map(IndexMap::from([(
                "name".into(),
                Value::String("Alice".into()),
            )])))
            .expect("import admitted value");
        let root = heap
            .allocate(Value::TextTemplate(crate::runtime::TemplateValue {
                source: "#env.captured".into(),
                id: None,
                captures: BTreeMap::from([(
                    "captured".into(),
                    Value::List(vec![Value::Optional(Some(Box::new(captured)))]),
                )])
                .into(),
            }))
            .expect("allocate admitted value");
        heap.allocate(Value::Unit).expect("allocate admitted value");
        assert_eq!(heap.collect([&root]).expect("collect"), 1);
        let saved = crate::hson::to_vec(&heap).expect("serialize");
        let mut restored: ObjectHeap = crate::hson::from_slice(&saved).expect("restore");
        restored
            .collect([&root])
            .expect("restored captures remain rooted");
        let Value::TextTemplate(template) = restored.export(&root).expect("export") else {
            panic!("template")
        };
        let Value::List(items) = &template.captures["captured"] else {
            panic!("list")
        };
        let Value::Optional(Some(record)) = &items[0] else {
            panic!("optional")
        };
        let Value::Map(fields) = record.as_ref() else {
            panic!("record")
        };
        assert_eq!(fields["name"], Value::String("Alice".into()));
        restored
            .collect(std::iter::empty())
            .expect("release captures");
        assert_eq!(restored.live_objects(), 0);
        assert_eq!(restored.storage.usage(), (0, 0));
    }
}
