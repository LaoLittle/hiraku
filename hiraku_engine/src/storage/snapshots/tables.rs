use crate::storage::snapshots::{Deserialize, ObjectHeap, Serialize, StorageError, StoryRuntimeSnapshot, bhson};
#[cfg(test)]
use crate::storage::snapshots::{PreparedSnapshots, SharedSnapshots};
use bevy::prelude::*;
use crate::{script::replay::{ReplayEvent, ReplayEvents, ReplayJournal, ReplayPoint}, state::SaveGameData};
use std::{collections::HashMap, sync::Arc};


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
    heaps: Vec<ObjectHeap>,
    references: Vec<u32>,
    snapshots: Vec<StoryRuntimeSnapshot>,
    current: Option<u32>,
    history: Vec<History>,
    #[serde(default)]
    points: Vec<u32>,
    checkpoints: Vec<Checkpoint>,
    replay_nodes: Vec<ReplayNode>,
    text_contexts: Vec<Arc<hiraku_text::template::TextSnapshot>>,
    text_references: Vec<u32>,
}

fn invalid(message: impl std::fmt::Display) -> StorageError {
    StorageError::InvalidSave(format!("invalid snapshot tables: {message}"))
}

fn index(len: usize) -> Result<u32, StorageError> {
    u32::try_from(len).map_err(|_| invalid("index exceeds u32"))
}

impl Tables {
    fn snapshot(&mut self, snapshot: StoryRuntimeSnapshot) -> Result<u32, StorageError> {
        if let Some(id) = self.snapshots.iter().position(|s| s == &snapshot) {
            return index(id);
        }
        let id = index(self.snapshots.len())?;
        self.snapshots.push(snapshot);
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
    };
    let mut heap_lookup = HeapLookup::default();
    let mut strip_snapshot = |tables: &mut Tables, snapshot: &StoryRuntimeSnapshot| -> Result<(u32, Vec<u32>), StorageError> {
        let mut stripped = snapshot.clone();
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
        let id = tables.snapshot(stripped)?;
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
    Ok(tables)
}

#[cfg(test)]
pub(super) fn prepare(saved: SharedSnapshots) -> Result<Tables, StorageError> {
    let mut tables = Tables {
        format: 2,
        heaps: saved.heaps,
        references: saved.references,
        snapshots: Vec::new(),
        current: None,
        history: Vec::new(),
        points: Vec::new(),
        checkpoints: Vec::new(),
        replay_nodes: Vec::new(),
        text_contexts: saved.text_contexts,
        text_references: saved.text_references,
    };
    tables.current = saved.current.map(|s| tables.snapshot(s)).transpose()?;
    let mut journals = ReplayLookup::default();
    let mut checkpoints = HashMap::new();
    let mut history = Vec::with_capacity(saved.history.len());
    let mut intern = |checkpoint: Arc<SaveGameData>| -> Result<u32, StorageError> {
        let identity = Arc::as_ptr(&checkpoint) as usize;
        if let Some((_, id)) = checkpoints.get(&identity) {
            return Ok(*id);
        }
        let mut state = match Arc::try_unwrap(checkpoint) {
            Ok(state) => state,
            Err(shared) => {
                let state = (*shared).clone();
                // Hold the owner so the allocator cannot recycle its address.
                checkpoints.insert(identity, (shared, index(tables.checkpoints.len())?));
                state
            }
        };
        if !state.history_records.is_empty() || !state.dialogue_history.is_empty() || !state.seek_points.is_empty() {
            return Err(invalid("nested history checkpoint"));
        }
        let snapshot = state.vm_snapshot.take().map(|s| tables.snapshot(s)).transpose()?;
        let replay = state.replay.as_ref().map(|j| tables.journal(j, &mut journals)).transpose()?;
        state.replay = None;
        let id = index(tables.checkpoints.len())?;
        tables.checkpoints.push(Checkpoint { state, snapshot, replay });
        Ok(id)
    };
    for record in saved.history {
        let checkpoint = record.checkpoint.map(&mut intern).transpose()?;
        history.push(History {
            id: record.id,
            checkpoint,
            text: record.text,
            speaker: record.speaker,
        });
    }
    let points = saved.points.into_iter().map(intern).collect::<Result<Vec<_>, _>>()?;
    tables.history = history;
    tables.points = points;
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
    let tables: Tables = bhson::from_slice_with_limits(bytes, crate::storage::payload::BHSON_LIMITS).map_err(invalid)?;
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
pub(super) fn decode(bytes: &[u8]) -> Result<SharedSnapshots, StorageError> {
    let tables: Tables = bhson::from_slice_with_limits(bytes, crate::storage::payload::BHSON_LIMITS).map_err(invalid)?;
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
    let mut checkpoints = Vec::new();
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
        checkpoints.push(Arc::new(state));
    }
    let points = tables.points.into_iter().enumerate().map(|(index, id)| {
        let checkpoint = checkpoints.get(id as usize).ok_or_else(|| invalid("unknown seek checkpoint"))?;
        let cursor = checkpoint.seek_cursor;
        if cursor.count != index + 1 || !(cursor.scene || cursor.choice || cursor.origin) {
            return Err(invalid("invalid seek checkpoint prefix"));
        }
        Ok(checkpoint.clone())
    }).collect::<Result<Vec<_>, _>>()?;
    let history = tables
        .history
        .into_iter()
        .map(|record| {
            Ok(crate::state::HistoryRecord {
                id: record.id,
                text: record.text,
                speaker: record.speaker,
                checkpoint: record
                    .checkpoint
                    .map(|id| {
                        checkpoints
                            .get(id as usize)
                            .cloned()
                            .ok_or_else(|| invalid("unknown checkpoint index"))
                    })
                    .transpose()?,
            })
        })
        .collect::<Result<Vec<_>, StorageError>>()?;
    Ok(SharedSnapshots {
        heaps: tables.heaps,
        references: tables.references,
        current: tables.current.map(snapshot).transpose()?,
        history,
        points,
        text_contexts: tables.text_contexts,
        text_references: tables.text_references,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty() -> SharedSnapshots {
        SharedSnapshots {
            heaps: Vec::new(),
            references: Vec::new(),
            current: None,
            history: Vec::new(),
            points: Vec::new(),
            text_contexts: Vec::new(),
            text_references: Vec::new(),
        }
    }

    #[test]
    fn history_replay_prefixes_are_stored_once_and_roundtrip_exactly() {
        let mut saved = empty();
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
            saved.history.push(crate::state::HistoryRecord {
                id,
                speaker: None,
                checkpoint: Some(Arc::new(SaveGameData {
                    replay: Some(journal.clone()),
                    ..Default::default()
                })),
                text: Vec::new(),
            });
        }
        let inline_size = bhson::to_vec(&saved).expect("baseline").len();
        let expected = saved.history.clone();
        let bytes = PreparedSnapshots { tables: prepare(saved).expect("prepare indexed tables") }
            .encode().expect("indexed encoding");
        let wire: Tables = bhson::from_slice(&bytes).expect("tables");
        assert_eq!(wire.replay_nodes.len(), 100, "not 5050 repeated events");
        assert!(
            bytes.len() * 5 < inline_size,
            "{} vs {inline_size}",
            bytes.len()
        );
        let restored = decode(&bytes).expect("decode");
        let first = restored.history[0]
            .checkpoint
            .as_ref()
            .expect("first checkpoint");
        let last = restored.history[99]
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
        for (before, after) in expected.iter().zip(&restored.history) {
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
        let mut saved = empty();
        saved.current = Some(snapshot.clone());
        saved.history = (1..=4).map(|id| crate::state::HistoryRecord {
            id,
            speaker: None,
            checkpoint: Some(Arc::new(SaveGameData {
                vm_snapshot: Some(snapshot.clone()),
                ..Default::default()
            })),
            text: Vec::new(),
        }).collect();
        let bytes = PreparedSnapshots { tables: prepare(saved).expect("prepare tables") }
            .encode().expect("encode");
        let mut wire: Tables = bhson::from_slice(&bytes).expect("tables");
        assert_eq!(wire.snapshots.len(), 1);
        assert!(wire.checkpoints.iter().all(|checkpoint| checkpoint.snapshot == wire.current));
        wire.current = Some(u32::MAX);
        assert!(decode(&bhson::to_vec(&wire).expect("corrupt fixture")).is_err());
        wire.current = None;
        wire.replay_nodes.push(ReplayNode {
            previous: Some(0),
            event: Arc::new(ReplayEvent::Dialogue {
                count: 1,
                digest: "alice".into(),
            }),
        });
        assert!(decode(&bhson::to_vec(&wire).expect("cyclic fixture")).is_err());
    }
}
