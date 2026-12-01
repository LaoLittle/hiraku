use super::{native::PlatformStorage, native_queue::{self, Backend}};
use crate::{ByteStorage, Mutation, RuntimeStorageStatus, StorageError, WriteQueued};
use std::{path::PathBuf, sync::{Arc, LazyLock, Mutex}};

#[derive(Clone, Debug)]
pub struct BufferedStorage {
    store: PlatformStorage,
    backend: Arc<Backend>,
}

impl BufferedStorage {
    pub fn cache_stamp(&self) -> crate::CacheStamp { self.store.cache_stamp() }
    pub fn invalidate_cache(&self) { self.store.invalidate_cache(); }
    pub fn check_available(&self) -> Result<(), StorageError> { self.backend.check_available() }

    /// Removes in caller order; place a publication record before its payloads.
    pub fn enqueue_remove(&self, records: Vec<crate::RemovalRecord>) -> Result<WriteQueued, StorageError> {
        self.backend.submit(&self.store, Mutation::Remove(records))
    }

    /// Reclaims unreachable generations without turning cleanup failure into a
    /// failure of an already committed publication.
    pub fn enqueue_reclaim(&self, records: Vec<crate::RemovalRecord>) -> Result<WriteQueued, StorageError> {
        self.backend.submit(&self.store, Mutation::Reclaim(records))
    }

    pub fn enqueue_generation(&self, records: Vec<crate::GenerationRecord>) -> Result<WriteQueued, StorageError> {
        self.backend.submit(&self.store, Mutation::Publish(records))
    }

    /// Move a validated publication head without copying its immutable generation.
    /// `destination.payload` must be the bytes read from `source`.
    pub fn enqueue_rename(&self, source: String, destination: crate::GenerationRecord) -> Result<WriteQueued, StorageError> {
        self.backend.submit(&self.store, Mutation::Rename { source, destination })
    }

    pub fn new(root: impl Into<PathBuf>, namespace: impl Into<String>, extension: impl Into<String>) -> Self {
        let store = PlatformStorage::new(root, namespace, extension);
        let backend = native_queue::backend(&store);
        Self { store, backend }
    }

    pub fn read(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        self.read_with_limit(key, crate::MAX_READ_BYTES)
    }

    pub fn read_with_limit(&self, key: &str, max_bytes: usize) -> Result<Option<Vec<u8>>, StorageError> {
        crate::validate_key(key)?;
        match self.backend.read(&self.store, key, max_bytes)? {
            Some(visible) => Ok(visible),
            None => self.store.read_with_limit(key, max_bytes),
        }
    }

    pub fn contains(&self, key: &str) -> Result<bool, StorageError> {
        crate::validate_key(key)?;
        match self.backend.contains(&self.store, key)? {
            Some(visible) => Ok(visible),
            None => self.store.contains(key),
        }
    }

    pub fn enqueue_write(&self, key: &str, payload: &[u8]) -> Result<WriteQueued, StorageError> {
        crate::validate_key(key)?;
        self.enqueue_generation(vec![crate::GenerationRecord {
            key: key.into(), extension: self.store.extension().into(), payload: payload.to_vec(),
        }])
    }

    pub fn durability_barrier(&self) -> Result<WriteQueued, StorageError> {
        self.check_available()?;
        Ok(WriteQueued { ticket: self.backend.checkpoint() })
    }

    pub async fn wait_for_durability(&self) -> Result<(), StorageError> {
        self.durability_barrier()?.wait().await
    }
}

static RUNTIME: LazyLock<Mutex<Vec<Arc<Backend>>>> = LazyLock::new(Default::default);

pub fn initialize_runtime(_project: &str, stores: Vec<BufferedStorage>) {
    let mut backends = Vec::<Arc<Backend>>::new();
    for store in stores {
        if !backends.iter().any(|backend| Arc::ptr_eq(backend, &store.backend)) {
            store.backend.reset();
            backends.push(store.backend);
        }
    }
    *RUNTIME.lock().unwrap_or_else(|error| error.into_inner()) = backends;
    crate::notify_runtime();
}

pub fn runtime_status() -> RuntimeStorageStatus {
    let backends = RUNTIME.lock().unwrap_or_else(|error| error.into_inner());
    let mut status = RuntimeStorageStatus::Ready;
    for backend in backends.iter() {
        match backend.status() {
            RuntimeStorageStatus::Failed(error) => return RuntimeStorageStatus::Failed(error),
            RuntimeStorageStatus::Writing => status = RuntimeStorageStatus::Writing,
            _ => {}
        }
    }
    status
}

pub async fn wait_for_durability() -> Result<(), StorageError> {
    let tickets: Vec<_> = RUNTIME.lock().unwrap_or_else(|error| error.into_inner())
        .iter().map(Backend::checkpoint).collect();
    let mut failure = None;
    for ticket in tickets {
        if let Err(error) = ticket.wait().await
            && failure.is_none()
        {
            failure = Some(error);
        }
    }
    failure.map_or(Ok(()), Err)
}
