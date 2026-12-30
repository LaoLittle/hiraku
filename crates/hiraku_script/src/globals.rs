//! Session-owned canonical globals. Executors move this frame together with its
//! object heap into the active VM; suspended frames contain no global values.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, atomic::{AtomicU64, Ordering}};
use serde::{Deserialize, Serialize};
use crate::{Bytecode, ObjectHeap, RegisterFrame, Value, VmError};

mod entry;
#[cfg(test)]
mod entry_tests;
mod transfer;

pub use entry::{
    EntryCoordinates, EntryGlobalOwner, EntryGlobalSchema, EntryGlobals, EntryGlobalsError,
    EntryModuleCoordinate, EntrySchema, ImportedEntryGlobals,
};

fn next_session() -> u64 {
    static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);
    NEXT_SESSION.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("global session identity exhausted")
}

/// Immutable canonical slot names shared by every module in a linked program.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalLayout {
    names: Vec<String>,
    slots: BTreeMap<String, u32>,
    identity: [u8; 32],
}
impl Default for GlobalLayout {
    fn default() -> Self { Self::from_names(std::iter::empty()) }
}
impl GlobalLayout {
    pub(crate) fn from_names(names: impl IntoIterator<Item = String>) -> Self {
        let mut layout = Self { names: Vec::new(), slots: BTreeMap::new(), identity: [0; 32] };
        for name in names {
            if !layout.slots.contains_key(&name) {
                layout.slots.insert(name.clone(), layout.names.len() as u32);
                layout.names.push(name);
            }
        }
        let mut hash = blake3::Hasher::new();
        hash.update(b"hiraku/global-layout/v1\0");
        for name in &layout.names {
            hash.update(&(name.len() as u64).to_le_bytes());
            hash.update(name.as_bytes());
        }
        layout.identity = *hash.finalize().as_bytes();
        layout
    }
    /// Look up a canonical slot by authored name.
    pub fn slot(&self, name: &str) -> Option<u32> { self.slots.get(name).copied() }
    /// Resolve an instruction's canonical global slot.
    pub fn name(&self, slot: u32) -> Option<&str> { self.names.get(slot as usize).map(String::as_str) }
    pub fn len(&self) -> usize { self.names.len() }
    pub fn is_empty(&self) -> bool { self.names.is_empty() }
    pub(crate) fn identity(&self) -> [u8; 32] { self.identity }
    pub(crate) fn standalone(code: &Bytecode) -> Arc<Self> {
        Arc::new(Self::from_names(code.globals.iter().map(|symbol| {
            code.symbols.resolve(*symbol).expect("compiled global symbol").to_owned()
        })))
    }
}

/// Cheap invalidation token covering scalar stores and aliased object mutations.
/// Session identity is process-local and changes on every new frame or restore.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlobalRevision { session: u64, stores: u64, objects: u64 }

/// Portable logical values and readonly bits, stored once per shared session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GlobalFrameSnapshot {
    pub layout: [u8; 32],
    pub values: Vec<Value>,
    pub read_only: Vec<u64>,
    /// Host-retained names absent from the linked prefix, in appended slot order.
    pub extra_names: Vec<String>,
    /// Libraries whose initialization has completed in this session.
    pub initialized_modules: BTreeSet<String>,
    /// Retained schema/coordinate metadata for dormant modules and globals absent
    /// from the currently linked program.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) dormant_metadata: Option<entry::DormantEntryMetadata>,
}
impl GlobalFrameSnapshot {
    /// Roots belonging to the session, not any individual suspended VM.
    pub fn object_roots(&self) -> impl Iterator<Item = &Value> { self.values.iter() }
}

#[derive(Clone, Debug)]
pub struct GlobalFrame {
    layout: Option<Arc<GlobalLayout>>,
    extra_names: Vec<String>,
    extra_slots: BTreeMap<String, u32>,
    pub(crate) slots: RegisterFrame,
    pub(crate) read_only: Vec<u64>,
    initialized_modules: BTreeSet<String>,
    pub(crate) dormant_metadata: Option<entry::DormantEntryMetadata>,
    freeze_pending: bool,
    all_read_only: bool,
    session: u64,
    stores: u64,
}
impl PartialEq for GlobalFrame {
    fn eq(&self, other: &Self) -> bool {
        self.layout == other.layout && self.extra_names == other.extra_names
            && self.slots == other.slots && self.read_only == other.read_only
            && self.initialized_modules == other.initialized_modules
            && self.dormant_metadata == other.dormant_metadata
    }
}
impl GlobalFrame {
    pub fn new(layout: Arc<GlobalLayout>) -> Self {
        Self::with_strings(layout, Default::default())
    }

    fn with_strings(layout: Arc<GlobalLayout>, strings: crate::SharedStrings) -> Self {
        let session = next_session();
        Self {
            slots: RegisterFrame::with_len(layout.len(), strings),
            read_only: vec![0; layout.len().div_ceil(64)],
            extra_names: Vec::new(), extra_slots: BTreeMap::new(),
            initialized_modules: BTreeSet::new(),
            dormant_metadata: None,
            layout: Some(layout), freeze_pending: false, all_read_only: false, session, stores: 0,
        }
    }
    pub(crate) fn detached() -> Self {
        Self { layout: None, slots: RegisterFrame::new(0), read_only: Vec::new(),
            extra_names: Vec::new(), extra_slots: BTreeMap::new(),
            initialized_modules: BTreeSet::new(),
            dormant_metadata: None,
            freeze_pending: false, all_read_only: false, session: 0, stores: 0 }
    }
    pub(crate) fn for_bytecode(code: &Bytecode, strings: crate::SharedStrings) -> Self {
        if code.global_layout.is_some() { Self::detached() } else { Self::with_strings(GlobalLayout::standalone(code), strings) }
    }
    pub(crate) fn matches(&self, layout: &GlobalLayout) -> bool {
        self.layout.as_ref().is_some_and(|own| own.identity == layout.identity)
    }
    pub fn snapshot(&self) -> GlobalFrameSnapshot {
        GlobalFrameSnapshot {
            layout: self.layout.as_ref().map_or([0; 32], |layout| layout.identity),
            values: self.values().collect(), read_only: self.read_only.clone(),
            extra_names: self.extra_names.clone(),
            initialized_modules: self.initialized_modules.clone(),
            dormant_metadata: self.dormant_metadata.clone(),
        }
    }
    pub fn restore(layout: Arc<GlobalLayout>, mut snapshot: GlobalFrameSnapshot, objects: &ObjectHeap) -> Result<Self, VmError> {
        crate::objects::graph::admit_owned_values(&mut snapshot.values)?;
        let count = snapshot.values.len();
        if count > crate::limits::MAX_GRAPH_VALUES || snapshot.extra_names.len() > crate::limits::MAX_GRAPH_VALUES {
            return Err(VmError::ResourceLimit("global slot budget exhausted"));
        }
        let mut extra_slots = BTreeMap::new();
        for (index, name) in snapshot.extra_names.iter().enumerate() {
            if layout.slot(name).is_some() || extra_slots.insert(name.clone(), (layout.len() + index) as u32).is_some() {
                return Err(VmError::InvalidSnapshot("duplicate appended global name".into()));
            }
        }
        if snapshot.layout != layout.identity || count != layout.len().saturating_add(snapshot.extra_names.len())
            || count > 1_048_576 || snapshot.read_only.len() != count.div_ceil(64)
            || (count % 64 != 0 && snapshot.read_only.last().is_some_and(|bits| bits >> (count % 64) != 0)) {
            return Err(VmError::InvalidSnapshot("global layout or readonly bitset mismatch".into()));
        }
        objects.validate_roots(&snapshot.values)?;
        if let Some(meta) = &snapshot.dormant_metadata {
            meta.validate_budget()?;
        }
        let mut frame = Self::detached();
        frame.layout = Some(layout);
        frame.session = next_session();
        frame.slots = RegisterFrame::from_values(snapshot.values, Default::default())?;
        frame.read_only = snapshot.read_only;
        frame.extra_names = snapshot.extra_names;
        frame.extra_slots = extra_slots;
        frame.initialized_modules = snapshot.initialized_modules;
        frame.dormant_metadata = snapshot.dormant_metadata;
        frame.freeze_pending = true;
        Ok(frame)
    }
    pub fn initialized_modules(&self) -> &BTreeSet<String> { &self.initialized_modules }
    pub fn set_initialized_modules(&mut self, modules: BTreeSet<String>) {
        if self.initialized_modules != modules {
            self.initialized_modules = modules;
            self.changed();
        }
    }
    pub fn mark_module_initialized(&mut self, name: &str) {
        if !self.initialized_modules.contains(name) {
            self.initialized_modules.insert(name.to_owned());
            self.changed();
        }
    }
    /// Validate completed library identities against the restored executable.
    /// Function-only cycles can be partially marked while their empty roots run.
    pub fn validate_initialized_modules(&self, program: &crate::LinkedProgram) -> Result<(), VmError> {
        for name in &self.initialized_modules {
            let module = program.modules.iter().find(|module| module.name.as_ref() == Some(name))
                .ok_or_else(|| VmError::InvalidSnapshot(format!("unknown initialized module `{name}`")))?;
            for dependency in module.initialization_order() {
                let dependency = program.modules.get(dependency.0 as usize)
                    .ok_or_else(|| VmError::InvalidSnapshot("unknown initialization dependency".into()))?;
                let dependency_name = dependency.name.as_ref()
                    .ok_or_else(|| VmError::InvalidSnapshot("script in library initialization order".into()))?;
                if !self.initialized_modules.contains(dependency_name)
                    && !dependency.initialization_order().contains(&module.id) {
                    return Err(VmError::InvalidSnapshot(format!(
                        "initialized module `{name}` has incomplete dependency `{dependency_name}`"
                    )));
                }
            }
            for instruction in &module.bytecode.instructions {
                let crate::Instruction::StoreGlobal { global, .. } = instruction else { continue; };
                let global_name = module.bytecode.global_name(*global)
                    .ok_or(VmError::InvalidGlobal(*global))?;
                if global_name.strip_prefix(name.as_str()).is_some_and(|tail| tail.starts_with('.'))
                    && matches!(self.slots.get(*global as usize), None | Some(Value::Uninitialized)) {
                    return Err(VmError::InvalidSnapshot(format!(
                        "initialized module `{name}` has uninitialized global `{global_name}`"
                    )));
                }
            }
        }
        Ok(())
    }
    pub fn value_bytes(&self) -> usize { self.slots.value_bytes() }
    pub fn slot_count(&self) -> usize { self.slots.len() }
    pub fn values(&self) -> impl Iterator<Item = Value> + '_ { self.slots.values() }
    pub fn visit_object_roots(&self, visit: &mut (impl FnMut(crate::ObjectId) + ?Sized)) { self.slots.visit_objects(visit); }
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.layout.iter().flat_map(|layout| layout.names.iter()).chain(&self.extra_names).map(String::as_str)
    }
    /// Host updates retain existing record identities. Names absent from the
    /// compiled prefix occupy appended slots, preserving globals on navigation.
    pub fn set_global(&mut self, name: &str, value: Value, objects: &mut ObjectHeap) -> Result<(), VmError> {
        if let Err(error) = crate::objects::graph::admit(&value) { crate::objects::graph::discard(value); return Err(error); }
        let layout = self.layout.as_ref().ok_or(VmError::FrameShapeMismatch)?;
        let slot = match layout.slot(name).or_else(|| self.extra_slots.get(name).copied()) {
            Some(slot) => slot,
            None => {
                let slot = u32::try_from(self.slots.len()).map_err(|_| VmError::FrameShapeMismatch)?;
                self.slots.push(Value::Uninitialized)?;
                self.extra_slots.insert(name.to_owned(), slot);
                self.extra_names.push(name.to_owned());
                self.read_only.resize(self.slots.len().div_ceil(64), 0);
                slot
            }
        };
        let old = self.slots.get(slot as usize).ok_or(VmError::InvalidGlobal(slot))?;
        let mut staged_objects = objects.clone();
        let value = staged_objects.update(&old, value)?;
        let root_bytes = self.slots.value_bytes().saturating_sub(self.slots.bytes_at(slot as usize).unwrap_or(0)).saturating_add(value.admitted_bytes()?);
        if root_bytes.saturating_add(staged_objects.value_bytes()) > crate::limits::MAX_VALUE_BYTES { return Err(crate::objects::graph::budget_error()); }
        if self.is_read_only(slot) { staged_objects.freeze(&value)?; }
        self.slots.set(slot as usize, value).map_err(|error| match error { VmError::InvalidRegister(_) => VmError::InvalidGlobal(slot), error => error })?;
        *objects = staged_objects;
        self.changed();
        Ok(())
    }

    /// Loads or updates a single global and configures its read-only bit in one step,
    /// freezing only this value when `read_only` is true without rescanning other globals.
    pub(crate) fn set_global_with_read_only(
        &mut self,
        name: &str,
        value: Value,
        read_only: bool,
        objects: &mut ObjectHeap,
    ) -> Result<(), VmError> {
        if let Err(error) = crate::objects::graph::admit(&value) {
            crate::objects::graph::discard(value);
            return Err(error);
        }
        let layout = self.layout.as_ref().ok_or(VmError::FrameShapeMismatch)?;
        let slot = match layout.slot(name).or_else(|| self.extra_slots.get(name).copied()) {
            Some(slot) => slot,
            None => {
                let slot = u32::try_from(self.slots.len()).map_err(|_| VmError::FrameShapeMismatch)?;
                self.slots.push(Value::Uninitialized)?;
                self.extra_slots.insert(name.to_owned(), slot);
                self.extra_names.push(name.to_owned());
                self.read_only.resize(self.slots.len().div_ceil(64), 0);
                slot
            }
        };
        let old = self.slots.get(slot as usize).ok_or(VmError::InvalidGlobal(slot))?;
        let mut staged_objects = objects.clone();
        let value = staged_objects.update(&old, value)?;
        let root_bytes = self
            .slots
            .value_bytes()
            .saturating_sub(self.slots.bytes_at(slot as usize).unwrap_or(0))
            .saturating_add(value.admitted_bytes()?);
        if root_bytes.saturating_add(staged_objects.value_bytes()) > crate::limits::MAX_VALUE_BYTES {
            return Err(crate::objects::graph::budget_error());
        }
        let word = slot as usize / 64;
        let bit = 1u64 << (slot % 64);
        if read_only {
            staged_objects.freeze(&value)?;
        }
        self.slots
            .set(slot as usize, value)
            .map_err(|error| match error {
                VmError::InvalidRegister(_) => VmError::InvalidGlobal(slot),
                error => error,
            })?;
        if word < self.read_only.len() {
            if read_only {
                self.read_only[word] |= bit;
            } else {
                self.read_only[word] &= !bit;
            }
        }
        *objects = staged_objects;
        self.changed();
        Ok(())
    }
    pub fn export_global(&self, name: &str, objects: &ObjectHeap) -> Result<Option<Value>, VmError> {
        let Some(slot) = self.layout.as_ref().and_then(|layout| layout.slot(name))
            .or_else(|| self.extra_slots.get(name).copied()) else { return Ok(None); };
        match self.slots.is_initialized(slot as usize) {
            Some(false) => return Ok(None),
            Some(true) => {}
            None => return Err(VmError::InvalidGlobal(slot)),
        }
        let mut budget = crate::objects::graph::RewriteBudget::default();
        budget.charge_bytes(self.slots.copy_bytes_at(slot as usize).ok_or(VmError::InvalidGlobal(slot))?)?;
        let value = self.slots.get(slot as usize).ok_or(VmError::InvalidGlobal(slot))?;
        objects.export_admitted(value, &mut budget).map(Some)
    }
    /// Explicit host-boundary export; stepping and call dispatch never use it.
    pub fn export_globals(&self, objects: &ObjectHeap) -> Result<BTreeMap<String, Value>, VmError> {
        self.export_globals_mapped(objects, |_, error| error)
    }

    pub(crate) fn export_globals_mapped<E>(
        &self,
        objects: &ObjectHeap,
        mut export_error: impl FnMut(&str, VmError) -> E,
    ) -> Result<BTreeMap<String, Value>, E> {
        let mut result = BTreeMap::new();
        let mut budget = crate::objects::graph::RewriteBudget::default();
        let mut entries = 0usize;
        for (index, name) in self.names().enumerate() {
            match self.slots.is_initialized(index) {
                Some(false) => continue,
                Some(true) => {}
                None => return Err(export_error(name, VmError::FrameShapeMismatch)),
            }
            let value = (|| {
                let next_entries = entries + 1;
                let metadata = crate::objects::graph::map_metadata_bytes(next_entries, std::mem::size_of::<(String, Value)>())
                    - crate::objects::graph::map_metadata_bytes(entries, std::mem::size_of::<(String, Value)>());
                budget.charge_bytes(name.len().saturating_add(metadata).saturating_add(self.slots.copy_bytes_at(index).ok_or(VmError::FrameShapeMismatch)?))?;
                let value = self.slots.get(index).ok_or(VmError::FrameShapeMismatch)?;
                objects.export_admitted(value, &mut budget)
            })().map_err(|error| export_error(name, error))?;
            result.insert(name.to_owned(), value);
            entries += 1;
        }
        Ok(result)
    }

    pub fn revision(&self, objects: &ObjectHeap) -> GlobalRevision {
        GlobalRevision { session: self.session, stores: self.stores, objects: objects.mutation_revision() }
    }
    /// Set session-wide readonly bindings. Reachable object graphs are frozen
    /// before the next instruction, so mutation through an existing alias fails.
    pub fn set_read_only_globals(&mut self, names: BTreeSet<String>) {
        self.read_only.fill(0);
        if let Some(layout) = &self.layout {
            for name in names {
                if let Some(slot) = layout.slot(&name).or_else(|| self.extra_slots.get(&name).copied()) {
                    self.read_only[slot as usize / 64] |= 1 << (slot % 64);
                }
            }
        }
        self.freeze_pending = true;
    }
    pub(crate) fn set_all_read_only(&mut self, read_only: bool) -> bool {
        std::mem::replace(&mut self.all_read_only, read_only)
    }
    pub(crate) fn is_read_only(&self, slot: u32) -> bool {
        self.all_read_only
            || self
                .read_only
                .get(slot as usize / 64)
                .is_some_and(|bits| bits & (1 << (slot % 64)) != 0)
    }
    pub(crate) fn freeze_read_only(&mut self, objects: &mut ObjectHeap) -> Result<(), VmError> {
        if self.freeze_pending {
            for (index, value) in self.slots.values().enumerate() {
                if self.is_read_only(index as u32) { objects.freeze(&value)?; }
            }
            self.freeze_pending = false;
        }
        Ok(())
    }
    pub(crate) fn changed(&mut self) {
        self.stores = self.stores.checked_add(1).expect("global revision exhausted");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_globals_and_nested_objects_survive_collection_and_snapshots() {
        let layout = layout();
        let mut heap = ObjectHeap::default();
        let mut frame = GlobalFrame::new(layout.clone());
        let wide = Value::Duration(crate::ScriptDuration::from_nanos(i64::MIN));
        let short = Value::Duration(crate::ScriptDuration::from_nanos(1));
        frame.set_global("score", wide.clone(), &mut heap).unwrap();
        frame.set_global("player", Value::Map(crate::IndexMap::from([
            ("offset".into(), wide.clone()),
            ("tick".into(), short.clone()),
        ])), &mut heap).unwrap();
        heap.allocate(Value::Duration(crate::ScriptDuration::from_nanos(i64::MAX))).expect("allocate admitted value");
        let roots: Vec<_> = frame.values().collect();
        assert_eq!(heap.collect(&roots).unwrap(), 1);
        let saved = crate::bhson::to_vec(&(frame.snapshot(), heap)).unwrap();
        let (saved, heap): (GlobalFrameSnapshot, ObjectHeap) = crate::bhson::from_slice(&saved).unwrap();
        let frame = GlobalFrame::restore(layout, saved, &heap).unwrap();
        assert_eq!(frame.export_global("score", &heap).unwrap(), Some(wide.clone()));
        assert_eq!(frame.export_global("player", &heap).unwrap(), Some(Value::Map(crate::IndexMap::from([
            ("offset".into(), wide),
            ("tick".into(), short),
        ]))));
    }

    fn layout() -> Arc<GlobalLayout> {
        Arc::new(GlobalLayout::from_names(["player".into(), "alias".into(), "score".into()]))
    }

    #[test]
    fn revisions_cover_scalar_nested_alias_updates_and_session_restore() {
        let layout = layout();
        let mut heap = ObjectHeap::default();
        let mut frame = GlobalFrame::new(layout.clone());
        let initial = frame.revision(&heap);
        frame.set_global("score", Value::Int(1), &mut heap).unwrap();
        assert_ne!(initial, frame.revision(&heap));
        frame.set_global("player", Value::Map(crate::IndexMap::from([
            ("child".into(), Value::Map(crate::IndexMap::from([("score".into(), Value::Int(1))]))),
        ])), &mut heap).unwrap();
        let player = frame.slots.get(0).unwrap();
        frame.set_global("alias", player.clone(), &mut heap).unwrap();
        let Value::Object(id) = player else { panic!("object"); };
        let Value::Object(child) = heap.member(id, "child").unwrap() else { panic!("child"); };
        let before = frame.revision(&heap);
        heap.allocate(Value::String("unrelated local".into())).expect("allocate admitted value");
        assert_eq!(before, frame.revision(&heap));
        heap.set_member(child, "score", Value::Int(2)).unwrap();
        assert_ne!(before, frame.revision(&heap));
        assert_eq!(frame.slots.get(0), frame.slots.get(1));
        let before = frame.revision(&heap);
        frame.set_global("player", Value::Map(crate::IndexMap::from([
            ("child".into(), Value::Map(crate::IndexMap::from([("score".into(), Value::Int(3))]))),
        ])), &mut heap).unwrap();
        assert_ne!(before, frame.revision(&heap));
        assert_eq!(heap.member(id, "child").unwrap(), Value::Object(child));
        assert_eq!(heap.member(child, "score").unwrap(), Value::Int(3));
        assert!(frame.initialized_modules().is_empty());
        frame.mark_module_initialized("characters");
        let completed = frame.revision(&heap);
        frame.mark_module_initialized("characters");
        assert_eq!(completed, frame.revision(&heap));
        let restored = GlobalFrame::restore(layout.clone(), frame.snapshot(), &heap).unwrap();
        assert_eq!(frame, restored);
        assert_eq!(restored.initialized_modules(), &BTreeSet::from(["characters".into()]));
        assert_ne!(frame.revision(&heap), restored.revision(&heap));
        assert_ne!(frame.revision(&heap), GlobalFrame::new(layout).revision(&heap));
    }

    #[test]
    fn readonly_graphs_freeze_existing_aliases_and_survive_restore() {
        let layout = layout();
        let mut heap = ObjectHeap::default();
        let mut frame = GlobalFrame::new(layout.clone());
        frame.set_global("player", Value::Map(crate::IndexMap::from([("score".into(), Value::Int(1))])), &mut heap).unwrap();
        let value = frame.slots.get(0).unwrap();
        frame.set_global("alias", value.clone(), &mut heap).unwrap();
        frame.set_read_only_globals(BTreeSet::from(["player".into()]));
        frame.freeze_read_only(&mut heap).unwrap();
        let Value::Object(id) = value else { panic!("object"); };
        assert_eq!(heap.set_member(id, "score", Value::Int(2)), Err(VmError::ReadOnlyValue));
        let mut restored = GlobalFrame::restore(layout, frame.snapshot(), &heap).unwrap();
        restored.freeze_read_only(&mut heap).unwrap();
        assert!(restored.is_read_only(0));
        assert!(!restored.is_read_only(1));
        assert_eq!(heap.replace(id, Value::Unit), Err(VmError::ReadOnlyValue));
    }

    #[test]
    fn appended_globals_and_cycles_are_rooted_once_and_restored() {
        let layout = layout();
        let mut heap = ObjectHeap::default();
        let mut frame = GlobalFrame::new(layout.clone());
        let root = heap.allocate(Value::Unit).expect("allocate admitted value");
        let Value::Object(id) = root else { panic!("object"); };
        heap.replace(id, Value::Map(crate::IndexMap::from([("self".into(), root.clone())]))).unwrap();
        frame.set_global("previous_scene", root.clone(), &mut heap).unwrap();
        frame.set_global("retained_score", Value::Int(7), &mut heap).unwrap();
        heap.allocate(Value::Unit).expect("allocate admitted value");
        let roots: Vec<_> = frame.values().collect();
        assert_eq!(heap.collect(&roots).unwrap(), 1);
        let saved: GlobalFrameSnapshot = crate::hson::from_str(&crate::hson::to_string(&frame.snapshot()).unwrap()).unwrap();
        let frame = GlobalFrame::restore(layout, saved, &heap).unwrap();
        assert_eq!(frame.export_global("retained_score", &heap).unwrap(), Some(Value::Int(7)));
        assert_eq!(frame.export_global("previous_scene", &heap), Err(VmError::CyclicHostValue));
        assert_eq!(frame.export_globals(&heap), Err(VmError::CyclicHostValue));
        assert_eq!(heap.get(id).unwrap(), Value::Map(crate::IndexMap::from([("self".into(), root)])));
    }

    #[test]
    fn malformed_global_shapes_roots_and_extra_names_are_rejected() {
        let layout = layout();
        let heap = ObjectHeap::default();
        let saved = GlobalFrame::new(layout.clone()).snapshot();
        let mutations: &[fn(&mut GlobalFrameSnapshot)] = &[
            |saved| { saved.values.pop(); },
            |saved| { saved.read_only.clear(); },
            |saved| { saved.read_only[0] = 1 << 63; },
            |saved| { saved.layout = [0; 32]; },
            |saved| { saved.values[0] = Value::Object(crate::ObjectId(42)); },
            |saved| { saved.extra_names.push("player".into()); saved.values.push(Value::Unit); },
            |saved| { saved.extra_names.extend(["extra".into(), "extra".into()]); saved.values.extend([Value::Unit, Value::Unit]); },
        ];
        for mutate in mutations {
            let mut invalid = saved.clone();
            mutate(&mut invalid);
            assert!(GlobalFrame::restore(layout.clone(), invalid, &heap).is_err());
        }
    }
}
