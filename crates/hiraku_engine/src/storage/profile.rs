//! Project-owned durable data in one document, outside SaveGameData.
use hiraku_script::{Value, hson::HsonValue, symbol::SymbolManifest};
#[cfg(test)]
use hiraku_storage::ByteStorage;
use hiraku_storage::{BufferedStorage as PlatformStorage, StorageError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const DOCUMENT_KEY: &str = "profile";
const DOCUMENT_LIMITS: hiraku_script::bhson::Limits = hiraku_script::bhson::Limits {
    max_bytes: 16 * 1024 * 1024,
    max_depth: hiraku_script::bhson::Limits::DEFAULT.max_depth,
    max_values: 262_144,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileDocument {
    version: u32,
    entries: BTreeMap<String, HsonValue>,
}

impl ProfileDocument {
    fn decode(bytes: Option<&[u8]>) -> Result<Self, String> {
        let Some(bytes) = bytes else {
            return Ok(Self {
                version: 1,
                entries: BTreeMap::new(),
            });
        };
        let document: Self = hiraku_script::bhson::from_slice_with_limits(bytes, DOCUMENT_LIMITS)
            .map_err(|error| error.to_string())?;
        if document.version != 1 {
            return Err("unsupported profile document version".into());
        }
        Ok(document)
    }

    fn encode(&self) -> Result<Vec<u8>, StorageError> {
        hiraku_script::bhson::to_vec_with_limits(self, DOCUMENT_LIMITS)
            .map_err(|error| StorageError::Corrupt(error.to_string()))
    }

    #[cfg(test)]
    fn insert(&mut self, id: &str, value: HsonValue) -> Result<bool, StorageError> {
        let key = key(id)?;
        if self.entries.get(key) == Some(&value) {
            return Ok(false);
        }
        self.entries.insert(key.to_owned(), value);
        Ok(true)
    }
}

const MAX_CACHED_BACKENDS: usize = 16;
const READ_PROGRESS_PREFIX: &str = "hiraku/read/";

struct CachedProfile {
    store: PlatformStorage,
    stamp: hiraku_storage::CacheStamp,
    publishing: std::sync::atomic::AtomicBool,
    dirty: std::sync::atomic::AtomicBool,
    has_read_overlay: std::sync::atomic::AtomicBool,
    read_overlay: std::sync::RwLock<std::collections::HashMap<String, i64>>,
    document: Result<std::sync::Arc<ProfileDocument>, String>,
}

impl CachedProfile {
    fn new(
        store: PlatformStorage,
        stamp: hiraku_storage::CacheStamp,
        dirty: bool,
        document: Result<std::sync::Arc<ProfileDocument>, String>,
    ) -> Self {
        Self {
            store,
            stamp,
            publishing: std::sync::atomic::AtomicBool::new(false),
            dirty: std::sync::atomic::AtomicBool::new(dirty),
            has_read_overlay: std::sync::atomic::AtomicBool::new(false),
            read_overlay: std::sync::RwLock::new(std::collections::HashMap::new()),
            document,
        }
    }

    fn is_dirty(&self) -> bool {
        self.dirty.load(std::sync::atomic::Ordering::Acquire)
    }

    fn lookup_entry(&self, key: &str) -> Result<Option<HsonValue>, StorageError> {
        if key.starts_with(READ_PROGRESS_PREFIX)
            && self
                .has_read_overlay
                .load(std::sync::atomic::Ordering::Acquire)
        {
            let overlay = self
                .read_overlay
                .read()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(&bits) = overlay.get(key) {
                return Ok(Some(scalar_record(&Value::Int(bits))?));
            }
        }
        let doc = self
            .document
            .as_ref()
            .map_err(|error| StorageError::Corrupt(error.clone()))?;
        Ok(doc.entries.get(key).cloned())
    }

    fn read_progress_bits(&self, key: &str) -> Result<i64, StorageError> {
        if self
            .has_read_overlay
            .load(std::sync::atomic::Ordering::Acquire)
        {
            let overlay = self
                .read_overlay
                .read()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(&bits) = overlay.get(key) {
                return Ok(bits);
            }
        }
        let doc = self
            .document
            .as_ref()
            .map_err(|error| StorageError::Corrupt(error.clone()))?;
        decode_int(doc.entries.get(key).cloned())
    }

    fn merge_read_overlay_into(&self, target: &mut ProfileDocument) -> Result<(), StorageError> {
        if !self
            .has_read_overlay
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Ok(());
        }
        let overlay = self
            .read_overlay
            .read()
            .unwrap_or_else(|error| error.into_inner());
        for (key, &bits) in overlay.iter() {
            target
                .entries
                .insert(key.clone(), scalar_record(&Value::Int(bits))?);
        }
        Ok(())
    }

    fn matches_live(&self, store: &PlatformStorage, stamp_before: hiraku_storage::CacheStamp) -> bool {
        self.stamp.identity == stamp_before.identity
            && (self.stamp.revision == stamp_before.revision
                || self.stamp.revision == store.cache_stamp().revision
                || self.publishing.load(std::sync::atomic::Ordering::Acquire))
    }
}

struct ProfileCache {
    entries: Vec<std::sync::Arc<CachedProfile>>,
}

impl ProfileCache {
    fn find_live(
        &self,
        store: &PlatformStorage,
        stamp_before: hiraku_storage::CacheStamp,
    ) -> Option<&std::sync::Arc<CachedProfile>> {
        self.entries
            .iter()
            .rev()
            .find(|entry| entry.matches_live(store, stamp_before))
    }

    fn find_exact(&self, stamp: hiraku_storage::CacheStamp) -> Option<&std::sync::Arc<CachedProfile>> {
        self.entries.iter().rev().find(|entry| entry.stamp == stamp)
    }

    fn find_identity(&self, identity: u64) -> Option<&std::sync::Arc<CachedProfile>> {
        self.entries
            .iter()
            .rev()
            .find(|entry| entry.stamp.identity == identity)
    }

    fn with_upserted(current: Option<&Self>, entry: std::sync::Arc<CachedProfile>) -> Self {
        let mut entries = current
            .map(|cache| {
                cache
                    .entries
                    .iter()
                    .filter(|existing| existing.stamp.identity != entry.stamp.identity)
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if entries.len() >= MAX_CACHED_BACKENDS {
            entries.remove(0);
        }
        entries.push(entry);
        Self { entries }
    }
}

struct PublishingGuard<'a>(Option<&'a std::sync::atomic::AtomicBool>);

impl Drop for PublishingGuard<'_> {
    fn drop(&mut self) {
        if let Some(flag) = self.0 {
            flag.store(false, std::sync::atomic::Ordering::Release);
        }
    }
}

static CACHE: arc_swap::ArcSwapOption<ProfileCache> = arc_swap::ArcSwapOption::const_empty();
static LOAD_GATE: std::sync::LazyLock<std::sync::Mutex<()>> =
    std::sync::LazyLock::new(Default::default);
static BACKEND: arc_swap::ArcSwapOption<(std::path::PathBuf, PlatformStorage)> =
    arc_swap::ArcSwapOption::const_empty();
static RAM_REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static MUTATION_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PRE_DURABILITY_REGISTERED: std::sync::Once = std::sync::Once::new();
#[cfg(test)]
static DISK_FLUSH_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn install_pre_durability_flush() {
    PRE_DURABILITY_REGISTERED.call_once(|| {
        hiraku_storage::set_pre_durability_flush(Some(std::sync::Arc::new(flush_all_dirty)));
    });
}

#[cfg(test)]
pub(crate) fn disk_flush_count_for_test() -> u64 {
    DISK_FLUSH_COUNT.load(std::sync::atomic::Ordering::Acquire)
}

pub(crate) fn is_dirty() -> bool {
    let Some(cache) = CACHE.load_full() else {
        return false;
    };
    cache
        .entries
        .iter()
        .any(|entry| entry.is_dirty() && entry.stamp == entry.store.cache_stamp())
}

pub(crate) fn mutation_seq() -> u64 {
    MUTATION_SEQ.load(std::sync::atomic::Ordering::Acquire)
}

pub(crate) fn clear_cache() {
    let _gate = LOAD_GATE.lock().unwrap_or_else(|error| error.into_inner());
    CACHE.store(None);
    BACKEND.store(None);
}

fn load_under_gate(
    _gate: &std::sync::MutexGuard<'_, ()>,
    store: &PlatformStorage,
) -> Result<std::sync::Arc<CachedProfile>, StorageError> {
    store.check_available()?;
    loop {
        let stamp = store.cache_stamp();
        let snapshot = CACHE.load_full();
        if let Some(existing) = snapshot.as_deref().and_then(|cache| cache.find_exact(stamp)) {
            return Ok(existing.clone());
        }
        let document = ProfileDocument::decode(
            store
                .read_with_limit(DOCUMENT_KEY, DOCUMENT_LIMITS.max_bytes)?
                .as_deref(),
        )
        .map(std::sync::Arc::new);
        if store.cache_stamp() != stamp {
            continue;
        }
        let installed = std::sync::Arc::new(CachedProfile::new(
            store.clone(),
            stamp,
            false,
            document,
        ));
        let next_cache = ProfileCache::with_upserted(snapshot.as_deref(), installed.clone());
        CACHE.store(Some(std::sync::Arc::new(next_cache)));
        return Ok(installed);
    }
}

fn find_live_entry(store: &PlatformStorage) -> Option<std::sync::Arc<CachedProfile>> {
    for _ in 0..8 {
        let stamp_before = store.cache_stamp();
        let cache = CACHE.load();
        if let Some(entry) = cache
            .as_deref()
            .and_then(|cache| cache.find_live(store, stamp_before))
        {
            return Some(entry.clone());
        }
        let cache_after = CACHE.load();
        let same_cache = match (cache.as_ref(), cache_after.as_ref()) {
            (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same_cache && store.cache_stamp() == stamp_before {
            return None;
        }
    }
    let stamp_before = store.cache_stamp();
    CACHE
        .load()
        .as_deref()
        .and_then(|cache| cache.find_live(store, stamp_before))
        .cloned()
}

fn load_cached_or_warm(store: &PlatformStorage) -> Result<std::sync::Arc<CachedProfile>, StorageError> {
    store.check_available()?;
    if let Some(existing) = find_live_entry(store) {
        return Ok(existing);
    }
    // Serialize cold loads without making hot readers wait for filesystem
    // IO or decoding. Recheck after admission and before installation.
    let gate = LOAD_GATE.lock().unwrap_or_else(|error| error.into_inner());
    load_under_gate(&gate, store)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
fn with_document<T>(
    store: PlatformStorage,
    apply: impl FnOnce(
        &mut std::sync::Arc<ProfileDocument>,
        &PlatformStorage,
        &mut hiraku_storage::CacheStamp,
    ) -> Result<T, StorageError>,
) -> Result<T, StorageError> {
    let cache = load_cached_or_warm(&store)?;
    let mut document = cache
        .document
        .as_ref()
        .map_err(|error| StorageError::Corrupt(error.clone()))?
        .clone();
    let mut stamp = cache.stamp;
    apply(&mut document, &cache.store, &mut stamp)
}

pub(crate) fn warm() -> Result<(), StorageError> {
    let _ = load_cached_or_warm(&backend())?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn invalidate_cache_for_test() {
    backend().invalidate_cache();
}

/// A UI frame never waits for a writer, a cold read, or document decoding.
pub(super) fn cached_record(
    store: &PlatformStorage,
    id: &str,
) -> Option<Result<Option<HsonValue>, StorageError>> {
    let key = match key(id) {
        Ok(key) => key,
        Err(error) => return Some(Err(error)),
    };
    if let Err(error) = store.check_available() {
        return Some(Err(error));
    }
    let entry = find_live_entry(store)?;
    Some(entry.lookup_entry(key))
}

pub(super) fn warm_backend(store: PlatformStorage) -> Result<(), StorageError> {
    let _ = load_cached_or_warm(&store)?;
    Ok(())
}

/// Observers compare both the backend stamp and the in-memory mutation revision
/// so coalesced RAM writes notify UI observers immediately before disk flush.
pub(crate) fn revision() -> (hiraku_storage::CacheStamp, u64) {
    (
        backend().cache_stamp(),
        RAM_REVISION.load(std::sync::atomic::Ordering::Acquire),
    )
}

fn read_record(id: &str) -> Result<Option<HsonValue>, StorageError> {
    let key = key(id)?;
    let cache = load_cached_or_warm(&backend())?;
    cache.lookup_entry(key)
}

fn write_cached_locked(
    _gate: &std::sync::MutexGuard<'_, ()>,
    document: &mut std::sync::Arc<ProfileDocument>,
    store: &PlatformStorage,
    stamp: &mut hiraku_storage::CacheStamp,
    id: &str,
    value: HsonValue,
) -> Result<(), StorageError> {
    let key = key(id)?;
    let snapshot = CACHE.load_full();
    let publishing_entry = snapshot
        .as_deref()
        .and_then(|cache| cache.find_identity(stamp.identity))
        .filter(|entry| entry.stamp == *stamp);
    let was_dirty = publishing_entry.is_some_and(|entry| entry.is_dirty());
    if !was_dirty && document.entries.get(key) == Some(&value) {
        return Ok(());
    }
    let mut updated = (**document).clone();
    if let Some(entry) = publishing_entry {
        entry.merge_read_overlay_into(&mut updated)?;
    }
    updated.entries.insert(key.to_owned(), value);
    // Keep the prior stamp on encoding or queue failure: uncertain publication
    // must reload the actual backend, never bless the speculative decoded document.
    let payload = updated.encode()?;
    if let Some(entry) = publishing_entry {
        entry
            .publishing
            .store(true, std::sync::atomic::Ordering::Release);
    }
    let _publishing_guard = PublishingGuard(publishing_entry.map(|entry| &entry.publishing));
    let accepted_stamp = store
        .enqueue_generation(vec![hiraku_storage::GenerationRecord {
            key: DOCUMENT_KEY.into(),
            extension: "bhson".into(),
            payload,
        }])?
        .cache_stamp();
    #[cfg(test)]
    DISK_FLUSH_COUNT.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    let updated = std::sync::Arc::new(updated);
    let next_entry = std::sync::Arc::new(CachedProfile::new(
        store.clone(),
        accepted_stamp,
        false,
        Ok(updated.clone()),
    ));
    let next_cache = ProfileCache::with_upserted(snapshot.as_deref(), next_entry);
    CACHE.store(Some(std::sync::Arc::new(next_cache)));
    RAM_REVISION.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    *document = updated;
    *stamp = accepted_stamp;
    Ok(())
}

fn mark_dirty_in_cache_locked(
    _gate: &std::sync::MutexGuard<'_, ()>,
    store: &PlatformStorage,
    stamp: hiraku_storage::CacheStamp,
    updated: ProfileDocument,
) {
    install_pre_durability_flush();
    let snapshot = CACHE.load_full();
    let next_entry = std::sync::Arc::new(CachedProfile::new(
        store.clone(),
        stamp,
        true,
        Ok(std::sync::Arc::new(updated)),
    ));
    let next_cache = ProfileCache::with_upserted(snapshot.as_deref(), next_entry);
    CACHE.store(Some(std::sync::Arc::new(next_cache)));
    RAM_REVISION.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    MUTATION_SEQ.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
}

fn flush_store_locked(
    _gate: &std::sync::MutexGuard<'_, ()>,
    store: &PlatformStorage,
) -> Result<Option<hiraku_storage::WriteQueued>, StorageError> {
    store.check_available()?;
    let stamp = store.cache_stamp();
    let snapshot = CACHE.load_full();
    let Some(entry) = snapshot
        .as_deref()
        .and_then(|cache| cache.find_exact(stamp))
    else {
        return Ok(None);
    };
    if !entry.is_dirty() {
        return Ok(None);
    }
    let base_document = entry
        .document
        .as_ref()
        .map_err(|error| StorageError::Corrupt(error.clone()))?
        .clone();
    let document = if entry
        .has_read_overlay
        .load(std::sync::atomic::Ordering::Acquire)
    {
        let mut merged = (*base_document).clone();
        entry.merge_read_overlay_into(&mut merged)?;
        std::sync::Arc::new(merged)
    } else {
        base_document
    };
    let payload = match document.encode() {
        Ok(payload) => payload,
        Err(error) => {
            store.invalidate_cache();
            return Err(error);
        }
    };
    entry
        .publishing
        .store(true, std::sync::atomic::Ordering::Release);
    let _publishing_guard = PublishingGuard(Some(&entry.publishing));
    let queued = store.enqueue_generation(vec![hiraku_storage::GenerationRecord {
        key: DOCUMENT_KEY.into(),
        extension: "bhson".into(),
        payload,
    }])?;
    #[cfg(test)]
    DISK_FLUSH_COUNT.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    let accepted_stamp = queued.cache_stamp();
    let next_entry = std::sync::Arc::new(CachedProfile::new(
        store.clone(),
        accepted_stamp,
        false,
        Ok(document),
    ));
    let next_cache = ProfileCache::with_upserted(snapshot.as_deref(), next_entry);
    CACHE.store(Some(std::sync::Arc::new(next_cache)));
    Ok(Some(queued))
}

/// Flushes any coalesced dirty profile edits for the active backend to disk.
pub(crate) fn flush() -> Result<Option<hiraku_storage::WriteQueued>, StorageError> {
    if !is_dirty() {
        return Ok(None);
    }
    let store = backend();
    let gate = LOAD_GATE.lock().unwrap_or_else(|error| error.into_inner());
    flush_store_locked(&gate, &store)
}

/// Flushes every cached profile backend that currently holds dirty RAM edits.
pub(crate) fn flush_all_dirty() -> Result<(), StorageError> {
    if !is_dirty() {
        return Ok(());
    }
    let gate = LOAD_GATE.lock().unwrap_or_else(|error| error.into_inner());
    let stores: Vec<PlatformStorage> = CACHE
        .load_full()
        .map(|cache| {
            cache
                .entries
                .iter()
                .filter(|entry| entry.is_dirty())
                .map(|entry| entry.store.clone())
                .collect()
        })
        .unwrap_or_default();
    let mut first_error = None;
    for store in stores {
        if let Err(error) = flush_store_locked(&gate, &store)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Synchronous RAM fast-path for Story VM `profile.write_any`.
///
/// - If the profile is not yet warm in RAM, returns `Err(NativeError::WouldBlock)`
///   so the Story VM falls back to the async `StorageTask` loader/writer.
/// - If warm and the key already equals `value`, returns `Ok(())` with zero
///   suspension, zero allocation, and zero disk write.
/// - If warm and the value changed, updates RAM immediately, marks dirty for
///   coalesced disk flush, and returns `Ok(())` without suspending the VM.
pub(crate) fn try_write_object_cached(
    id: &str,
    value: &Value,
    symbols: &SymbolManifest,
) -> Result<(), hiraku_script::native::NativeError> {
    use hiraku_script::native::NativeError;
    let key = key(id).map_err(|error| NativeError::message(error.to_string()))?;
    let value = hiraku_script::persistence::to_value(value, symbols).map_err(NativeError::message)?;
    let store = backend();
    store
        .check_available()
        .map_err(|error| NativeError::message(error.to_string()))?;
    let Some(existing) = find_live_entry(&store) else {
        return Err(NativeError::WouldBlock);
    };
    if existing
        .lookup_entry(key)
        .map_err(|error| NativeError::message(error.to_string()))?
        .as_ref()
        == Some(&value)
    {
        return Ok(());
    }
    let gate = LOAD_GATE.lock().unwrap_or_else(|error| error.into_inner());
    store
        .check_available()
        .map_err(|error| NativeError::message(error.to_string()))?;
    let Some(existing) = find_live_entry(&store) else {
        return Err(NativeError::WouldBlock);
    };
    if existing
        .lookup_entry(key)
        .map_err(|error| NativeError::message(error.to_string()))?
        .as_ref()
        == Some(&value)
    {
        return Ok(());
    }
    let doc = existing
        .document
        .as_ref()
        .map_err(|error| NativeError::message(StorageError::Corrupt(error.clone()).to_string()))?;
    let mut updated = (**doc).clone();
    existing
        .merge_read_overlay_into(&mut updated)
        .map_err(|error| NativeError::message(error.to_string()))?;
    updated.entries.insert(key.to_owned(), value);
    mark_dirty_in_cache_locked(&gate, &store, existing.stamp, updated);
    Ok(())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
fn write_cached(
    document: &mut std::sync::Arc<ProfileDocument>,
    store: &PlatformStorage,
    stamp: &mut hiraku_storage::CacheStamp,
    id: &str,
    value: HsonValue,
) -> Result<(), StorageError> {
    key(id)?;
    let gate = LOAD_GATE.lock().unwrap_or_else(|error| error.into_inner());
    if *stamp != store.cache_stamp() {
        let latest = load_under_gate(&gate, store)?;
        *document = latest
            .document
            .as_ref()
            .map_err(|error| StorageError::Corrupt(error.clone()))?
            .clone();
        *stamp = latest.stamp;
    }
    write_cached_locked(&gate, document, store, stamp, id, value)
}

fn write_record(id: &str, value: HsonValue) -> Result<(), StorageError> {
    key(id)?;
    let store = backend();
    let gate = LOAD_GATE.lock().unwrap_or_else(|error| error.into_inner());
    let cache = load_under_gate(&gate, &store)?;
    let mut document = cache
        .document
        .as_ref()
        .map_err(|error| StorageError::Corrupt(error.clone()))?
        .clone();
    let mut stamp = cache.stamp;
    write_cached_locked(&gate, &mut document, &cache.store, &mut stamp, id, value)
}

pub(super) fn backend() -> PlatformStorage {
    let root = super::save_root_path();
    if let Some(cached) = BACKEND.load().as_ref()
        && cached.0 == root
    {
        return cached.1.clone();
    }
    let store = PlatformStorage::new(&root, "hiraku.profile.bhson", "bhson");
    BACKEND.store(Some(std::sync::Arc::new((root, store.clone()))));
    store
}

fn key(id: &str) -> Result<&str, StorageError> {
    if id.trim().is_empty() {
        return Err(StorageError::InvalidKey);
    }
    Ok(id)
}

pub(crate) fn read_object(id: &str, symbols: &SymbolManifest) -> Result<Option<Value>, String> {
    read_record(id)
        .map_err(|error| error.to_string())?
        .map(|value| hiraku_script::persistence::from_value(value, symbols))
        .transpose()
}

pub(crate) fn write_object(id: &str, value: &Value, symbols: &SymbolManifest) -> Result<(), String> {
    // Fully validate before touching the existing record.
    let value = hiraku_script::persistence::to_value(value, symbols)?;
    write_record(id, value).map_err(|error| error.to_string())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn read_bool(id: &str) -> Result<bool, StorageError> {
    decode_bool(read_record(id)?)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn write_bool(id: &str, value: bool) -> Result<(), StorageError> {
    write_record(id, scalar_record(&Value::Bool(value))?)
}

/// Missing project-owned counters start at zero, independently of save slots.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn read_int(id: &str) -> Result<i64, StorageError> {
    decode_int(read_record(id)?)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn write_int(id: &str, value: i64) -> Result<(), StorageError> {
    write_record(id, scalar_record(&Value::Int(value))?)
}

/// Sample before presentation; commit only when the conductor leaves the page.
/// One integer holds 64 flags. Replaying a page does not enqueue another write.
pub(crate) fn reading_progress(section: &str, index: u32, complete: bool) -> Result<bool, StorageError> {
    reading_progress_in(backend(), section, index, complete)
}

/// Coalesced/deferred reading-progress commit for live dialogue advancement.
/// Updates a lightweight per-cache read-progress overlay in O(1) without cloning
/// `ProfileDocument` or bumping `RAM_REVISION` (so UI `profile` observers do not
/// re-evaluate on internal `hiraku/read/*` bit flips), while marking the profile
/// dirty so rapid page advances share one debounced/boundary disk flush.
pub(crate) fn mark_reading_progress_deferred(section: &str, index: u32) -> Result<bool, StorageError> {
    let store = backend();
    let index = index.checked_sub(1).ok_or(StorageError::InvalidKey)?;
    let id = format!("{READ_PROGRESS_PREFIX}{section}/{}", index / 64);
    let mask = 1_i64 << (index % 64);
    let fast_cache = load_cached_or_warm(&store)?;
    if fast_cache.read_progress_bits(&id)? & mask != 0 {
        return Ok(true);
    }
    let gate = LOAD_GATE.lock().unwrap_or_else(|error| error.into_inner());
    let cache = load_under_gate(&gate, &store)?;
    let doc = cache
        .document
        .as_ref()
        .map_err(|error| StorageError::Corrupt(error.clone()))?;
    let mut overlay = cache
        .read_overlay
        .write()
        .unwrap_or_else(|error| error.into_inner());
    let bits = match overlay.get(&id).copied() {
        Some(bits) => bits,
        None => decode_int(doc.entries.get(&id).cloned())?,
    };
    if bits & mask != 0 {
        return Ok(true);
    }
    overlay.insert(id, bits | mask);
    drop(overlay);
    cache
        .has_read_overlay
        .store(true, std::sync::atomic::Ordering::Release);
    cache
        .dirty
        .store(true, std::sync::atomic::Ordering::Release);
    install_pre_durability_flush();
    MUTATION_SEQ.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    Ok(false)
}

fn reading_progress_in(store: PlatformStorage, section: &str, index: u32, complete: bool) -> Result<bool, StorageError> {
    let index = index.checked_sub(1).ok_or(StorageError::InvalidKey)?;
    let id = format!("{READ_PROGRESS_PREFIX}{section}/{}", index / 64);
    let mask = 1_i64 << (index % 64);
    let fast_cache = load_cached_or_warm(&store)?;
    let already_read = fast_cache.read_progress_bits(&id)? & mask != 0;
    if already_read || !complete {
        return Ok(already_read);
    }
    let gate = LOAD_GATE.lock().unwrap_or_else(|error| error.into_inner());
    let cache = load_under_gate(&gate, &store)?;
    let mut doc = cache
        .document
        .as_ref()
        .map_err(|error| StorageError::Corrupt(error.clone()))?
        .clone();
    let mut stamp = cache.stamp;
    let bits = cache.read_progress_bits(&id)?;
    if bits & mask != 0 {
        return Ok(true);
    }
    write_cached_locked(
        &gate,
        &mut doc,
        &cache.store,
        &mut stamp,
        &id,
        scalar_record(&Value::Int(bits | mask))?,
    )?;
    Ok(false)
}

fn scalar_record(value: &Value) -> Result<HsonValue, StorageError> {
    hiraku_script::persistence::to_value(value, &SymbolManifest::default())
        .map_err(StorageError::Corrupt)
}

pub(super) fn decode_int(payload: Option<HsonValue>) -> Result<i64, StorageError> {
    let Some(payload) = payload else {
        return Ok(0);
    };
    match hiraku_script::persistence::from_value(payload, &SymbolManifest::default())
        .map_err(StorageError::Corrupt)?
    {
        Value::Int(value) => Ok(value),
        _ => Err(StorageError::Corrupt("profile value expects Int".into())),
    }
}

#[cfg(test)]
pub(super) fn decode_bool(payload: Option<HsonValue>) -> Result<bool, StorageError> {
    let Some(payload) = payload else {
        return Ok(false);
    };
    match hiraku_script::persistence::from_value(payload, &SymbolManifest::default())
        .map_err(StorageError::Corrupt)?
    {
        Value::Bool(value) => Ok(value),
        _ => Err(StorageError::Corrupt("profile value expects Bool".into())),
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod cache_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod budget_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use hiraku_script::native::{NativeError, NativeRegistry};
    use hiraku_script::{LinkedVm, LinkedVmEvent, ScriptSource, Value};

    /// Exercise the public generic wrapper and real serialization without
    /// touching a user's profile or requiring game assets.
    fn run_objects(source: &str) -> Result<(), String> {
        #[derive(Default)]
        struct Context {
            symbols: hiraku_script::symbol::SymbolManifest,
            bytes: Option<Vec<u8>>,
        }
        let mut registry = NativeRegistry::<Context>::new();
        registry
            .register_selector_fn(
                "profile", "write_any",
                hiraku_script::NativeEffect::Effect,
                |context: &mut Context, key: String, value: Value| {
                    let value = hiraku_script::persistence::to_value(&value, &context.symbols)
                        .map_err(NativeError::message)?;
                    let mut document = ProfileDocument::decode(context.bytes.as_deref())
                        .map_err(|error| NativeError::message(error.to_string()))?;
                    document
                        .insert(&key, value)
                        .map_err(|error| NativeError::message(error.to_string()))?;
                    context.bytes = Some(
                        document
                            .encode()
                            .map_err(|error| NativeError::message(error.to_string()))?,
                    );
                    Ok(())
                },
            )
            .expect("register write");
        registry
            .register_selector_fn(
                "profile", "read_raw",
                hiraku_script::NativeEffect::Query,
                |context: &mut Context, key: String| {
                    let mut document = ProfileDocument::decode(context.bytes.as_deref())
                        .map_err(|error| NativeError::message(error.to_string()))?;
                    document
                        .entries
                        .remove(&key)
                        .map(|value| {
                            hiraku_script::persistence::from_value(value, &context.symbols)
                                .map_err(NativeError::message)
                        })
                        .transpose()
                },
            )
            .expect("register read");
        registry
            .register_fn("verify", hiraku_script::NativeEffect::Pure, |_: &mut Context, value: bool| {
                if value {
                    Ok(())
                } else {
                    Err(NativeError::message("verification failed"))
                }
            })
            .expect("register verify");
        let project = hiraku_script::compile_project(
            vec![
                crate::script::story::profile_source(crate::authoring::ScriptDomain::Story),
                ScriptSource {
                    path: "main.hks".into(),
                    namespace: None,
                    source: source.into(),
                },
            ],
            &registry.manifest(),
        )
        .map_err(|error| format!("{error:?}"))?;
        let mut vm = LinkedVm::new(project.program, project.paths["main.hks"])
            .map_err(|error| error.to_string())?;
        let mut context = Context::default();
        let mut budget = 100_000;
        loop {
            match vm
                .step_with_budget(&mut budget)
                .map_err(|error| error.to_string())?
            {
                Some(LinkedVmEvent::Call(call)) => {
                    context.symbols = vm.symbols().clone();
                    let value = registry
                        .call(&mut context, &call)
                        .map_err(|error| error.to_string())?;
                    vm.resume(value).map_err(|error| error.to_string())?;
                }
                Some(LinkedVmEvent::BudgetExhausted) => {
                    return Err("test instruction budget exhausted".into());
                }
                Some(LinkedVmEvent::Completed(_)) | None => return Ok(()),
                Some(LinkedVmEvent::Statement(_)) => {}
            }
        }
    }

    #[test]
    fn object_profile_is_typed_and_independent_of_live_mutations() {
        run_objects(
            r#"
            struct Alice { name: String, scores: List<Int>, nickname: String? }
            enum Mood { happy(Int), sad }
            let alice = Alice.{ name: "alice", scores: [1, 2], nickname: null }
            profile.write("alice", alice)
            alice.name = "bob"
            let restored: Alice = profile.read("alice") ?: default()
            verify(restored.name == "alice")
            verify(restored.scores == [1, 2])
            verify(restored.nickname == null)
            verify(profile.read<Int>("missing") == null)
            verify((profile.read<Int>("missing") ?: default()) == 0)
            verify((profile.read("missing") ?: 42) == 42)
            let mood: Mood = .happy(7)
            profile.write("mood", mood)
            let loaded = profile.read("mood") ?: mood
            verify(when loaded { .happy(n) -> n == 7, .sad -> false })
            profile.write("duration", 9007199.254740993s)
            let duration: Duration = profile.read("duration") ?: default()
            verify(duration == 9007199.254740993s)
            profile.write("durations", .{ values: [-0.000000001s, 0s, 1ms] })
            let durations: .{ values: List<Duration> } = profile.read("durations") ?: default()
            verify(durations.values == [-0.000000001s, 0s, 1ms])
        "#,
        )
        .expect("typed object round trip");
    }

    #[test]
    fn object_profile_rejects_wrong_schema_and_callbacks() {
        let error = run_objects(
            r#"
            profile.write("alice", "alice")
            let value: Int = profile.read("alice") ?: default()
        "#,
        )
        .expect_err("a string cannot be read as an integer");
        assert!(error.contains("deserialize"), "{error}");
        let error = run_objects(
            r#"
            let callback: () -> Int = { 7 }
            profile.write("alice", .{ callback: callback })
        "#,
        )
        .expect_err("a closure cannot be persisted");
        assert!(error.contains("$.callback") && error.contains("Serialize"), "{error}");
        for source in [
            "profile.write(\"duration\", 1ms)\nlet value: Int = profile.read(\"duration\") ?: default()",
            "profile.write(\"duration\", 1ms)\nlet value: Float = profile.read(\"duration\") ?: default()",
            "profile.write(\"number\", 1)\nlet value: Duration = profile.read(\"number\") ?: default()",
        ] {
            let error = run_objects(source).expect_err("Duration is not a numeric alias");
            assert!(error.contains("deserialize"), "{error}");
        }
    }
    #[derive(Clone, Default)]
    struct Memory(std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>>);
    impl ByteStorage for Memory {
        fn read_with_limit(&self, key: &str, max_bytes: usize) -> Result<Option<Vec<u8>>, StorageError> {
            self.0.lock().expect("test store").get(key).map(|bytes| {
                if bytes.len() > max_bytes {
                    return Err(StorageError::BudgetExceeded { actual_bytes: bytes.len() as u64, max_bytes });
                }
                Ok(bytes.clone())
            }).transpose()
        }
        fn write(&self, key: &str, bytes: &[u8]) -> Result<(), StorageError> {
            self.0
                .lock()
                .expect("test store")
                .insert(key.into(), bytes.to_vec());
            Ok(())
        }
        fn remove(&self, key: &str) -> Result<(), StorageError> {
            self.0.lock().expect("test store").remove(key);
            Ok(())
        }
    }
    #[test]
    fn integer_profile_values_are_typed_and_preserve_full_range() {
        let store = Memory::default();
        let mut document = ProfileDocument::decode(None).expect("empty profile");
        assert_eq!(decode_int(None).expect("zero"), 0);
        for value in [i64::MIN, -1, 0, 1, i64::MAX] {
            document
                .insert(
                    "alice/progress",
                    scalar_record(&Value::Int(value)).expect("integer record"),
                )
                .expect("insert integer");
            store
                .write(DOCUMENT_KEY, &document.encode().expect("BHSON document"))
                .expect("write integer");
            let reopened = store.clone();
            let mut decoded =
                ProfileDocument::decode(reopened.read(DOCUMENT_KEY).expect("reopen").as_deref())
                    .expect("decode document");
            let payload = decoded.entries.remove("alice/progress");
            assert_eq!(decode_int(payload.clone()).expect("integer"), value);
            assert!(decode_bool(payload).is_err(), "an integer is not a boolean");
        }
        for value in [
            Value::Bool(true),
            Value::String("42".into()),
            Value::Number(42.0),
            Value::UInt(42),
            Value::Duration(hiraku_script::ScriptDuration::from_nanos(42)),
            Value::Unit,
        ] {
            assert!(decode_int(Some(scalar_record(&value).expect("record"))).is_err());
        }
    }
    #[test]
    fn mixed_profile_records_roundtrip_as_one_document() {
        let mut document = ProfileDocument::decode(None).expect("empty profile");
        document
            .insert(
                "alice/flag",
                scalar_record(&Value::Bool(true)).expect("flag record"),
            )
            .expect("flag");
        document
            .insert(
                "alice/count",
                scalar_record(&Value::Int(42)).expect("counter record"),
            )
            .expect("counter");
        let symbols = hiraku_script::symbol::SymbolManifest::default();
        let durations = [i64::MIN, -1, 0, 1, i64::MAX].map(|nanos| {
            Value::Duration(hiraku_script::ScriptDuration::from_nanos(nanos))
        });
        let object = Value::Map([
            ("name".into(), Value::String("bob".into())),
            ("durations".into(), Value::List(durations.to_vec())),
        ].into());
        let payload =
            hiraku_script::persistence::to_value(&object, &symbols).expect("object payload");
        document
            .insert("bob/data", payload.clone())
            .expect("object");
        assert!(
            !document
                .insert("bob/data", payload)
                .expect("identical update")
        );
        assert!(document.insert(" ", HsonValue::Null).is_err());
        let bytes = document.encode().expect("one file");
        assert!(bytes.starts_with(hiraku_script::bhson::MAGIC));
        let reopened = ProfileDocument::decode(Some(&bytes)).expect("reopen");
        assert_eq!(reopened.entries.len(), 3);
        assert_eq!(
            decode_int(Some(reopened.entries["alice/count"].clone())).expect("counter"),
            42
        );
        assert_eq!(
            hiraku_script::persistence::from_value(reopened.entries["bob/data"].clone(), &symbols)
                .expect("object"),
            object
        );
        for value in durations {
            let payload = scalar_record(&value).expect("portable duration");
            let bytes = hiraku_script::bhson::to_vec(&payload).expect("duration BHSON");
            let payload: HsonValue = hiraku_script::bhson::from_slice(&bytes).expect("duration BHSON decode");
            assert_eq!(hiraku_script::persistence::from_value(payload.clone(), &symbols).unwrap(), value);
            assert!(decode_int(Some(payload.clone())).is_err());
            assert!(decode_bool(Some(payload)).is_err());
        }
        assert!(ProfileDocument::decode(Some(b"bad profile")).is_err());
        assert!(ProfileDocument::decode(Some(b".{ version: 1, entries: .{} }")).is_err());
        assert!(ProfileDocument::decode(Some(b"true")).is_err());
        assert!(ProfileDocument::decode(Some(b"int:42")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn cached_record_is_wait_free_during_concurrent_reads_and_cow_writes() {
        const CHILD: &str = "HIRAKU_PROFILE_WAIT_FREE_CHILD";
        let name = "storage::profile::tests::cached_record_is_wait_free_during_concurrent_reads_and_cow_writes";
        if std::env::var(CHILD).ok().as_deref() != Some(name) {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--nocapture", "--test-threads=1"])
                .env(CHILD, name)
                .status()
                .unwrap();
            assert!(status.success(), "isolated wait-free profile cache test failed");
            return;
        }

        let root = std::env::temp_dir().join(format!(
            "hiraku-profile-waitfree-{}",
            uuid::Uuid::new_v4()
        ));
        let store = PlatformStorage::new(&root, "waitfree.profile", "bhson");
        with_document(store.clone(), |doc, store, stamp| {
            write_cached(doc, store, stamp, "counter", scalar_record(&Value::Int(1))?)
        })
        .unwrap();

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(5));
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut handles = Vec::new();

        // Three UI probe threads calling `cached_record` tightly: must NEVER see `None`.
        for _ in 0..3 {
            let store = store.clone();
            let barrier = barrier.clone();
            let done = done.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                let mut probes = 0usize;
                while !done.load(std::sync::atomic::Ordering::Acquire) || probes < 1_000 {
                    let hit = cached_record(&store, "counter")
                        .expect("cached_record must never miss with WouldBlock during concurrent COW writes");
                    let val = decode_int(hit.expect("valid profile document")).expect("int counter");
                    assert!(val >= 1, "unexpected counter value {val}");
                    probes += 1;
                }
            }));
        }

        // Concurrent blocking reader thread.
        {
            let store = store.clone();
            let barrier = barrier.clone();
            let done = done.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                while !done.load(std::sync::atomic::Ordering::Acquire) {
                    let val = with_document(store.clone(), |doc, _, _| {
                        decode_int(doc.entries.get("counter").cloned())
                    })
                    .unwrap();
                    assert!(val >= 1);
                }
            }));
        }

        // Serialized COW writer thread updating the document 200 times.
        barrier.wait();
        for i in 2..=201 {
            with_document(store.clone(), |doc, store, stamp| {
                write_cached(doc, store, stamp, "counter", scalar_record(&Value::Int(i))?)
            })
            .unwrap();
        }
        done.store(true, std::sync::atomic::Ordering::Release);

        for handle in handles {
            handle.join().expect("profile concurrency thread panicked");
        }

        let final_val = decode_int(
            cached_record(&store, "counter")
                .expect("warm after writes")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(final_val, 201);

        clear_cache();
        assert!(cached_record(&store, "counter").is_none());

        let _ = futures_lite::future::block_on(store.wait_for_durability());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn fast_forward_burst_coalesces_reading_progress_and_profile_writes_and_flushes_durably() {
        const CHILD: &str = "HIRAKU_PROFILE_COALESCE_BURST_CHILD";
        let test_name = format!(
            "{}::fast_forward_burst_coalesces_reading_progress_and_profile_writes_and_flushes_durably",
            module_path!().split_once("::").unwrap().1
        );
        if std::env::var(CHILD).ok().as_deref() != Some(test_name.as_str()) {
            let root = std::env::temp_dir()
                .join(format!("hiraku-profile-burst-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &test_name, "--nocapture", "--test-threads=1"])
                .current_dir(&root)
                .env(CHILD, &test_name)
                .status()
                .unwrap();
            let _ = std::fs::remove_dir_all(&root);
            assert!(status.success(), "coalesced burst subprocess failed");
            return;
        }

        use bevy::prelude::*;
        use std::time::Duration;

        crate::storage::runtime::initialize_runtime_storage_for_namespace("burst-test");
        warm().expect("warm profile cache");
        assert!(crate::storage::storage_ready());

        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<crate::scene::DialogueState>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, crate::storage::runtime::poll_runtime_storage);

        // Hold Ctrl fast-forward and burst 200 unread lines + 100 unique profile writes
        // + 50 duplicate no-op profile writes across multiple frames.
        app.world_mut()
            .resource_mut::<crate::scene::DialogueState>()
            .fast_forward_held = true;
        let flushes_before = disk_flush_count_for_test();
        let symbols = SymbolManifest::default();

        for i in 1..=200_u32 {
            let was_read = mark_reading_progress_deferred("b101", i).expect("deferred read");
            assert!(!was_read);
        }
        for i in 0..100_u32 {
            let key = format!("atri/source/cg_{i:03}");
            try_write_object_cached(&key, &Value::Bool(true), &symbols)
                .expect("warm RAM fast-path must not return WouldBlock");
        }
        let seq_after_unique = mutation_seq();
        for i in 0..50_u32 {
            let key = format!("atri/source/cg_{i:03}");
            try_write_object_cached(&key, &Value::Bool(true), &symbols)
                .expect("no-op repeat must return Ok immediately");
        }
        assert_eq!(
            mutation_seq(),
            seq_after_unique,
            "no-op profile.write must not bump mutation_seq"
        );

        // Advance >1s while Ctrl fast-forward is still held: debounce must stay paused.
        for _ in 0..5 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_millis(250));
            app.update();
            assert!(crate::storage::storage_ready());
        }
        assert_eq!(
            disk_flush_count_for_test(),
            flushes_before,
            "300 mutations during held Ctrl fast-forward must trigger 0 intermediate sync_all flushes"
        );
        assert!(is_dirty());

        // Release Ctrl fast-forward: next poll flushes all 300 mutations in 1 coalesced write.
        app.world_mut()
            .resource_mut::<crate::scene::DialogueState>()
            .fast_forward_held = false;
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(16));
        app.update();

        assert_eq!(
            disk_flush_count_for_test(),
            flushes_before + 1,
            "releasing Ctrl fast-forward must flush all 300 mutations in exactly 1 coalesced write"
        );
        assert!(!is_dirty());
        assert!(
            crate::storage::storage_ready(),
            "background profile flush must not freeze live storage_ready()"
        );

        futures_lite::future::block_on(hiraku_storage::wait_for_durability())
            .expect("coalesced profile flush durable");

        // Clear RAM cache and reload strictly from disk to prove 100% durability.
        clear_cache();
        for i in 1..=200_u32 {
            assert!(
                reading_progress("b101", i, false).expect("read bit from disk"),
                "reading progress line #{i} must survive disk reload"
            );
        }
        for i in 0..100_u32 {
            let key = format!("atri/source/cg_{i:03}");
            assert_eq!(
                read_object(&key, &symbols).expect("read cg key from disk"),
                Some(Value::Bool(true)),
                "profile key `{key}` must survive disk reload"
            );
        }

        // Verify no-op write on clean cache leaves dirty == false and flushes == 0.
        let flushes_clean = disk_flush_count_for_test();
        try_write_object_cached("atri/source/cg_000", &Value::Bool(true), &symbols)
            .expect("no-op write");
        assert!(!is_dirty());
        assert_eq!(disk_flush_count_for_test(), flushes_clean);

        // Verify debounce flush after 350ms when not fast-forwarding.
        try_write_object_cached("debounced_key", &Value::Int(77), &symbols)
            .expect("debounced RAM write");
        assert!(is_dirty());
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(100));
        app.update();
        assert!(is_dirty(), "first frame observes new mutation_seq and starts debounce");
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(400));
        app.update();
        assert!(!is_dirty(), "debounce window >=350ms must flush dirty profile");
        assert_eq!(disk_flush_count_for_test(), flushes_clean + 1);
        futures_lite::future::block_on(hiraku_storage::wait_for_durability())
            .expect("debounced write durable");
        clear_cache();
        assert_eq!(
            read_object("debounced_key", &symbols).unwrap(),
            Some(Value::Int(77))
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn deferred_read_progress_updates_overlay_without_bumping_ui_revision_and_persists_on_flush() {
        const CHILD: &str = "HIRAKU_PROFILE_READ_OVERLAY_CHILD";
        let test_name = format!(
            "{}::deferred_read_progress_updates_overlay_without_bumping_ui_revision_and_persists_on_flush",
            module_path!().split_once("::").unwrap().1
        );
        if std::env::var(CHILD).ok().as_deref() != Some(test_name.as_str()) {
            let root = std::env::temp_dir()
                .join(format!("hiraku-profile-overlay-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &test_name, "--nocapture", "--test-threads=1"])
                .current_dir(&root)
                .env(CHILD, &test_name)
                .status()
                .unwrap();
            let _ = std::fs::remove_dir_all(&root);
            assert!(status.success(), "deferred read overlay subprocess failed");
            return;
        }

        crate::storage::runtime::initialize_runtime_storage_for_namespace("read-overlay-test");
        warm().expect("warm profile cache");
        let symbols = SymbolManifest::default();

        // Seed an unrelated user profile entry and flush so baseline cache is clean.
        try_write_object_cached("gallery/cg_01", &Value::Bool(true), &symbols).unwrap();
        flush().unwrap();
        futures_lite::future::block_on(hiraku_storage::wait_for_durability()).unwrap();

        let rev_before = revision();
        let seq_before = mutation_seq();
        let doc_ptr_before = find_live_entry(&backend())
            .and_then(|e| e.document.as_ref().ok().cloned())
            .expect("warm document");

        // Mark 150 unread lines across multiple 64-bit chunks.
        for i in 1..=150_u32 {
            assert!(!mark_reading_progress_deferred("scn004", i).unwrap());
        }
        // Repeat calls return `true` immediately without mutating anything.
        assert!(mark_reading_progress_deferred("scn004", 1).unwrap());
        assert!(mark_reading_progress_deferred("scn004", 150).unwrap());

        // 1. UI-visible `revision()` MUST NOT change for internal `hiraku/read/*` bits!
        assert_eq!(
            revision(),
            rev_before,
            "deferred read progress must not bump UI-visible profile revision"
        );
        // 2. Underlying `Arc<ProfileDocument>` MUST NOT have been cloned/replaced!
        let doc_ptr_after = find_live_entry(&backend())
            .and_then(|e| e.document.as_ref().ok().cloned())
            .expect("warm document");
        assert!(
            std::sync::Arc::ptr_eq(&doc_ptr_before, &doc_ptr_after),
            "deferred read progress must not clone ProfileDocument"
        );
        // 3. `is_dirty()` and `mutation_seq()` still track the pending flush.
        assert!(is_dirty());
        assert!(mutation_seq() > seq_before);

        // 4. All read queries (`reading_progress`, `cached_record`, `read_object`) see
        //    the exact up-to-date bits immediately BEFORE flushing to disk!
        for i in 1..=150_u32 {
            assert!(reading_progress("scn004", i, false).unwrap());
        }
        assert!(!reading_progress("scn004", 151, false).unwrap());
        let expected_chunk_0 = !0_i64; // all 64 bits set for lines 1..=64
        let store = backend();
        let cached_chunk_0 = cached_record(&store, "hiraku/read/scn004/0")
            .expect("warm cached_record")
            .expect("valid entry");
        assert_eq!(decode_int(cached_chunk_0).unwrap(), expected_chunk_0);
        assert_eq!(
            read_object("hiraku/read/scn004/0", &symbols).unwrap(),
            Some(Value::Int(expected_chunk_0))
        );

        // 5. Explicit user profile write DOES bump `revision()` and preserves overlay bits!
        try_write_object_cached("gallery/cg_02", &Value::Bool(true), &symbols).unwrap();
        assert_ne!(
            revision(),
            rev_before,
            "user-visible profile writes must still bump profile revision"
        );
        // Add one more deferred line AFTER the user write, then flush.
        assert!(!mark_reading_progress_deferred("scn004", 151).unwrap());
        flush().unwrap();
        futures_lite::future::block_on(hiraku_storage::wait_for_durability()).unwrap();

        // 6. Reload strictly from disk and verify 100% of read bits and user keys survived.
        clear_cache();
        for i in 1..=151_u32 {
            assert!(
                reading_progress("scn004", i, false).unwrap(),
                "line {i} must persist accurately on flush"
            );
        }
        assert!(!reading_progress("scn004", 152, false).unwrap());
        assert_eq!(
            read_object("gallery/cg_01", &symbols).unwrap(),
            Some(Value::Bool(true))
        );
        assert_eq!(
            read_object("gallery/cg_02", &symbols).unwrap(),
            Some(Value::Bool(true))
        );
    }
}
