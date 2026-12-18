use crate::storage::snapshots::{Deserialize, ObjectHeap, Serialize, StorageError, StoryRuntimeSnapshot, bhson};
#[cfg(test)]
use crate::storage::snapshots::PreparedSnapshots;
use bevy::prelude::*;
use crate::{script::replay::{ReplayEvent, ReplayEvents, ReplayJournal, ReplayPoint}, state::SaveGameData};
use hiraku_script::{ProgramFingerprint, Value, hson::{self, HsonValue}};
use std::{collections::{BTreeMap, HashMap}, sync::Arc};


#[derive(Serialize, Deserialize)]
struct History {
    id: u64,
    checkpoint: Option<u32>,
    text: Vec<hiraku_text::template::LocalizableText>,
    #[serde(default)]
    speaker: Option<hiraku_text::template::LocalizableText>,
}

#[derive(Serialize, Deserialize)]
struct Checkpoint {
    state: SaveGameData,
    snapshot: Option<u32>,
    replay: Option<Journal>,
}

#[derive(Serialize, Deserialize)]
struct Journal {
    version: u32,
    entry_script: String,
    random_seed: u64,
    destination: Option<ReplayPoint>,
    complete: bool,
    tail: Option<u32>,
}

#[derive(PartialEq, Serialize, Deserialize)]
struct ReplayNode {
    previous: Option<u32>,
    event: Arc<ReplayEvent>,
}

#[derive(Default)]
struct ReplayLookup {
    content: HashMap<[u8; 32], Vec<u32>>,
    shared: HashMap<(Option<u32>, usize), (Arc<ReplayEvent>, u32)>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Tables {
    format: u32,
    pub(super) heaps: Vec<ObjectHeap>,
    pub(super) references: Vec<u32>,
    snapshots: Vec<StoryRuntimeSnapshot>,
    current: Option<u32>,
    history: Vec<History>,
    #[serde(default)]
    points: Vec<u32>,
    checkpoints: Vec<Checkpoint>,
    replay_nodes: Vec<ReplayNode>,
    pub(super) text_contexts: Vec<Arc<hiraku_text::template::TextSnapshot>>,
    text_references: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) module_tables: Vec<Vec<ProgramFingerprint>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) module_references: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) actor_tables: Vec<HsonValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) actor_references: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) actor_name_tables: Vec<BTreeMap<String, u64>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) actor_name_references: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) global_value_tables: Vec<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) global_value_references: Vec<u32>,
}

fn invalid(message: impl std::fmt::Display) -> StorageError {
    StorageError::InvalidSave(format!("invalid snapshot tables: {message}"))
}

fn index(len: usize) -> Result<u32, StorageError> {
    u32::try_from(len).map_err(|_| invalid("index exceeds u32"))
}

#[derive(Default)]
struct TypedTableLookup {
    buckets: HashMap<[u8; 32], Vec<(Vec<u8>, u32)>>,
}

impl TypedTableLookup {
    fn intern<T: serde::de::DeserializeOwned>(
        &mut self,
        table: &mut Vec<T>,
        value: HsonValue,
    ) -> Result<u32, StorageError> {
        let bytes = bhson::encode_with_limits(&value, crate::storage::payload::BHSON_LIMITS)
            .map_err(invalid)?;
        let hash = *blake3::hash(&bytes).as_bytes();
        let candidates = self.buckets.entry(hash).or_default();
        if let Some((_, id)) = candidates.iter().find(|(existing, _)| *existing == bytes) {
            return Ok(*id);
        }
        let typed: T = hson::from_value(value).map_err(invalid)?;
        let id = index(table.len())?;
        table.push(typed);
        candidates.push((bytes, id));
        Ok(id)
    }

    fn intern_hson(
        &mut self,
        table: &mut Vec<HsonValue>,
        value: HsonValue,
    ) -> Result<u32, StorageError> {
        let bytes = bhson::encode_with_limits(&value, crate::storage::payload::BHSON_LIMITS)
            .map_err(invalid)?;
        let hash = *blake3::hash(&bytes).as_bytes();
        let candidates = self.buckets.entry(hash).or_default();
        if let Some((_, id)) = candidates.iter().find(|(existing, _)| *existing == bytes) {
            return Ok(*id);
        }
        let id = index(table.len())?;
        table.push(value);
        candidates.push((bytes, id));
        Ok(id)
    }
}

#[derive(Default)]
struct SnapshotLookup {
    modules: TypedTableLookup,
    actors: TypedTableLookup,
    actor_names: TypedTableLookup,
    global_values: TypedTableLookup,
    snapshots: HashMap<([u8; 32], u32, u32, u32, u32), Vec<(Vec<u8>, u32)>>,
}

fn snapshot_to_hson(snapshot: &StoryRuntimeSnapshot) -> Result<HsonValue, StorageError> {
    match hson::to_value(snapshot) {
        Ok(value) => Ok(value),
        Err(_) => {
            let bytes = bhson::to_vec_with_limits(snapshot, crate::storage::payload::BHSON_LIMITS)
                .map_err(invalid)?;
            bhson::parse_with_limits(&bytes, crate::storage::payload::BHSON_LIMITS)
                .map_err(invalid)
        }
    }
}

fn map_field_mut<'a>(
    mut value: &'a mut HsonValue,
    path: &[&str],
) -> Result<&'a mut HsonValue, StorageError> {
    for &key in path {
        let HsonValue::Map(map) = value else {
            return Err(invalid(format!("expected map before `{key}`")));
        };
        value = map
            .get_mut(key)
            .ok_or_else(|| invalid(format!("missing snapshot field `{key}`")))?;
    }
    Ok(value)
}

fn hson_entry_weight(value: &HsonValue) -> (usize, usize) {
    let mut values = 0usize;
    let mut bytes = 0usize;
    let mut stack = vec![value];
    while let Some(current) = stack.pop() {
        values = values.saturating_add(1);
        match current {
            HsonValue::String(text) => bytes = bytes.saturating_add(text.len()),
            HsonValue::Array(items) => stack.extend(items.iter()),
            HsonValue::Map(map) => {
                for (key, entry) in map {
                    bytes = bytes.saturating_add(key.len());
                    stack.push(entry);
                }
            }
            _ => {}
        }
    }
    (values, bytes)
}

fn restore_snapshot_tables(root: &mut HsonValue) -> Result<(), StorageError> {
    let HsonValue::Map(fields) = root else {
        return Err(invalid("snapshot tables must be a map"));
    };
    let specs: [(&str, &str, &[&str], bool); 4] = [
        ("module_tables", "module_references", &["execution", "modules"], true),
        ("actor_tables", "actor_references", &["host", "actors"], false),
        ("actor_name_tables", "actor_name_references", &["host", "handles_by_name"], false),
        ("global_value_tables", "global_value_references", &["execution", "globals", "values"], true),
    ];
    let mut extracted = Vec::new();
    for (table_key, refs_key, path, is_array) in specs {
        let table = fields.shift_remove(table_key);
        let refs = fields.shift_remove(refs_key);
        match (table, refs) {
            (None, None) => {}
            (Some(HsonValue::Array(t)), Some(HsonValue::Array(r)))
                if t.is_empty() && r.is_empty() => {}
            (Some(HsonValue::Array(t)), Some(HsonValue::Array(r)))
                if !t.is_empty() && !r.is_empty() =>
            {
                extracted.push((t, r, path, is_array));
            }
            _ => return Err(invalid(format!("mismatched `{table_key}` / `{refs_key}` tables"))),
        }
    }
    if extracted.is_empty() {
        return Ok(());
    }
    let Some(HsonValue::Array(snapshots)) = fields.get_mut("snapshots") else {
        return Err(invalid("missing snapshots array"));
    };
    let limits = crate::storage::payload::BHSON_LIMITS;
    let mut expanded_values = 0usize;
    let mut expanded_bytes = 0usize;
    let mut resolved = Vec::with_capacity(extracted.len());
    for (table, refs, path, is_array) in extracted {
        if refs.len() != snapshots.len() {
            return Err(invalid("snapshot table reference count mismatch"));
        }
        let weights: Vec<(usize, usize)> = table.iter().map(hson_entry_weight).collect();
        let mut ids = Vec::with_capacity(refs.len());
        for reference in &refs {
            let id = match reference {
                HsonValue::Unsigned(id) => {
                    usize::try_from(*id).map_err(|_| invalid("snapshot table index overflow"))?
                }
                HsonValue::Integer(id) if *id >= 0 => {
                    usize::try_from(*id).map_err(|_| invalid("snapshot table index overflow"))?
                }
                _ => return Err(invalid("invalid snapshot table reference")),
            };
            let &(values, bytes) = weights
                .get(id)
                .ok_or_else(|| invalid("unknown snapshot table index"))?;
            expanded_values = expanded_values
                .checked_add(values)
                .filter(|&total| total <= limits.max_values)
                .ok_or_else(|| invalid("expanded snapshot tables exceed decode limit"))?;
            expanded_bytes = expanded_bytes
                .checked_add(bytes)
                .filter(|&total| total <= limits.max_bytes)
                .ok_or_else(|| invalid("expanded snapshot tables exceed decode limit"))?;
            ids.push(id);
        }
        resolved.push((table, ids, path, is_array));
    }
    for (table, ids, path, is_array) in resolved {
        for (snapshot, id) in snapshots.iter_mut().zip(ids) {
            let slot = map_field_mut(snapshot, path)?;
            let placeholder_empty = if is_array {
                matches!(slot, HsonValue::Array(items) if items.is_empty())
            } else {
                matches!(slot, HsonValue::Map(items) if items.is_empty())
            };
            if !placeholder_empty {
                return Err(invalid("unexpected inline snapshot table data"));
            }
            *slot = table[id].clone();
        }
    }
    Ok(())
}

impl Tables {
    fn snapshot(
        &mut self,
        snapshot: StoryRuntimeSnapshot,
        lookup: &mut SnapshotLookup,
    ) -> Result<u32, StorageError> {
        let mut wire = snapshot_to_hson(&snapshot)?;
        let modules = std::mem::replace(
            map_field_mut(&mut wire, &["execution", "modules"])?,
            HsonValue::Array(Vec::new()),
        );
        let actors = std::mem::replace(
            map_field_mut(&mut wire, &["host", "actors"])?,
            HsonValue::Map(Default::default()),
        );
        let actor_names = std::mem::replace(
            map_field_mut(&mut wire, &["host", "handles_by_name"])?,
            HsonValue::Map(Default::default()),
        );
        let global_values = std::mem::replace(
            map_field_mut(&mut wire, &["execution", "globals", "values"])?,
            HsonValue::Array(Vec::new()),
        );
        let mod_id = lookup.modules.intern(&mut self.module_tables, modules)?;
        let act_id = lookup.actors.intern_hson(&mut self.actor_tables, actors)?;
        let name_id = lookup
            .actor_names
            .intern(&mut self.actor_name_tables, actor_names)?;
        let glob_id = lookup
            .global_values
            .intern(&mut self.global_value_tables, global_values)?;
        let bytes = bhson::encode_with_limits(&wire, crate::storage::payload::BHSON_LIMITS)
            .map_err(invalid)?;
        let hash = *blake3::hash(&bytes).as_bytes();
        let candidates = lookup
            .snapshots
            .entry((hash, mod_id, act_id, name_id, glob_id))
            .or_default();
        if let Some((_, id)) = candidates.iter().find(|(existing, _)| *existing == bytes) {
            return Ok(*id);
        }
        let stripped: StoryRuntimeSnapshot = hson::from_value(wire).map_err(invalid)?;
        let id = index(self.snapshots.len())?;
        self.snapshots.push(stripped);
        self.module_references.push(mod_id);
        self.actor_references.push(act_id);
        self.actor_name_references.push(name_id);
        self.global_value_references.push(glob_id);
        candidates.push((bytes, id));
        Ok(id)
    }


    fn journal(
        &mut self,
        journal: &ReplayJournal,
        lookup: &mut ReplayLookup,
    ) -> Result<Journal, StorageError> {
        let mut tail = None;
        for event in journal.events.iter_shared() {
            let identity = (tail, Arc::as_ptr(event) as usize);
            if let Some((_, id)) = lookup.shared.get(&identity) {
                tail = Some(*id);
                continue;
            }
            let node = ReplayNode {
                previous: tail,
                event: event.clone(),
            };
            let bytes = bhson::to_vec_with_limits(&node, crate::storage::payload::BHSON_LIMITS).map_err(invalid)?;
            let hash = *blake3::hash(&bytes).as_bytes();
            let candidates = lookup.content.entry(hash).or_default();
            let id = match candidates
                .iter()
                .copied()
                .find(|id| self.replay_nodes[*id as usize] == node)
            {
                Some(id) => id,
                None => {
                    let id = index(self.replay_nodes.len())?;
                    self.replay_nodes.push(node);
                    candidates.push(id);
                    id
                }
            };
            lookup.shared.insert(identity, (event.clone(), id));
            tail = Some(id);
        }
        Ok(Journal {
            version: journal.version,
            entry_script: journal.entry_script.clone(),
            random_seed: journal.random_seed,
            destination: journal.destination.clone(),
            complete: journal.complete,
            tail,
        })
    }
}

#[derive(Default)]
struct HeapLookup {
    buckets: HashMap<(usize, usize), Vec<u32>>,
}

impl HeapLookup {
    fn intern(&mut self, heaps: &mut Vec<ObjectHeap>, heap: &ObjectHeap) -> Result<u32, StorageError> {
        let key = (heap.live_objects(), heap.value_bytes());
        let candidates = self.buckets.entry(key).or_default();
        if let Some(&id) = candidates.iter().find(|&&id| heaps[id as usize] == *heap) {
            return Ok(id);
        }
        let id = index(heaps.len())?;
        heaps.push(heap.clone());
        candidates.push(id);
        Ok(id)
    }
}

#[derive(Default)]
struct TextContextLookup {
    shared: HashMap<usize, (Arc<hiraku_text::template::TextSnapshot>, u32)>,
    buckets: HashMap<usize, Vec<u32>>,
}

impl TextContextLookup {
    fn intern(
        &mut self,
        contexts: &mut Vec<Arc<hiraku_text::template::TextSnapshot>>,
        context: &Arc<hiraku_text::template::TextSnapshot>,
    ) -> Result<u32, StorageError> {
        let ptr = Arc::as_ptr(context) as usize;
        if let Some((_, id)) = self.shared.get(&ptr) {
            return Ok(*id);
        }
        let candidates = self.buckets.entry(context.values.len()).or_default();
        let id = match candidates
            .iter()
            .copied()
            .find(|&id| contexts[id as usize] == *context)
        {
            Some(id) => id,
            None => {
                let id = index(contexts.len())?;
                contexts.push(context.clone());
                candidates.push(id);
                id
            }
        };
        self.shared.insert(ptr, (context.clone(), id));
        Ok(id)
    }
}

pub(super) fn prepare_borrowed(
    current: Option<&StoryRuntimeSnapshot>,
    history: &[crate::state::HistoryRecord],
    points: &[Arc<SaveGameData>],
) -> Result<Tables, StorageError> {
    let mut tables = Tables {
        format: 2,
        heaps: Vec::new(),
        references: Vec::new(),
        snapshots: Vec::new(),
        current: None,
        history: Vec::with_capacity(history.len()),
        points: Vec::with_capacity(points.len()),
        checkpoints: Vec::new(),
        replay_nodes: Vec::new(),
        text_contexts: Vec::new(),
        text_references: Vec::new(),
        module_tables: Vec::new(),
        module_references: Vec::new(),
        actor_tables: Vec::new(),
        actor_references: Vec::new(),
        actor_name_tables: Vec::new(),
        actor_name_references: Vec::new(),
        global_value_tables: Vec::new(),
        global_value_references: Vec::new(),
    };
    let mut heap_lookup = HeapLookup::default();
    let mut snapshot_lookup = SnapshotLookup::default();
    let mut strip_snapshot = |tables: &mut Tables, snapshot: &StoryRuntimeSnapshot| -> Result<(u32, Vec<u32>), StorageError> {
        let mut stripped = snapshot.clone();
        stripped.prune_completed_state();
        let mut refs = Vec::new();
        let mut error = None;
        stripped.visit_heaps(&mut |heap| {
            if error.is_some() {
                return;
            }
            match heap_lookup.intern(&mut tables.heaps, heap) {
                Ok(id) => {
                    refs.push(id);
                    *heap = ObjectHeap::default();
                }
                Err(err) => error = Some(err),
            }
        });
        if let Some(err) = error {
            return Err(err);
        }
        let id = tables.snapshot(stripped, &mut snapshot_lookup)?;
        Ok((id, refs))
    };
    if let Some(current) = current {
        let (id, refs) = strip_snapshot(&mut tables, current)?;
        tables.references.extend(refs);
        tables.current = Some(id);
    }
    let mut journals = ReplayLookup::default();
    // Intern checkpoints by Arc address without calling Arc::make_mut so live
    // history and seek points are neither deep-cloned nor split apart.
    let mut checkpoints: HashMap<usize, (Arc<SaveGameData>, u32, Vec<u32>)> = HashMap::new();
    let mut intern_checkpoint = |tables: &mut Tables, checkpoint: &Arc<SaveGameData>| -> Result<u32, StorageError> {
        let identity = Arc::as_ptr(checkpoint) as usize;
        if let Some((_, id, refs)) = checkpoints.get(&identity) {
            tables.references.extend_from_slice(refs);
            return Ok(*id);
        }
        if !checkpoint.history_records.is_empty()
            || !checkpoint.dialogue_history.is_empty()
            || !checkpoint.seek_points.is_empty()
        {
            return Err(invalid("nested history checkpoint"));
        }
        let (snapshot, refs) = match checkpoint.vm_snapshot.as_ref() {
            Some(snapshot) => {
                let (id, refs) = strip_snapshot(tables, snapshot)?;
                tables.references.extend_from_slice(&refs);
                (Some(id), refs)
            }
            None => (None, Vec::new()),
        };
        let replay = checkpoint
            .replay
            .as_ref()
            .map(|journal| tables.journal(journal, &mut journals))
            .transpose()?;
        let id = index(tables.checkpoints.len())?;
        tables.checkpoints.push(Checkpoint {
            state: checkpoint.clone_without_execution_tables(),
            snapshot,
            replay,
        });
        checkpoints.insert(identity, (checkpoint.clone(), id, refs));
        Ok(id)
    };
    let mut text_lookup = TextContextLookup::default();
    for record in history {
        let checkpoint = record
            .checkpoint
            .as_ref()
            .map(|cp| intern_checkpoint(&mut tables, cp))
            .transpose()?;
        let mut text = Vec::with_capacity(record.text.len());
        for line in &record.text {
            let id = text_lookup.intern(&mut tables.text_contexts, &line.context)?;
            tables.text_references.push(id);
            text.push(hiraku_text::template::LocalizableText {
                key: line.key.clone(),
                source: line.source.clone(),
                context: Default::default(),
            });
        }
        tables.history.push(History {
            id: record.id,
            checkpoint,
            text,
            speaker: record.speaker.clone(),
        });
    }
    for point in points {
        let id = intern_checkpoint(&mut tables, point)?;
        tables.points.push(id);
    }
    if tables.module_tables.iter().all(Vec::is_empty) {
        tables.module_tables.clear();
        tables.module_references.clear();
    }
    if tables
        .actor_tables
        .iter()
        .all(|actors| matches!(actors, HsonValue::Map(map) if map.is_empty()))
    {
        tables.actor_tables.clear();
        tables.actor_references.clear();
    }
    if tables.actor_name_tables.iter().all(BTreeMap::is_empty) {
        tables.actor_name_tables.clear();
        tables.actor_name_references.clear();
    }
    if tables.global_value_tables.iter().all(Vec::is_empty) {
        tables.global_value_tables.clear();
        tables.global_value_references.clear();
    }
    Ok(tables)
}

pub(super) fn decode_restored(
    bytes: &[u8],
) -> Result<
    (
        Option<StoryRuntimeSnapshot>,
        Vec<crate::state::HistoryRecord>,
        Vec<Arc<SaveGameData>>,
    ),
    StorageError,
> {
    let mut root = bhson::parse_with_limits(bytes, crate::storage::payload::BHSON_LIMITS)
        .map_err(invalid)?;
    restore_snapshot_tables(&mut root)?;
    let tables: Tables = hson::from_value(root).map_err(invalid)?;
    if tables.format != 2 {
        return Err(invalid("unsupported table version"));
    }
    for (id, node) in tables.replay_nodes.iter().enumerate() {
        if node
            .previous
            .is_some_and(|previous| previous as usize >= id)
        {
            return Err(invalid("replay references must point backwards"));
        }
    }
    let snapshot = |id: u32| {
        tables
            .snapshots
            .get(id as usize)
            .cloned()
            .ok_or_else(|| invalid("unknown snapshot index"))
    };
    let mut checkpoints = Vec::with_capacity(tables.checkpoints.len());
    for checkpoint in tables.checkpoints {
        let mut state = checkpoint.state;
        if state.vm_snapshot.is_some()
            || state.replay.is_some()
            || !state.history_records.is_empty()
            || !state.dialogue_history.is_empty()
            || !state.seek_points.is_empty()
        {
            return Err(invalid("unexpected inline checkpoint state"));
        }
        state.vm_snapshot = checkpoint.snapshot.map(snapshot).transpose()?;
        state.replay = checkpoint
            .replay
            .map(|journal| {
                let mut events = Vec::new();
                let mut tail = journal.tail;
                while let Some(id) = tail {
                    let node = tables
                        .replay_nodes
                        .get(id as usize)
                        .ok_or_else(|| invalid("unknown replay index"))?;
                    events.push(node.event.clone());
                    tail = node.previous;
                }
                events.reverse();
                Ok::<_, StorageError>(ReplayJournal {
                    version: journal.version,
                    entry_script: journal.entry_script,
                    random_seed: journal.random_seed,
                    destination: journal.destination,
                    complete: journal.complete,
                    events: ReplayEvents::from_shared(events),
                })
            })
            .transpose()?;
        checkpoints.push(state);
    }
    let mut ids = std::collections::BTreeSet::new();
    for record in &tables.history {
        if record.id == 0 || !ids.insert(record.id) {
            return Err(StorageError::InvalidSave(
                "invalid history checkpoint table".into(),
            ));
        }
        if let Some(id) = record.checkpoint
            && checkpoints.get(id as usize).is_none()
        {
            return Err(invalid("unknown checkpoint index"));
        }
    }
    for (index, &id) in tables.points.iter().enumerate() {
        let checkpoint = checkpoints
            .get(id as usize)
            .ok_or_else(|| invalid("unknown seek checkpoint"))?;
        let cursor = checkpoint.seek_cursor;
        if cursor.count != index + 1 || !(cursor.scene || cursor.choice || cursor.origin) {
            return Err(invalid("invalid seek checkpoint prefix"));
        }
    }
    let mut current = tables.current.map(snapshot).transpose()?;
    let mut references = tables.references.into_iter();
    let mut invalid_ref = false;
    if let Some(current) = &mut current {
        current.visit_heaps(&mut |heap| {
            if *heap != ObjectHeap::default() {
                invalid_ref = true;
            }
            match references
                .next()
                .and_then(|id| tables.heaps.get(id as usize))
            {
                Some(shared) => *heap = shared.clone(),
                None => invalid_ref = true,
            }
        });
    }
    // Restore each unique checkpoint's heaps once before wrapping in Arc, so
    // history and seek points remain Arc-shared after load while still
    // validating every reference in wire order.
    let mut restored_refs: Vec<Option<Vec<u32>>> = vec![None; checkpoints.len()];
    for id in tables
        .history
        .iter()
        .filter_map(|record| record.checkpoint)
        .chain(tables.points.iter().copied())
    {
        let idx = id as usize;
        if let Some(expected) = &restored_refs[idx] {
            for &expected_id in expected {
                if references.next() != Some(expected_id) {
                    invalid_ref = true;
                }
            }
        } else {
            let mut used = Vec::new();
            if let Some(snapshot) = &mut checkpoints[idx].vm_snapshot {
                snapshot.visit_heaps(&mut |heap| {
                    if *heap != ObjectHeap::default() {
                        invalid_ref = true;
                    }
                    match references.next() {
                        Some(heap_id) => match tables.heaps.get(heap_id as usize) {
                            Some(shared) => {
                                used.push(heap_id);
                                *heap = shared.clone();
                            }
                            None => invalid_ref = true,
                        },
                        None => invalid_ref = true,
                    }
                });
            }
            restored_refs[idx] = Some(used);
        }
    }
    if invalid_ref || references.next().is_some() {
        return Err(StorageError::InvalidSave(
            "invalid snapshot heap reference table".into(),
        ));
    }
    // Compact unreachable completed operations out of loaded snapshots so
    // bloated legacy saves immediately reclaim memory and re-save compactly.
    if let Some(current) = &mut current {
        current.prune_completed_state();
    }
    for checkpoint in &mut checkpoints {
        if let Some(snapshot) = &mut checkpoint.vm_snapshot {
            snapshot.prune_completed_state();
        }
    }
    let checkpoints: Vec<Arc<SaveGameData>> = checkpoints.into_iter().map(Arc::new).collect();
    let points = tables
        .points
        .into_iter()
        .map(|id| checkpoints[id as usize].clone())
        .collect();
    let mut text_references = tables.text_references.into_iter();
    let mut history = Vec::with_capacity(tables.history.len());
    for mut record in tables.history {
        for text in &mut record.text {
            if !text.context.values.is_empty() {
                return Err(StorageError::InvalidSave(
                    "unexpected inline text context".into(),
                ));
            }
            text.context = text_references
                .next()
                .and_then(|id| tables.text_contexts.get(id as usize))
                .cloned()
                .ok_or_else(|| {
                    StorageError::InvalidSave("invalid history text context reference".into())
                })?;
        }
        history.push(crate::state::HistoryRecord {
            id: record.id,
            text: record.text,
            speaker: record.speaker,
            checkpoint: record.checkpoint.map(|id| checkpoints[id as usize].clone()),
        });
    }
    if text_references.next().is_some() {
        return Err(StorageError::InvalidSave(
            "excess history text context references".into(),
        ));
    }
    Ok((current, history, points))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_replay_prefixes_are_stored_once_and_roundtrip_exactly() {
        let mut history = Vec::new();
        let mut journal = ReplayJournal::new("alice.hks".into(), 42);
        for id in 1..=100 {
            journal.events.push(ReplayEvent::Input {
                kind: crate::script::replay::InputKind::Choice,
                point: ReplayPoint {
                    script: "alice.hks".into(),
                    signature: format!("choice-{id}"),
                },
                value: crate::state::StoredValue::String("bob".repeat(100)),
            });
            history.push(crate::state::HistoryRecord {
                id,
                speaker: None,
                checkpoint: Some(Arc::new(SaveGameData {
                    replay: Some(journal.clone()),
                    ..Default::default()
                })),
                text: Vec::new(),
            });
        }
        let inline_size = bhson::to_vec(&history).expect("baseline").len();
        let bytes = PreparedSnapshots {
            tables: prepare_borrowed(None, &history, &[]).expect("prepare indexed tables"),
        }
        .encode()
        .expect("indexed encoding");
        let wire: Tables = bhson::from_slice(&bytes).expect("tables");
        assert_eq!(wire.replay_nodes.len(), 100, "not 5050 repeated events");
        assert!(
            bytes.len() * 5 < inline_size,
            "{} vs {inline_size}",
            bytes.len()
        );
        let (_, restored_history, _) = decode_restored(&bytes).expect("decode");
        let first = restored_history[0]
            .checkpoint
            .as_ref()
            .expect("first checkpoint");
        let last = restored_history[99]
            .checkpoint
            .as_ref()
            .expect("last checkpoint");
        assert!(
            Arc::ptr_eq(
                first
                    .replay
                    .as_ref()
                    .expect("first journal")
                    .events
                    .iter_shared()
                    .next()
                    .expect("first event"),
                last.replay
                    .as_ref()
                    .expect("last journal")
                    .events
                    .iter_shared()
                    .next()
                    .expect("shared event"),
            ),
            "restoring prefixes must not duplicate event payloads"
        );
        for (before, after) in history.iter().zip(&restored_history) {
            assert_eq!(
                before.checkpoint.as_ref().expect("before").replay,
                after.checkpoint.as_ref().expect("after").replay
            );
        }
    }

    #[test]
    fn repeated_snapshots_use_indices_and_invalid_indices_are_rejected() {
        let code =
            crate::script::story::compile_story_bytecode("alice.hks", "\"Ready\"").expect("compile");
        let mut story = crate::script::story::StoryRuntime::new(code).expect("runtime");
        while let Some(event) = story.step().expect("step") {
            if matches!(event, crate::script::story::StoryRuntimeEvent::Wait(_)) {
                break;
            }
        }
        let snapshot = story.snapshot().expect("snapshot");
        let history: Vec<_> = (1..=4)
            .map(|id| crate::state::HistoryRecord {
                id,
                speaker: None,
                checkpoint: Some(Arc::new(SaveGameData {
                    vm_snapshot: Some(snapshot.clone()),
                    ..Default::default()
                })),
                text: Vec::new(),
            })
            .collect();
        let bytes = PreparedSnapshots {
            tables: prepare_borrowed(Some(&snapshot), &history, &[]).expect("prepare tables"),
        }
        .encode()
        .expect("encode");
        let mut wire: Tables = bhson::from_slice(&bytes).expect("tables");
        assert_eq!(wire.snapshots.len(), 1);
        assert!(wire.checkpoints.iter().all(|checkpoint| checkpoint.snapshot == wire.current));
        wire.current = Some(u32::MAX);
        assert!(decode_restored(&bhson::to_vec(&wire).expect("corrupt fixture")).is_err());
        wire.current = None;
        wire.replay_nodes.push(ReplayNode {
            previous: Some(0),
            event: Arc::new(ReplayEvent::Dialogue {
                count: 1,
                digest: "alice".into(),
            }),
        });
        assert!(decode_restored(&bhson::to_vec(&wire).expect("cyclic fixture")).is_err());
    }

    #[test]
    fn shared_modules_actors_and_globals_deduplicate_across_many_distinct_snapshots() {
        let mut source = String::new();
        for i in 0..16 {
            source.push_str(&format!("global var flag_{i}: Int = {i}\n"));
        }
        for i in 0..24 {
            source.push_str(&format!(
                "global let actor_{i} = char(\"hero_{i}\")\n"
            ));
        }
        source.push_str("var step: Int = 0\nwhile step < 128 {\n    \"Line\"\n    step += 1\n}\n\"End\"\n");
        let code = crate::script::story::compile_story_bytecode("long_scene.hks", &source)
            .expect("compile story");
        let mut story = crate::script::story::StoryRuntime::new(code).expect("runtime");
        let mut history = Vec::new();
        for id in 1..=128u64 {
            loop {
                match story.step().expect("step") {
                    Some(crate::script::story::StoryRuntimeEvent::Wait(_)) => break,
                    Some(crate::script::story::StoryRuntimeEvent::TaskEffect { instance, .. }) => {
                        story.complete_task_effect(instance).expect("complete");
                    }
                    Some(_) => {}
                    None => panic!("unexpected completion at line {id}"),
                }
            }
            let snap = story.snapshot().expect("snapshot");
            history.push(crate::state::HistoryRecord {
                id,
                speaker: None,
                checkpoint: Some(Arc::new(SaveGameData {
                    resume_script: "long_scene.hks".into(),
                    vm_snapshot: Some(snap),
                    ..Default::default()
                })),
                text: Vec::new(),
            });
            story.resume(hiraku_script::Value::Unit).expect("advance");
        }
        while !matches!(
            story.step().expect("final step"),
            Some(crate::script::story::StoryRuntimeEvent::Wait(_))
        ) {}
        let current = story.snapshot().expect("final snapshot");

        let tables = prepare_borrowed(Some(&current), &history, &[]).expect("prepare tables");
        assert_eq!(tables.snapshots.len(), 129);
        assert_eq!(tables.module_tables.len(), 1);
        assert_eq!(tables.module_references.len(), 129);
        assert_eq!(tables.actor_tables.len(), 1);
        assert_eq!(tables.actor_references.len(), 129);
        assert_eq!(tables.actor_name_tables.len(), 1);
        assert_eq!(tables.actor_name_references.len(), 129);
        assert_eq!(tables.global_value_tables.len(), 1);
        assert_eq!(tables.global_value_references.len(), 129);

        let deduped_bytes = PreparedSnapshots { tables }.encode().expect("encode deduped");

        // Re-inline into legacy v51 format (no *_tables / *_references fields) and compare.
        let mut legacy_root =
            bhson::parse_with_limits(&deduped_bytes, crate::storage::payload::BHSON_LIMITS)
                .expect("parse deduped");
        restore_snapshot_tables(&mut legacy_root).expect("inline to legacy v51");
        let legacy_bytes =
            bhson::encode_with_limits(&legacy_root, crate::storage::payload::BHSON_LIMITS)
                .expect("encode legacy");

        assert!(
            deduped_bytes.len() * 2 < legacy_bytes.len(),
            "expected >2x overall compression from snapshot table dedup: deduped={} vs legacy={}",
            deduped_bytes.len(),
            legacy_bytes.len()
        );

        // Both deduped and legacy v51 payloads must restore identically.
        for encoded in [&deduped_bytes, &legacy_bytes] {
            let (restored_current, restored_history, restored_points) =
                decode_restored(encoded).expect("decode");
            assert_eq!(restored_current, Some(current.clone()));
            assert!(restored_points.is_empty());
            assert_eq!(restored_history.len(), history.len());
            for (before, after) in history.iter().zip(&restored_history) {
                assert_eq!(
                    before.checkpoint.as_ref().unwrap().vm_snapshot,
                    after.checkpoint.as_ref().unwrap().vm_snapshot
                );
            }
        }

        // Corrupted dedup references must be rejected.
        let mut wire: Tables = bhson::from_slice(&deduped_bytes).expect("tables");
        wire.actor_references[0] = u32::MAX;
        assert!(decode_restored(&bhson::to_vec(&wire).expect("corrupt")).is_err());
        wire.actor_references.pop();
        assert!(decode_restored(&bhson::to_vec(&wire).expect("mismatched len")).is_err());
    }

    #[test]
    fn legacy_bloated_save_compacts_dead_ops_across_history_and_seek_points_on_load_and_resave() {
        let source = r#"
            global var held = delay().time(1ms)
            var n: Int = 0
            while n < 12 {
                "Line"
                n += 1
            }
            "Final"
            held.await()
            "After"
        "#;
        let code = crate::script::story::compile_story_bytecode("legacy_compact.hks", source)
            .expect("compile");
        let mut story = crate::script::story::StoryRuntime::new(code.clone()).expect("runtime");
        let mut step_snaps = Vec::new();
        for _ in 0..12 {
            loop {
                match story.step().expect("step") {
                    Some(crate::script::story::StoryRuntimeEvent::Wait(_)) => break,
                    Some(crate::script::story::StoryRuntimeEvent::TaskEffect { instance, .. }) => {
                        story.complete_task_effect(instance).expect("complete");
                    }
                    Some(_) => {}
                    None => panic!("unexpected end"),
                }
            }
            step_snaps.push(story.snapshot().expect("line snapshot"));
            story.resume(Value::Unit).expect("advance");
        }
        while !matches!(
            story.step().expect("final wait"),
            Some(crate::script::story::StoryRuntimeEvent::Wait(_))
        ) {}
        let base = story.snapshot().expect("final snapshot");

        // Synthesize bloated legacy v51 snapshots with 400+ dead completed
        // operations + operation_kinds + 30 dead completed_groups alongside
        // the 1 live global `held` operation (id=1).
        let bloat_snapshot = |snap: &StoryRuntimeSnapshot, extra_count: u64| -> HsonValue {
            let mut val = snapshot_to_hson(snap).expect("hson");
            let mut dead_fields = hiraku_script::hson::HsonMap::new();
            dead_fields.insert("result".into(), HsonValue::String("Unit".into()));
            dead_fields.insert("effects".into(), HsonValue::Array(Vec::new()));
            dead_fields.insert("waiters".into(), HsonValue::Array(Vec::new()));
            dead_fields.insert("cancelled".into(), HsonValue::Bool(false));
            let dead_op = HsonValue::Map(dead_fields);
            if let HsonValue::Map(ops) = map_field_mut(&mut val, &["operations"]).unwrap() {
                for id in 10..(10 + extra_count) {
                    ops.insert(id.to_string(), dead_op.clone());
                }
            }
            if let HsonValue::Array(kinds) =
                map_field_mut(&mut val, &["host", "operation_kinds"]).unwrap()
            {
                for id in 10..(10 + extra_count) {
                    kinds.push(HsonValue::Array(vec![
                        HsonValue::Unsigned(id),
                        HsonValue::Unsigned(160),
                    ]));
                }
            }
            *map_field_mut(&mut val, &["host", "next_operation"]).unwrap() =
                HsonValue::Unsigned(10 + extra_count);
            if let HsonValue::Array(groups) =
                map_field_mut(&mut val, &["completed_groups"]).unwrap()
            {
                for gid in 100..130u64 {
                    groups.push(HsonValue::Unsigned(gid));
                }
            }
            val
        };

        let mut history = Vec::new();
        let mut dialogue_history = Vec::new();
        let mut seek_points = Vec::new();
        for (idx, snap) in step_snaps.iter().enumerate() {
            let i = (idx + 1) as u64;
            let mut cp = SaveGameData {
                resume_script: "legacy_compact.hks".into(),
                vm_snapshot: Some(snap.clone()),
                ..Default::default()
            };
            if i <= 3 {
                cp.seek_cursor = crate::state::SeekCursor {
                    count: i as usize,
                    scene: true,
                    ..Default::default()
                };
                seek_points.push(Arc::new(cp.clone()));
            }
            history.push(crate::state::HistoryRecord {
                id: i,
                speaker: None,
                checkpoint: Some(Arc::new(cp)),
                text: Vec::new(),
            });
            dialogue_history.push(crate::state::DialogueSnapshot {
                text: format!("Line {i}"),
                ..Default::default()
            });
        }

        // Build clean baseline save, then inject legacy inline bloated snapshots
        // directly into the BHSON `Tables` wire payload (no dedup tables).
        let clean = SaveGameData {
            resume_script: "legacy_compact.hks".into(),
            vm_snapshot: Some(base.clone()),
            dialogue_history,
            history_records: history,
            seek_cursor: crate::state::SeekCursor {
                count: 3,
                ..Default::default()
            },
            seek_points,
            ..Default::default()
        };
        let clean_tables =
            prepare_borrowed(clean.vm_snapshot.as_ref(), &clean.history_records, &clean.seek_points)
                .expect("prepare");
        let clean_bytes = PreparedSnapshots { tables: clean_tables }.encode().expect("encode");
        let mut legacy_root =
            bhson::parse_with_limits(&clean_bytes, crate::storage::payload::BHSON_LIMITS)
                .expect("parse");
        restore_snapshot_tables(&mut legacy_root).expect("inline");
        // Bloat every distinct snapshot (current + 12 history/seek snapshots) with 400+ dead ops.
        let orig_snaps: Vec<&StoryRuntimeSnapshot> = std::iter::once(&base)
            .chain(step_snaps.iter())
            .collect();
        if let HsonValue::Map(ref mut fields) = legacy_root
            && let Some(HsonValue::Array(snaps)) = fields.get_mut("snapshots")
        {
            assert_eq!(snaps.len(), orig_snaps.len());
            for (idx, (slot, orig)) in snaps.iter_mut().zip(orig_snaps).enumerate() {
                let mut bloated = bloat_snapshot(orig, 400 + idx as u64);
                // Strip heap back to default so heap references stay valid.
                if let Ok(exec_obj) = map_field_mut(&mut bloated, &["execution", "objects"]) {
                    *exec_obj = hson::to_value(&ObjectHeap::default()).unwrap();
                }
                *slot = bloated;
            }
        }
        let legacy_tables_bytes =
            bhson::encode_with_limits(&legacy_root, crate::storage::payload::BHSON_LIMITS)
                .expect("encode legacy bloated tables");

        // Loading the legacy bloated tables must succeed and immediately compact dead ops.
        let (loaded_current, loaded_history, loaded_points) =
            decode_restored(&legacy_tables_bytes).expect("decode legacy bloated tables");
        let loaded_current = loaded_current.expect("current snapshot");
        let mut current_wire = snapshot_to_hson(&loaded_current).expect("wire");
        if let HsonValue::Map(ops) = map_field_mut(&mut current_wire, &["operations"]).unwrap() {
            assert_eq!(ops.len(), 1, "only live global `held` op must remain");
        }
        if let HsonValue::Array(kinds) =
            map_field_mut(&mut current_wire, &["host", "operation_kinds"]).unwrap()
        {
            assert_eq!(kinds.len(), 1, "only live `held` kind must remain");
        }
        if let HsonValue::Array(groups) =
            map_field_mut(&mut current_wire, &["completed_groups"]).unwrap()
        {
            assert!(groups.is_empty(), "all dead completed_groups must be compacted");
        }
        assert_eq!(
            *map_field_mut(&mut current_wire, &["host", "next_operation"]).unwrap(),
            HsonValue::Unsigned(410),
            "next_operation stays strictly monotonic"
        );
        for cp in loaded_history
            .iter()
            .filter_map(|r| r.checkpoint.as_ref())
            .chain(&loaded_points)
        {
            let mut wire = snapshot_to_hson(cp.vm_snapshot.as_ref().unwrap()).unwrap();
            if let HsonValue::Map(ops) = map_field_mut(&mut wire, &["operations"]).unwrap() {
                assert_eq!(ops.len(), 1, "checkpoint dead ops must be compacted");
            }
        }

        // Re-encoding the loaded state must be dramatically smaller and restore cleanly.
        let resaved_bytes = PreparedSnapshots {
            tables: prepare_borrowed(Some(&loaded_current), &loaded_history, &loaded_points)
                .expect("prepare resaved"),
        }
        .encode()
        .expect("encode resaved");
        assert!(
            resaved_bytes.len() * 4 < legacy_tables_bytes.len(),
            "resaved tables must compact dramatically: resaved={} vs legacy={}",
            resaved_bytes.len(),
            legacy_tables_bytes.len()
        );
        // Live `held` handle still works after restore!
        let mut restored =
            crate::script::story::StoryRuntime::restore(code, loaded_current).expect("restore");
        restored.resume(Value::Unit).expect("advance past Final");
        while !matches!(
            restored.step().expect("step past held.await()"),
            Some(crate::script::story::StoryRuntimeEvent::Wait(_))
        ) {}
    }

    #[test]
    fn restore_snapshot_tables_rejects_crafted_expansion_bomb_before_cloning() {
        let placeholder_snapshot = || {
            let mut exec = hiraku_script::hson::HsonMap::new();
            exec.insert("modules".into(), HsonValue::Array(Vec::new()));
            let mut globals = hiraku_script::hson::HsonMap::new();
            globals.insert("values".into(), HsonValue::Array(Vec::new()));
            exec.insert("globals".into(), HsonValue::Map(globals));
            let mut host = hiraku_script::hson::HsonMap::new();
            host.insert("actors".into(), HsonValue::Map(Default::default()));
            host.insert("handles_by_name".into(), HsonValue::Map(Default::default()));
            let mut snap = hiraku_script::hson::HsonMap::new();
            snap.insert("execution".into(), HsonValue::Map(exec));
            snap.insert("host".into(), HsonValue::Map(host));
            HsonValue::Map(snap)
        };

        // 1. Value-count expansion bomb: 1 table entry of 10,000 ints referenced
        //    1,000 times = 10,001,000 expanded HsonValues (> BHSON_LIMITS.max_values).
        let mut value_bomb = hiraku_script::hson::HsonMap::new();
        value_bomb.insert("format".into(), HsonValue::Unsigned(2));
        value_bomb.insert(
            "snapshots".into(),
            HsonValue::Array((0..1_000).map(|_| placeholder_snapshot()).collect()),
        );
        value_bomb.insert(
            "module_tables".into(),
            HsonValue::Array(vec![HsonValue::Array(
                (0..10_000).map(HsonValue::Unsigned).collect(),
            )]),
        );
        value_bomb.insert(
            "module_references".into(),
            HsonValue::Array(vec![HsonValue::Unsigned(0); 1_000]),
        );
        let value_bomb_bytes = bhson::encode_with_limits(
            &HsonValue::Map(value_bomb),
            crate::storage::payload::BHSON_LIMITS,
        )
        .expect("encode compact value bomb");
        let err = decode_restored(&value_bomb_bytes)
            .expect_err("value-count expansion bomb must be rejected");
        assert!(
            err.to_string().contains("exceed decode limit"),
            "unexpected error: {err}"
        );

        // 2. Byte-volume expansion bomb: 1 table entry holding a 512 KiB string
        //    referenced 600 times (~307 MiB > BHSON_LIMITS.max_bytes).
        let mut byte_bomb = hiraku_script::hson::HsonMap::new();
        byte_bomb.insert("format".into(), HsonValue::Unsigned(2));
        byte_bomb.insert(
            "snapshots".into(),
            HsonValue::Array((0..600).map(|_| placeholder_snapshot()).collect()),
        );
        let mut big_actors = hiraku_script::hson::HsonMap::new();
        big_actors.insert("blob".into(), HsonValue::String("x".repeat(512 * 1024)));
        byte_bomb.insert(
            "actor_tables".into(),
            HsonValue::Array(vec![HsonValue::Map(big_actors)]),
        );
        byte_bomb.insert(
            "actor_references".into(),
            HsonValue::Array(vec![HsonValue::Unsigned(0); 600]),
        );
        let byte_bomb_bytes = bhson::encode_with_limits(
            &HsonValue::Map(byte_bomb),
            crate::storage::payload::BHSON_LIMITS,
        )
        .expect("encode compact byte bomb");
        let err = decode_restored(&byte_bomb_bytes)
            .expect_err("byte-volume expansion bomb must be rejected");
        assert!(
            err.to_string().contains("exceed decode limit"),
            "unexpected error: {err}"
        );
    }
}
