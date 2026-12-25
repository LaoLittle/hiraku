//! Slot indexes are independent of the versioned execution snapshot.
#[cfg(test)]
use crate::state::CURRENT_SAVE_VERSION;
use crate::storage::{BTreeMap, Path, PathBuf, PlatformStorage, SAVE_NAMESPACE, SaveGameData, StorageError, decode_save_data, hson, sanitize_slot_name, save_root_path};
#[cfg(test)]
use crate::storage::{save_storage};
use bevy::prelude::*;

use serde::{Deserialize, Serialize};

mod mutation;
pub(crate) use mutation::{PreparedSlotMutation, Publication, SlotTransfer, prepare_comment, prepare_delete, prepare_transfer};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use mutation::prepare_save;
#[cfg(target_arch = "wasm32")]
pub(crate) use mutation::{EncodedSlotSave, prepare_encoded_save};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SaveSlotMetadata {
    pub(crate) version: u32,
    pub(crate) resume_script: String,
    pub(crate) has_thumbnail: bool,
    #[serde(default)]
    pub(crate) details: SlotDetails,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SlotDetails {
    pub(crate) title: String,
    pub(crate) speaker: String,
    pub(crate) line: String,
    pub(crate) voice: String,
    pub(crate) comment: String,
}

impl SlotDetails {
    pub(crate) fn capture(title: String, save: &SaveGameData) -> Self {
        let last = save.dialogue_history.last();
        let visible = save.scene.dialogue.as_ref().filter(|line| !line.text.is_empty());
        let dialogue = last.or(visible).and_then(|line| line.summary.as_deref().map(|summary| (line, summary)))
            .or_else(|| visible
                .or(last).map(|line| (line, line.text.as_str())));
        let mut details = Self { title, ..Default::default() };
        if let Some((line, caption)) = dialogue {
            details.speaker = line.speaker.clone();
            details.line = caption.to_owned();
            details.voice = line.voice.clone();
        }
        details
    }
}

impl SaveSlotMetadata {
    pub(crate) fn check_identity(&self, version: u32, resume_script: &str) -> Result<(), StorageError> {
        if self.version != version || self.resume_script != resume_script {
            return Err(StorageError::InvalidSave("slot metadata does not match snapshot".into()));
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SlotIndex {
    format: u32,
    generation: String,
    metadata: SaveSlotMetadata,
}

fn store(root: &Path, extension: &str) -> PlatformStorage {
    PlatformStorage::new(root, SAVE_NAMESPACE, extension)
}

#[derive(Clone)]
#[cfg_attr(target_arch = "wasm32", derive(Serialize, Deserialize))]
pub(crate) enum CachedIndexError {
    Hson(String),
    Invalid(String),
}

impl From<CachedIndexError> for StorageError {
    fn from(error: CachedIndexError) -> Self {
        match error {
            CachedIndexError::Hson(message) => Self::HsonData(message),
            CachedIndexError::Invalid(message) => Self::InvalidSave(message),
        }
    }
}

enum CachedIndex {
    Reading(std::sync::Arc<std::sync::Mutex<()>>),
    Ready(Result<Option<std::sync::Arc<SlotIndex>>, CachedIndexError>),
}

impl CachedIndex {
    fn ready(&self) -> Option<&Result<Option<std::sync::Arc<SlotIndex>>, CachedIndexError>> {
        match self {
            Self::Ready(index) => Some(index),
            Self::Reading(_) => None,
        }
    }
}

struct SlotCache {
    store: PlatformStorage,
    stamp: hiraku_storage::CacheStamp,
    indexes: BTreeMap<String, CachedIndex>,
    errors: BTreeMap<String, Option<String>>,
}

static SLOT_CACHES: std::sync::LazyLock<std::sync::Mutex<BTreeMap<PathBuf, SlotCache>>> =
    std::sync::LazyLock::new(Default::default);

pub(crate) fn clear_cache() {
    SLOT_CACHES
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();
}

fn with_slot_cache<T>(
    root: &Path,
    apply: impl FnOnce(&mut SlotCache) -> Result<T, StorageError>,
) -> Result<T, StorageError> {
    let mut caches = SLOT_CACHES.lock().unwrap_or_else(|error| error.into_inner());
    if caches.len() >= 32 && !caches.contains_key(root) { caches.pop_first(); }
    if !caches.contains_key(root) {
        let store = store(root, "hson");
        caches.insert(root.to_owned(), SlotCache {
            stamp: store.cache_stamp(), store, indexes: BTreeMap::new(), errors: BTreeMap::new(),
        });
    }
    let cache = caches.get_mut(root).expect("selected slot cache");
    let stamp = cache.store.cache_stamp();
    if cache.stamp != stamp {
        cache.indexes.clear();
        cache.stamp = stamp;
        cache.errors.clear();
    }
    apply(cache)
}

pub(crate) fn revision() -> hiraku_storage::CacheStamp {
    revision_at(&save_root_path())
}

pub(crate) fn revision_at(root: &Path) -> hiraku_storage::CacheStamp {
    with_slot_cache(root, |cache| Ok(cache.stamp))
        .expect("reading an in-memory storage revision cannot fail")
}

fn index_key(slot: &str) -> Result<String, StorageError> {
    sanitize_slot_name(slot)?;
    Ok(format!("slot-{}", blake3::hash(slot.as_bytes()).to_hex()))
}

pub(crate) fn decode_index_record(bytes: &[u8]) -> Result<SlotIndex, CachedIndexError> {
    let index: SlotIndex = hson::from_slice(bytes)
        .map_err(|error| CachedIndexError::Hson(error.to_string()))?;
    if index.format != 1 || uuid::Uuid::parse_str(&index.generation).is_err() || index.generation.len() != 32 {
        return Err(CachedIndexError::Invalid("invalid or unsupported slot index".into()));
    }
    Ok(index)
}

fn decode_index(bytes: &[u8]) -> Result<std::sync::Arc<SlotIndex>, CachedIndexError> {
    decode_index_record(bytes).map(std::sync::Arc::new)
}

fn read_index(root: &Path, slot: &str) -> Result<Option<std::sync::Arc<SlotIndex>>, StorageError> {
    sanitize_slot_name(slot)?;
    enum Lookup {
        Cached(Result<Option<std::sync::Arc<SlotIndex>>, CachedIndexError>),
        Read(PlatformStorage, hiraku_storage::CacheStamp, std::sync::Arc<std::sync::Mutex<()>>),
    }
    let lookup = with_slot_cache(root, |cache| {
        cache.store.check_available()?;
        Ok(match cache.indexes.get(slot) {
            Some(CachedIndex::Ready(index)) => Lookup::Cached(index.clone()),
            Some(CachedIndex::Reading(gate)) => Lookup::Read(cache.store.clone(), cache.stamp, gate.clone()),
            None => {
                let gate = std::sync::Arc::new(std::sync::Mutex::new(()));
                cache.indexes.insert(slot.to_owned(), CachedIndex::Reading(gate.clone()));
                Lookup::Read(cache.store.clone(), cache.stamp, gate)
            }
        })
    })?;
    let (store, stamp, gate) = match lookup {
        Lookup::Cached(index) => return index.map_err(Into::into),
        Lookup::Read(store, stamp, gate) => (store, stamp, gate),
    };
    // Independent composition/property requests share a cold read, but a hot
    // query never waits for this per-slot gate or takes it on the UI thread.
    let _loading = gate.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(index) = with_slot_cache(root, |cache| Ok(
        (cache.stamp == stamp).then(|| cache.indexes.get(slot).and_then(CachedIndex::ready).cloned()).flatten()
    ))? { return index.map_err(Into::into); }
    // Cold IO/decoding must not hold the shared lock needed by hot UI queries.
    let index = if let Some(bytes) = store.read(&index_key(slot)?)? {
        decode_index(&bytes).map(Some)
    } else { Ok(None) };
    with_slot_cache(root, |cache| {
        if cache.stamp == stamp { cache.indexes.insert(slot.to_owned(), CachedIndex::Ready(index.clone())); }
        Ok(())
    })?;
    index.map_err(Into::into)
}
fn cached<T>(
    root: &Path,
    apply: impl FnOnce(&SlotCache) -> Option<Result<T, StorageError>>,
) -> Option<Result<T, StorageError>> {
    let caches = match SLOT_CACHES.try_lock() {
        Ok(caches) => caches,
        Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return None,
    };
    let cache = caches.get(root)?;
    if let Err(error) = cache.store.check_available() { return Some(Err(error.into())); }
    if cache.stamp != cache.store.cache_stamp() { return None; }
    apply(cache)
}

pub(super) fn cached_exists(root: &Path, slot: &str) -> Option<Result<bool, StorageError>> {
    cached(root, |cache| cache.indexes.get(slot).and_then(CachedIndex::ready).map(|index| {
        // Only malformed indexes are cached as errors; they still occupy a slot.
        Ok(index.as_ref().map_or(true, Option::is_some))
    }))
}

pub(super) fn cached_thumbnail(root: &Path, slot: &str) -> Option<Result<bool, StorageError>> {
    cached(root, |cache| cache.indexes.get(slot).and_then(CachedIndex::ready).map(|index| {
        index.as_ref().map(|index| index.as_ref().is_some_and(|index| index.metadata.has_thumbnail))
            .map_err(|error| error.clone().into())
    }))
}

fn details_from_index(index: Option<&SlotIndex>) -> SlotDetails {
    index.map(|index| index.metadata.details.clone()).unwrap_or_default()
}

pub(super) fn details_at(root: &Path, slot: &str) -> Result<SlotDetails, StorageError> {
    match read_index(root, slot) {
        Ok(index) => Ok(details_from_index(index.as_deref())),
        Err(StorageError::HsonData(_) | StorageError::InvalidSave(_)) => Ok(SlotDetails::default()),
        Err(error) => Err(error),
    }
}

pub(super) fn cached_details(root: &Path, slot: &str) -> Option<Result<SlotDetails, StorageError>> {
    cached(root, |cache| {
        let index = cache.indexes.get(slot)?.ready()?;
        Some(Ok(details_from_index(index.as_ref().ok().and_then(Option::as_deref))))
    })
}

pub(super) fn cached_problem(root: &Path, slot: &str) -> Option<Result<Option<String>, StorageError>> {
    cached(root, |cache| cache.errors.get(slot).cloned().map(Ok))
}

/// One revision-consistent presentation read. No cold read, index decoding, or
/// snapshot validation occurs here. A missing validation never hides a preview.
pub(super) fn slot_view(root: &Path, slot: &str) -> Result<
    (super::ui_queries::SlotView, Option<(hiraku_storage::CacheStamp, super::ui_queries::SlotStage)>), StorageError,
> {
    use super::ui_queries::{SlotStage, SlotView};
    with_slot_cache(root, |cache| {
        cache.store.check_available()?;
        let Some(index) = cache.indexes.get(slot).and_then(CachedIndex::ready) else {
            return Ok((SlotView::default(), Some((cache.stamp, SlotStage::Index))));
        };
        let mut view = SlotView { indexed: true, ..Default::default() };
        match index {
            Ok(None) => Ok((view, None)),
            Err(error) => {
                view.occupied = true;
                view.problem = Some(StorageError::from(error.clone()).to_string());
                Ok((view, None))
            }
            Ok(Some(index)) => {
                view.occupied = true;
                view.thumbnail = index.metadata.has_thumbnail.then(|| format!("save-thumbnail://{slot}"));
                view.details = index.metadata.details.clone();
                let problem = cache.errors.get(slot);
                view.problem = problem.cloned().flatten();
                Ok((view, problem.is_none().then_some((cache.stamp, SlotStage::Validation))))
            }
        }
    })
}

pub(super) async fn warm_index(root: &Path, slot: &str) -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        // A malformed index is already a published (occupied) query result.
        slot_exists_at(root, slot).map(|_| ()).map_err(|error| error.to_string())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let key = index_key(slot).map_err(|error| error.to_string())?;
        let (store, stamp) = with_slot_cache(root, |cache| Ok((cache.store.clone(), cache.stamp)))
            .map_err(|error| error.to_string())?;
        let index = if store.contains(&key).map_err(|error| error.to_string())? {
            // Empty slots need no worker. Read/transfer an occupied slot only
            // after admission, and parse its HSON outside the browser thread.
            crate::storage_worker::ReadLane::Thumbnail.wait_for_capacity().await?;
            if store.cache_stamp() != stamp || cached_exists(root, slot).is_some() { return Ok(()); }
            match store.read(&key).map_err(|error| error.to_string())? {
                Some(bytes) => crate::storage_worker::inspect_index(bytes).await?
                    .map(|index| Some(std::sync::Arc::new(index))),
                None => Ok(None),
            }
        } else { Ok(None) };
        with_slot_cache(root, |cache| {
            if cache.stamp == stamp { cache.indexes.insert(slot.to_owned(), CachedIndex::Ready(index)); }
            Ok(())
        }).map_err(|error| error.to_string())
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) async fn prepare_thumbnail_read(root: &Path, slot: &str) -> Result<(), String> {
    // A caller may supply a thumbnail URI directly, without peeking the slot.
    // Its head may also be replaced while a different PNG occupies the lane.
    loop {
        crate::storage_worker::ReadLane::Thumbnail.wait_for_capacity().await?;
        if cached_exists(root, slot).is_some() { return Ok(()); }
        warm_index(root, slot).await?;
    }
}

pub(super) async fn warm_problem(root: PathBuf, slot: String) -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        // Bound the number of live snapshot buffers to the compute pool's
        // workers. Leave the IO pool free for small indexes and thumbnails.
        bevy::tasks::AsyncComputeTaskPool::get().spawn(async move {
            error_from_root(&root, &slot).map(|_| ()).map_err(|error| error.to_string())
        }).await
    }
    #[cfg(target_arch = "wasm32")]
    {
        sanitize_slot_name(&slot).map_err(|error| error.to_string())?;
        while cached_exists(&root, &slot).is_none() {
            warm_index(&root, &slot).await?;
        }
        let (stamp, cached) = with_slot_cache(&root, |cache| {
            cache.store.check_available()?;
            Ok((cache.stamp, cache.errors.contains_key(&slot)))
        }).map_err(|error| error.to_string())?;
        if cached { return Ok(()); }
        let problem = match read_index(&root, &slot) {
            Ok(None) => None,
            Ok(Some(index)) => {
                crate::storage_worker::ReadLane::Snapshot.wait_for_capacity().await?;
                match read_generation(&root, &index, "snapshot", "sav") {
                    Ok(bytes) => crate::storage_worker::inspect_snapshot(bytes, &index.metadata).await?,
                    Err(error @ StorageError::InvalidSave(_)) => Some(error.to_string()),
                    Err(error) => return Err(error.to_string()),
                }
            }
            Err(error @ (StorageError::InvalidSave(_) | StorageError::HsonData(_))) =>
                Some(error.to_string()),
            Err(error) => return Err(error.to_string()),
        };
        with_slot_cache(&root, |cache| {
            if cache.stamp == stamp { cache.errors.insert(slot, problem); }
            Ok(())
        }).map_err(|error| error.to_string())
    }
}


fn read_generation(
    root: &Path,
    index: &SlotIndex,
    kind: &str,
    extension: &str,
) -> Result<Vec<u8>, StorageError> {
    let key = format!("{kind}-{}", index.generation);
    store(root, extension)
        .read(&key)?
        .ok_or_else(|| StorageError::InvalidSave(format!("missing generation record `{key}`")))
}

pub(crate) fn save_slot_exists(slot: &str) -> Result<bool, StorageError> {
    let root = save_root_path();
    slot_exists_at(&root, slot)
}

#[cfg(test)]
pub(crate) fn delete_save_slot(slot: &str) -> Result<hiraku_storage::WriteQueued, StorageError> {
    delete_slot_at(&save_root_path(), slot)
}

#[cfg(test)]
fn delete_slot_at(root: &Path, slot: &str) -> Result<hiraku_storage::WriteQueued, StorageError> {
    mutation::publish_blocking(prepare_delete(root, slot)?)
}

fn slot_exists_at(root: &Path, slot: &str) -> Result<bool, StorageError> {
    exists_from_index(read_index(root, slot))
}

fn exists_from_index(index: Result<Option<std::sync::Arc<SlotIndex>>, StorageError>) -> Result<bool, StorageError> {
    match index {
        Ok(index) => Ok(index.is_some()),
        // A corrupt publication still occupies the slot and can be deleted.
        Err(StorageError::InvalidSave(_) | StorageError::HsonData(_)) => Ok(true),
        Err(error) => Err(error),
    }
}

fn require_index(root: &Path, slot: &str) -> Result<std::sync::Arc<SlotIndex>, StorageError> {
    read_index(root, slot)?.ok_or_else(|| StorageError::MissingSlot(slot.to_owned()))
}

pub(crate) fn load_save_data(slot: &str) -> Result<SaveGameData, StorageError> {
    load_save_data_from_root(&save_root_path(), slot)
}

pub(crate) fn load_save_data_from_root(root: &Path, slot: &str) -> Result<SaveGameData, StorageError> {
    let index = require_index(root, slot)?;
    let payload = read_generation(root, &index, "snapshot", "sav")?;
    let data = decode_save_data(&payload)?;
    index.metadata.check_identity(data.version, &data.resume_script)?;
    Ok(data)
}

pub(crate) fn has_save_thumbnail(slot: &str) -> Result<bool, StorageError> {
    Ok(read_index(&save_root_path(), slot)?.is_some_and(|index| index.metadata.has_thumbnail))
}


/// Expensive snapshot validation is shared by every save-page query at the
/// same actual backend revision. Loading a slot still reads its current bytes.
pub(crate) fn save_slot_error(slot: &str) -> Result<Option<String>, StorageError> {
    error_from_root(&save_root_path(), slot)
}

fn inspect_snapshot(bytes: &[u8], metadata: &SaveSlotMetadata) -> Option<String> {
    decode_save_data(bytes)
        .and_then(|data| metadata.check_identity(data.version, &data.resume_script))
        .err().map(|error| error.to_string())
}

fn error_from_root(root: &Path, slot: &str) -> Result<Option<String>, StorageError> {
    sanitize_slot_name(slot)?;
    let (stamp, cached) = with_slot_cache(root, |cache| {
        cache.store.check_available()?;
        Ok((cache.stamp, cache.errors.get(slot).cloned()))
    })?;
    if let Some(error) = cached { return Ok(error); }
    let error = match read_index(root, slot) {
        Ok(None) => None,
        Ok(Some(index)) => match read_generation(root, &index, "snapshot", "sav") {
            Ok(bytes) => inspect_snapshot(&bytes, &index.metadata),
            Err(error @ StorageError::InvalidSave(_)) => Some(error.to_string()),
            Err(error) => return Err(error),
        },
        Err(error @ (StorageError::InvalidSave(_) | StorageError::HsonData(_))) => Some(error.to_string()),
        Err(error) => return Err(error),
    };
    with_slot_cache(root, |cache| {
        if cache.stamp == stamp { cache.errors.insert(slot.to_owned(), error.clone()); }
        Ok(())
    })?;
    Ok(error)
}

#[cfg(test)]
fn metadata_from_root(root: &Path, slot: &str) -> Result<SaveSlotMetadata, StorageError> {
    Ok(require_index(root, slot)?.metadata.clone())
}

pub(crate) fn thumbnail_from_root(root: &Path, slot: &str) -> Result<Vec<u8>, StorageError> {
    let index = require_index(root, slot)?;
    if index.metadata.has_thumbnail {
        read_generation(root, &index, "thumbnail", "png")
    } else {
        Ok(Vec::new())
    }
}

#[cfg(test)]
pub(crate) fn write_save_data_to_root(
    root: &Path,
    slot: &str,
    data: &SaveGameData,
) -> Result<hiraku_storage::WriteQueued, StorageError> {
    mutation::publish_blocking(mutation::prepare_save_from(
        root, slot, data, data.thumbnail_png.clone(), SlotDetails::capture(String::new(), data),
    )?)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod cache_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> PathBuf {
        std::env::temp_dir().join(format!("hiraku-slots-{}", uuid::Uuid::new_v4()))
    }

    fn durable(root: &Path) {
        futures_lite::future::block_on(store(root, "hson").wait_for_durability())
            .expect("synthetic slot writes complete");
    }

    #[test]
    fn repeated_overwrite_reclaims_only_the_replaced_generation_and_its_preview() {
        let root = temp_root();
        let mut data = SaveGameData {
            thumbnail_png: vec![137, 80, 78, 71],
            ..Default::default()
        };
        write_save_data_to_root(&root, "bob", &data).expect("independent slot");
        let bob = require_index(&root, "bob").expect("independent generation");
        write_save_data_to_root(&root, "alice", &data).expect("initial generation");
        for _ in 0..8 {
            let previous = require_index(&root, "alice").expect("previous index");
            write_save_data_to_root(&root, "alice", &data).expect("publish before reclaiming");
            let current = require_index(&root, "alice").expect("current index");
            assert_ne!(current.generation, previous.generation);
            assert!(load_save_data_from_root(&root, "alice").is_ok());
            assert_eq!(
                thumbnail_from_root(&root, "alice").expect("current preview"),
                data.thumbnail_png
            );
            durable(&root);
            assert!(
                !root
                    .join(format!("snapshot-{}.sav", previous.generation))
                    .exists()
            );
            assert!(
                !root
                    .join(format!("thumbnail-{}.png", previous.generation))
                    .exists()
            );
            assert!(
                root.join(format!("snapshot-{}.sav", bob.generation))
                    .exists()
            );
            assert!(
                root.join(format!("thumbnail-{}.png", bob.generation))
                    .exists()
            );
        }
        let previous = require_index(&root, "alice").expect("last illustrated generation");
        data.thumbnail_png.clear();
        write_save_data_to_root(&root, "alice", &data).expect("overwrite without a preview");
        assert!(
            thumbnail_from_root(&root, "alice")
                .expect("empty preview")
                .is_empty()
        );
        durable(&root);
        assert!(
            !root
                .join(format!("thumbnail-{}.png", previous.generation))
                .exists()
        );
        assert_eq!(std::fs::read_dir(&root).expect("test directory").count(), 5);
        std::fs::remove_dir_all(root).expect("remove synthetic generations");
    }

    #[test]
    fn a_cleanup_error_does_not_report_a_published_replacement_as_a_failed_save() {
        let root = temp_root();
        let data = SaveGameData::default();
        write_save_data_to_root(&root, "alice", &data).expect("initial slot");
        let previous = require_index(&root, "alice").expect("initial index");
        durable(&root);
        let old_snapshot = root.join(format!("snapshot-{}.sav", previous.generation));
        std::fs::remove_file(&old_snapshot).expect("remove synthetic payload");
        std::fs::create_dir(&old_snapshot)
            .expect("simulate an obsolete payload that cannot be unlinked");
        write_save_data_to_root(&root, "alice", &data)
            .expect("replacement was published successfully");
        let current = require_index(&root, "alice").expect("replacement index");
        assert_ne!(current.generation, previous.generation);
        assert!(load_save_data_from_root(&root, "alice").is_ok());
        durable(&root);
        std::fs::remove_dir_all(root).expect("remove synthetic generations");
    }

    #[test]
    fn deleting_a_slot_removes_its_generation_without_decoding_or_touching_other_slots() {
        let root = temp_root();
        let data = SaveGameData {
            thumbnail_png: vec![137, 80, 78, 71],
            ..Default::default()
        };
        for slot in ["alice", "bob"] {
            write_save_data_to_root(&root, slot, &data).expect("write synthetic slot");
        }
        let index = require_index(&root, "alice").expect("slot index");
        store(&root, "sav")
            .enqueue_write(&format!("snapshot-{}", index.generation), b"corrupt")
            .expect("corrupt synthetic snapshot");
        delete_slot_at(&root, "alice").expect("delete without decoding snapshot");
        assert!(!slot_exists_at(&root, "alice").expect("deleted index"));
        assert!(
            !store(&root, "sav")
                .contains(&format!("snapshot-{}", index.generation))
                .expect("deleted snapshot")
        );
        assert!(slot_exists_at(&root, "bob").expect("other slot retained"));
        assert!(
            !store(&root, "png")
                .contains(&format!("thumbnail-{}", index.generation))
                .expect("deleted preview")
        );
        delete_slot_at(&root, "alice").expect("repeated deletion is idempotent");
        assert!(delete_slot_at(&root, "../bob").is_err());
        store(&root, "hson")
            .enqueue_write(&index_key("alice").expect("key"), b"corrupt")
            .expect("corrupt synthetic index");
        delete_slot_at(&root, "alice").expect("delete malformed index");
        assert!(!slot_exists_at(&root, "alice").expect("malformed slot removed"));
        durable(&root);
        std::fs::remove_dir_all(&root).expect("remove synthetic test directory");
    }

    #[test]
    fn preview_survives_missing_and_corrupt_snapshot_and_overwrite() {
        let root = temp_root();
        let mut data = SaveGameData {
            thumbnail_png: vec![137, 80, 78, 71],
            ..Default::default()
        };
        write_save_data_to_root(&root, "alice", &data).expect("publish slot");
        assert!(
            load_save_data_from_root(&root, "alice")
                .expect("snapshot")
                .thumbnail_png
                .is_empty()
        );
        let index = require_index(&root, "alice").expect("index");
        durable(&root);
        let snapshot_key = format!("snapshot-{}", index.generation);
        let raw = hiraku_storage::PlatformStorage::new(&root, SAVE_NAMESPACE, "sav");
        hiraku_storage::ByteStorage::write(&raw, &snapshot_key, &[0xff]).expect("corrupt synthetic snapshot");
        assert!(load_save_data_from_root(&root, "alice").is_err());
        assert!(
            metadata_from_root(&root, "alice")
                .expect("metadata")
                .has_thumbnail
        );
        assert_eq!(
            thumbnail_from_root(&root, "alice").expect("preview"),
            data.thumbnail_png
        );
        hiraku_storage::ByteStorage::remove(&raw, &snapshot_key).expect("remove synthetic snapshot");
        assert!(load_save_data_from_root(&root, "alice").is_err());
        assert_eq!(
            thumbnail_from_root(&root, "alice").expect("preview"),
            data.thumbnail_png
        );
        data.thumbnail_png.clear();
        write_save_data_to_root(&root, "alice", &data).expect("overwrite");
        assert!(
            !metadata_from_root(&root, "alice")
                .expect("metadata")
                .has_thumbnail
        );
        assert!(
            thumbnail_from_root(&root, "alice")
                .expect("no preview")
                .is_empty()
        );
        durable(&root);
        std::fs::remove_dir_all(root).expect("remove test generation files");
    }

    #[test]
    fn metadata_required_and_incompatible_snapshot_does_not_hide_preview() {
        let root = temp_root();
        save_storage(&root)
            .enqueue_write("bob", b"old snapshot")
            .expect("fixture");
        assert!(!slot_exists_at(&root, "bob").expect("slot lookup"));
        assert!(load_save_data_from_root(&root, "bob").is_err());
        assert!(thumbnail_from_root(&root, "bob").is_err());
        let data = SaveGameData {
            version: CURRENT_SAVE_VERSION + 1,
            thumbnail_png: vec![1, 2],
            ..Default::default()
        };
        write_save_data_to_root(&root, "bob", &data).expect("publish");
        assert!(slot_exists_at(&root, "bob").expect("slot lookup"));
        assert!(load_save_data_from_root(&root, "bob").is_err());
        assert_eq!(
            thumbnail_from_root(&root, "bob").expect("preview"),
            data.thumbnail_png
        );
        assert_eq!(
            metadata_from_root(&root, "bob").expect("metadata").version,
            data.version
        );
        assert!(write_save_data_to_root(&root, "../alice", &data).is_err());
        durable(&root);
        std::fs::remove_dir_all(root).expect("remove test generation files");
    }
}
