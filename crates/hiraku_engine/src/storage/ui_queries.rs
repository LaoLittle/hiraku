//! Pure UI getters retry against decoded caches; only cache misses run IO.
use crate::storage::{BTreeMap, PathBuf, PlatformStorage, SAVE_NAMESPACE, StorageError, StorageTask, profile, sanitize_slot_name, save_root_path, slots};
use bevy::prelude::*;
use hiraku_script::{hson::HsonValue, native::NativeError};
use std::sync::{
    LazyLock, Mutex,
    atomic::{AtomicU64, Ordering},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ReadMode {
    #[default]
    Blocking,
    /// Probe without starting work: a callback can move its continuation to IO.
    Cached,
    /// A pure property can safely restart after a shared cache warmup.
    Prepare,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum SlotStage { Index, Validation }

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Profile,
    Slot(SlotStage, String),
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    identity: u64,
    revision: u64,
    kind: Kind,
}
impl Key {
    fn new(stamp: hiraku_storage::CacheStamp, kind: Kind) -> Self {
        Self {
            identity: stamp.identity,
            revision: stamp.revision,
            kind,
        }
    }
    fn domain(&self) -> usize {
        usize::from(!matches!(self.kind, Kind::Profile))
    }
}

#[derive(Default)]
struct Preparations {
    pending: BTreeMap<Key, StorageTask<()>>,
    errors: std::collections::VecDeque<(Key, String)>,
}
static PREPARATIONS: LazyLock<Mutex<Preparations>> = LazyLock::new(Default::default);
static REVISIONS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
const MAX_PENDING: usize = 64;
const MAX_ERRORS: usize = 128;

fn bump_revision(domain: usize, delta: u64) {
    if delta == 0 {
        return;
    }
    REVISIONS[domain]
        .try_update(Ordering::AcqRel, Ordering::Acquire, |revision| {
            revision.checked_add(delta)
        })
        .expect("UI query revision exhausted");
}

fn defer(
    key: Key,
    work: impl bevy::tasks::ConditionalSendFuture<Output = Result<(), String>> + 'static,
) -> NativeError {
    let mut state = PREPARATIONS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    state
        .errors
        .retain(|(cached, _)| cached.identity != key.identity || cached.revision == key.revision);
    if let Some((_, error)) = state.errors.iter().find(|(cached, _)| cached == &key) {
        return NativeError::message(error.clone());
    }
    // Backpressure is transient: admitted jobs publish readiness and retry the
    // properties which could not yet acquire an IO slot. Never evict live jobs.
    // Long validations of retired pages must not occupy the whole index queue.
    let limit = if matches!(key.kind, Kind::Slot(SlotStage::Validation, _)) {
        MAX_PENDING / 2
    } else {
        MAX_PENDING
    };
    if state.pending.len() < limit && !state.pending.contains_key(&key) {
        state.pending.insert(key, StorageTask::spawn(work));
    }
    NativeError::WouldBlock
}

/// First-stage polling consumes published outputs before changing UI inputs.
/// A result must be visible before its readiness revision can cause a retry.
pub(super) fn poll() -> bool {
    let mut deltas = [0u64; 2];
    let has_pending = {
        let mut state = PREPARATIONS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Preparations { pending, errors } = &mut *state;
        pending.retain(|key, task| {
            let Some(result) = task.take() else {
                return true;
            };
            deltas[key.domain()] = deltas[key.domain()]
                .checked_add(1)
                .expect("UI query revision exhausted");
            if let Err(error) = result {
                if errors.len() == MAX_ERRORS {
                    errors.pop_front();
                }
                errors.push_back((key.clone(), error));
            }
            false
        });
        !pending.is_empty()
    };
    bump_revision(0, deltas[0]);
    bump_revision(1, deltas[1]);
    has_pending
}

pub(crate) fn revisions() -> [u64; 2] {
    [
        REVISIONS[0].load(Ordering::Acquire),
        REVISIONS[1].load(Ordering::Acquire),
    ]
}

pub(crate) fn clear() {
    let had_state = {
        let mut state = PREPARATIONS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let had_state = !state.pending.is_empty() || !state.errors.is_empty();
        state.pending.clear();
        state.errors.clear();
        had_state
    };
    if had_state {
        bump_revision(0, 1);
        bump_revision(1, 1);
    }
}

pub(crate) fn profile_record(id: &str, mode: ReadMode) -> Result<Option<HsonValue>, NativeError> {
    let store = profile::backend();
    if let Some(result) = profile::cached_record(&store, id) {
        return result.map_err(|error| NativeError::message(error.to_string()));
    }
    if mode == ReadMode::Cached {
        return Err(NativeError::WouldBlock);
    }
    let key = Key::new(store.cache_stamp(), Kind::Profile);
    Err(defer(key, async move {
        profile::warm_backend(store).map_err(|error| error.to_string())
    }))
}

fn prepare_slot(root: PathBuf, slot: &str, stage: SlotStage, mode: ReadMode) -> NativeError {
    if mode == ReadMode::Cached {
        return NativeError::WouldBlock;
    }
    let store = PlatformStorage::new(&root, SAVE_NAMESPACE, "hson");
    prepare_at(root, slot, stage, store.cache_stamp())
}

fn prepare_at(root: PathBuf, slot: &str, stage: SlotStage, stamp: hiraku_storage::CacheStamp) -> NativeError {
    let slot = slot.to_owned();
    let key = Key::new(stamp, Kind::Slot(stage, slot.clone()));
    defer(key, async move {
        if stage == SlotStage::Validation {
            slots::warm_problem(root, slot).await
        } else {
            slots::warm_index(&root, &slot).await
        }
    })
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct SlotView {
    pub(crate) indexed: bool,
    pub(crate) occupied: bool,
    pub(crate) thumbnail: Option<String>,
    pub(crate) problem: Option<String>,
    pub(crate) details: super::SlotDetails,
}

/// Unlike the authoritative storage getters, a peek never suspends composition
/// or authorizes a mutation. Each call schedules only its own missing stage.
pub(crate) fn peek_slot(slot: &str) -> Result<SlotView, NativeError> {
    sanitize_slot_name(slot).map_err(|error| NativeError::message(error.to_string()))?;
    let root = save_root_path();
    let (mut view, pending) = match slots::slot_view(&root, slot) {
        Ok(result) => result,
        Err(error) => return Ok(SlotView { problem: Some(error.to_string()), ..Default::default() }),
    };
    if let Some((stamp, stage)) = pending {
        match prepare_at(root, slot, stage, stamp) {
            NativeError::WouldBlock => (),
            error => view.problem = Some(error.to_string()),
        }
    }
    Ok(view)
}

#[cfg(target_arch = "wasm32")]
pub(crate) async fn warm_native_query(call: &hiraku_script::BuiltinCall) -> Result<(), String> {
    use hiraku_script::native::stable_builtin_id;
    let validate = call.builtin == stable_builtin_id("storage.problem");
    if !validate && !["storage.exists", "storage.thumbnail", "storage.details"].into_iter()
        .any(|name| call.builtin == stable_builtin_id(name)) {
        return Ok(());
    }
    let Some(hiraku_script::Value::String(slot)) = call.arguments.first().map(|arg| &arg.value) else {
        return Err("storage query requires a slot string".into());
    };
    let root = save_root_path();
    if validate {
        while slots::cached_problem(&root, slot).is_none() {
            slots::warm_problem(root.clone(), slot.clone()).await?;
        }
    } else {
        while slots::cached_exists(&root, slot).is_none() {
            slots::warm_index(&root, slot).await?;
        }
    }
    Ok(())
}

pub(crate) fn exists(slot: &str, mode: ReadMode) -> Result<bool, NativeError> {
    sanitize_slot_name(slot).map_err(|error| NativeError::message(error.to_string()))?;
    let root = save_root_path();
    match slots::cached_exists(&root, slot) {
        Some(result) => result.map_err(|error| NativeError::message(error.to_string())),
        None => Err(prepare_slot(root, slot, SlotStage::Index, mode)),
    }
}

pub(crate) fn details(slot: &str, mode: ReadMode) -> Result<super::SlotDetails, NativeError> {
    hiraku_storage::validate_key(slot).map_err(|error| NativeError::message(error.to_string()))?;
    let root = save_root_path();
    if mode == ReadMode::Blocking {
        return slots::details_at(&root, slot).map_err(|error| NativeError::message(error.to_string()));
    }
    match slots::cached_details(&root, slot) {
        Some(result) => result.map_err(|error| NativeError::message(error.to_string())),
        None => Err(prepare_slot(root, slot, SlotStage::Index, mode)),
    }
}

pub(crate) fn thumbnail_result(
    slot: &str,
    result: Result<bool, StorageError>,
) -> Result<Option<String>, NativeError> {
    match result {
        Ok(available) => Ok(available.then(|| format!("save-thumbnail://{slot}"))),
        Err(error @ StorageError::Backend(_)) => Err(NativeError::message(error.to_string())),
        Err(error) => {
            bevy::log::warn!("cannot read preview for slot `{slot}`: {error}");
            Ok(None)
        }
    }
}

pub(crate) fn thumbnail(slot: &str, mode: ReadMode) -> Result<Option<String>, NativeError> {
    sanitize_slot_name(slot).map_err(|error| NativeError::message(error.to_string()))?;
    let root = save_root_path();
    match slots::cached_thumbnail(&root, slot) {
        Some(result) => thumbnail_result(slot, result),
        None => Err(prepare_slot(root, slot, SlotStage::Index, mode)),
    }
}

pub(crate) fn problem(slot: &str, mode: ReadMode) -> Result<Option<String>, NativeError> {
    sanitize_slot_name(slot).map_err(|error| NativeError::message(error.to_string()))?;
    let root = save_root_path();
    match slots::cached_problem(&root, slot) {
        Some(result) => result.map_err(|error| NativeError::message(error.to_string())),
        None => Err(prepare_slot(root, slot, SlotStage::Validation, mode)),
    }
}
