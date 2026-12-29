//! Platform-independent byte storage for Hiraku runtime state.
//!
//! Serialization belongs to callers. This crate only maps validated logical
//! keys to durable bytes using the platform's appropriate backend.

use thiserror::Error;

/// Default admission limit for one stored byte record.
pub const MAX_READ_BYTES: usize = 256 * 1024 * 1024;

pub(crate) fn check_read_length(length: u64, max_bytes: usize) -> Result<(), StorageError> {
    if u128::from(length) > max_bytes as u128 {
        return Err(StorageError::BudgetExceeded { actual_bytes: length, max_bytes });
    }
    Ok(())
}

mod platform;
mod durability;
mod activity;

pub use platform::AsyncPlatformStorage;
pub use platform::BufferedStorage;
pub use activity::{RuntimeActivity, begin_runtime_activity, wait_for_durability};

pub fn initialize_runtime(project: &str, stores: Vec<BufferedStorage>) {
    activity::reset();
    platform::initialize_runtime(project, stores);
}

pub fn runtime_status() -> RuntimeStorageStatus {
    match platform::runtime_status() {
        RuntimeStorageStatus::Ready if activity::pending() => RuntimeStorageStatus::Writing,
        status => status,
    }
}

/// Like [`runtime_status`], except queued writes on stores configured with
/// [`BufferedStorage::with_background_writes`] do not hold live gameplay in
/// `Writing`. Initialization, failures, non-background stores, and active
/// [`RuntimeActivity`] leases continue to gate readiness identically.
pub fn live_runtime_status() -> RuntimeStorageStatus {
    match platform::live_runtime_status() {
        RuntimeStorageStatus::Ready if activity::pending() => RuntimeStorageStatus::Writing,
        status => status,
    }
}

struct PreDurabilityFlush(std::sync::Arc<dyn Fn() -> Result<(), StorageError> + Send + Sync>);

static PRE_DURABILITY_FLUSH: arc_swap::ArcSwapOption<PreDurabilityFlush> =
    arc_swap::ArcSwapOption::const_empty();

/// Installs a hook invoked before [`wait_for_durability`] snapshots pending
/// queues, allowing coalesced in-memory buffers (such as profile data) to
/// enqueue their final generation before durability barriers wait.
pub fn set_pre_durability_flush(
    flush: Option<std::sync::Arc<dyn Fn() -> Result<(), StorageError> + Send + Sync>>,
) {
    PRE_DURABILITY_FLUSH.store(flush.map(|flush| std::sync::Arc::new(PreDurabilityFlush(flush))));
}

pub(crate) fn run_pre_durability_flush() -> Result<(), StorageError> {
    let flush = PRE_DURABILITY_FLUSH.load().as_ref().map(|hook| hook.0.clone());
    if let Some(flush) = flush {
        flush()?;
    }
    Ok(())
}

struct RuntimeWaker(std::sync::Arc<dyn Fn() + Send + Sync>);

static RUNTIME_WAKER: arc_swap::ArcSwapOption<RuntimeWaker> =
    arc_swap::ArcSwapOption::const_empty();

/// Installs the host's event-loop wake, invoked after asynchronous storage work.
pub fn set_runtime_waker(wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>) {
    RUNTIME_WAKER.store(wake.map(|wake| std::sync::Arc::new(RuntimeWaker(wake))));
    notify_runtime();
}

/// Wakes the host after a background result has been published for consumption.
pub fn notify_runtime() {
    let wake = RUNTIME_WAKER.load().as_ref().map(|waker| waker.0.clone());
    if let Some(wake) = wake {
        wake();
    }
}

/// Reactive hosts install a wake; other embeddings retain frame polling.
pub fn has_runtime_waker() -> bool {
    RUNTIME_WAKER.load().is_some()
}

/// Identity and visible-content revision of one actual backend domain. Revisions
/// advance on accepted writes and uncertain/failed publication, never on reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheStamp {
    pub identity: u64,
    pub revision: u64,
}

pub(crate) fn next_cache_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeStorageStatus {
    Uninitialized,
    Loading,
    Ready,
    Writing,
    Failed(String),
}

/// Acceptance is not durability. The receipt waits for this exact publication,
/// rather than a later transaction or another backend's unrelated failure.
#[derive(Clone, Debug)]
pub struct WriteQueued {
    pub(crate) ticket: platform::WriteTicket,
}

impl WriteQueued {
    pub fn cache_stamp(&self) -> CacheStamp { self.ticket.cache_stamp() }

    pub fn try_result(&self) -> Option<Result<(), StorageError>> { self.ticket.try_result() }

    pub async fn wait(self) -> Result<(), StorageError> { self.ticket.wait().await }
}

/// Immutable generation records followed by a mutable publication/index record.
/// Native publishes the last record atomically; IndexedDB commits all records
/// in one transaction. Earlier records must use fresh, unique generation keys.
#[derive(Clone, Debug)]
pub struct GenerationRecord {
    pub key: String,
    pub extension: String,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct RemovalRecord {
    pub key: String,
    pub extension: String,
}

/// Both platform queues expose these exact changes immediately on acceptance.
/// A rename's two overlay entries belong to one job and one durability ticket.
pub(crate) enum Mutation {
    Publish(Vec<GenerationRecord>),
    Remove(Vec<RemovalRecord>),
    Reclaim(Vec<RemovalRecord>),
    Rename { source: String, destination: GenerationRecord },
}

impl Mutation {
    fn len(&self) -> usize {
        match self {
            Self::Publish(records) => records.len(),
            Self::Remove(records) | Self::Reclaim(records) => records.len(),
            Self::Rename { .. } => 2,
        }
    }

    /// (key, extension, visible bytes); None is a removal.
    pub(crate) fn record(&self, index: usize) -> (&str, &str, Option<&[u8]>) {
        match self {
            Self::Publish(records) => {
                let record = &records[index];
                (&record.key, &record.extension, Some(&record.payload))
            }
            Self::Remove(records) | Self::Reclaim(records) => {
                let record = &records[index];
                (&record.key, &record.extension, None)
            }
            Self::Rename { source, destination } => match index {
                0 => (source, &destination.extension, None),
                1 => (&destination.key, &destination.extension, Some(&destination.payload)),
                _ => unreachable!("rename has two touched keys"),
            },
        }
    }

    pub(crate) fn records(&self) -> impl Iterator<Item = (&str, &str, Option<&[u8]>)> {
        (0..self.len()).map(|index| self.record(index))
    }

    pub(crate) fn validate(&self) -> Result<(), StorageError> {
        match self {
            Self::Publish(records) => validate_generation(records),
            Self::Remove(records) | Self::Reclaim(records) => validate_removal(records),
            Self::Rename { source, destination } => {
                validate_key(source)?;
                if source == &destination.key { return Err(StorageError::InvalidKey); }
                validate_generation(std::slice::from_ref(destination))
            }
        }
    }

    pub(crate) fn queued_bytes(&self) -> Option<usize> {
        match self {
            Self::Publish(records) => records.iter().try_fold(0usize, |sum, r| sum.checked_add(r.payload.len())),
            Self::Rename { destination, .. } => Some(destination.payload.len()),
            Self::Remove(_) | Self::Reclaim(_) => Some(0),
        }
    }
}

pub(crate) fn validate_removal(records: &[RemovalRecord]) -> Result<(), StorageError> {
    if records.is_empty() {
        return Err(StorageError::InvalidKey);
    }
    let mut keys = std::collections::BTreeSet::new();
    for record in records {
        validate_key(&record.key)?;
        if record.extension.is_empty()
            || !record.extension.bytes().all(|c| c.is_ascii_alphanumeric())
            || !keys.insert(&record.key)
        {
            return Err(StorageError::InvalidKey);
        }
    }
    Ok(())
}

pub(crate) fn validate_generation(records: &[GenerationRecord]) -> Result<(), StorageError> {
    if records.is_empty() {
        return Err(StorageError::InvalidKey);
    }
    let mut keys = std::collections::BTreeSet::new();
    for record in records {
        validate_key(&record.key)?;
        if record.extension.is_empty()
            || !record.extension.bytes().all(|c| c.is_ascii_alphanumeric())
            || !keys.insert(&record.key)
        {
            return Err(StorageError::InvalidKey);
        }
    }
    Ok(())
}
/// Default durable storage selected for the current platform.
///
/// Native builds use files below the supplied root. WebAssembly builds use
/// browser storage under the supplied namespace; callers use the same API.
pub use platform::PlatformStorage;

/// Awaitable durable byte storage. A successful write/remove means the backend
/// transaction has completed, not merely that a request was enqueued.
/// Futures need not be Send: browser objects belong to their JavaScript thread.
#[allow(async_fn_in_trait)]
pub trait AsyncByteStorage {
    async fn read(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        self.read_with_limit(key, MAX_READ_BYTES).await
    }
    /// Checks the record length before copying or allocating its bytes.
    async fn read_with_limit(
        &self,
        key: &str,
        max_bytes: usize,
    ) -> Result<Option<Vec<u8>>, StorageError>;
    async fn write(&self, key: &str, payload: &[u8]) -> Result<(), StorageError>;
    async fn remove(&self, key: &str) -> Result<(), StorageError>;
    async fn contains(&self, key: &str) -> Result<bool, StorageError> {
        Ok(self.read(key).await?.is_some())
    }
}

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("storage key can only contain letters, digits, '-' or '_'")]
    InvalidKey,
    #[error("failed to access file storage: {0}")]
    Io(#[from] std::io::Error),
    #[error("browser storage failed: {0}")]
    Browser(String),
    #[error("stored payload is corrupt: {0}")]
    Corrupt(String),
    #[error("stored payload size {actual_bytes} exceeds byte budget {max_bytes}")]
    BudgetExceeded { actual_bytes: u64, max_bytes: usize },
}

/// Durable storage of opaque byte payloads.
pub trait ByteStorage: Send + Sync {
    /// Test whether a key exists without decoding its payload.
    fn contains(&self, key: &str) -> Result<bool, StorageError> {
        Ok(self.read(key)?.is_some())
    }
    fn read(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        self.read_with_limit(key, MAX_READ_BYTES)
    }
    /// Checks the record length before copying or allocating its bytes.
    fn read_with_limit(&self, key: &str, max_bytes: usize) -> Result<Option<Vec<u8>>, StorageError>;
    fn write(&self, key: &str, payload: &[u8]) -> Result<(), StorageError>;
    fn remove(&self, key: &str) -> Result<(), StorageError>;
}

pub fn validate_key(key: &str) -> Result<&str, StorageError> {
    if !key.is_empty()
        && key
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
    {
        Ok(key)
    } else {
        Err(StorageError::InvalidKey)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_keys_that_could_escape_native_storage() {
        assert!(validate_key("quick-save_1").is_ok());
        assert!(validate_key("../save").is_err());
        assert!(validate_key("").is_err());
    }
}
