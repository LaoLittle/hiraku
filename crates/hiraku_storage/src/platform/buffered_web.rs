//! Thread-affine browser cache and ordered IndexedDB publication.
use super::indexed_db::AsyncPlatformStorage;
use crate::{CacheStamp, GenerationRecord, Mutation as Operation, RemovalRecord, RuntimeStorageStatus, StorageError, WriteQueued, validate_key};
use std::{cell::RefCell, collections::{BTreeMap, VecDeque}, path::PathBuf, rc::Rc, sync::Arc, task::{Poll, Waker}};

const MAX_PENDING_JOBS: usize = 256;
const MAX_PENDING_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct BufferedStorage {
    namespace: Arc<str>,
    background_writes: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct WriteTicket {
    namespace: Arc<str>,
    epoch: u64,
    marker: Arc<crate::durability::Epoch>,
    sequence: u64,
    stamp: CacheStamp,
}

struct Job { namespace: Arc<str>, epoch: u64, sequence: u64, bytes: usize, operation: Operation }
struct Overlay { job: Rc<Job>, record: usize }
enum CachedBytes { Loaded(Vec<u8>), Published { job: Rc<Job>, record: usize } }
impl CachedBytes {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Loaded(bytes) => bytes,
            Self::Published { job, record } => job.operation.record(*record).2
                .expect("published bytes only reference publication records"),
        }
    }
}

struct Domain {
    identity: u64,
    marker: Arc<crate::durability::Epoch>,
    revision: u64,
    accepted: u64,
    durable: u64,
    pending: usize,
    bytes: usize,
    background_writes: bool,
    failure: Option<String>,
    cache: BTreeMap<String, CachedBytes>,
    visible: BTreeMap<String, Overlay>,
}
impl Domain {
    fn new() -> Self {
        Self { identity: crate::next_cache_revision(), revision: crate::next_cache_revision(),
            marker: Arc::default(),
            accepted: 0, durable: 0, pending: 0, bytes: 0, background_writes: false, failure: None,
            cache: BTreeMap::new(), visible: BTreeMap::new() }
    }
    fn stamp(&self) -> CacheStamp { CacheStamp { identity: self.identity, revision: self.revision } }
    fn read(&self, key: &str) -> Option<&[u8]> {
        if let Some(entry) = self.visible.get(key) {
            return entry.job.operation.record(entry.record).2;
        }
        self.cache.get(key).map(CachedBytes::bytes)
    }
}

struct State {
    status: RuntimeStorageStatus,
    project: Arc<str>,
    domains: BTreeMap<Arc<str>, Domain>,
    jobs: VecDeque<Rc<Job>>,
    epoch: u64,
    flushing: bool,
    waiters: Vec<Waker>,
}
thread_local! {
    static STATE: RefCell<State> = RefCell::new(State {
        status: RuntimeStorageStatus::Uninitialized, project: Arc::from(""),
        domains: BTreeMap::new(), jobs: VecDeque::new(), epoch: 0, flushing: false, waiters: Vec::new(),
    });
}
fn backend(project: &str, namespace: &str) -> AsyncPlatformStorage {
    AsyncPlatformStorage::new("", format!("{project}.{namespace}"), "")
}
fn failure(message: impl Into<String>) -> StorageError { StorageError::Browser(message.into()) }
fn available(state: &State, namespace: &str) -> Result<(), StorageError> {
    match &state.status {
        RuntimeStorageStatus::Ready => {},
        RuntimeStorageStatus::Failed(error) => return Err(failure(error)),
        _ => return Err(failure("storage cache has not initialized")),
    }
    let domain = state.domains.get(namespace).ok_or_else(|| failure("unknown storage domain"))?;
    match &domain.failure { Some(error) => Err(failure(error)), None => Ok(()) }
}
fn changed() {
    let waiters = STATE.with(|state| std::mem::take(&mut state.borrow_mut().waiters));
    for waiter in waiters { waiter.wake(); }
    crate::notify_runtime();
}

impl BufferedStorage {
    pub fn cache_stamp(&self) -> CacheStamp {
        STATE.with(|state| state.borrow_mut().domains.entry(self.namespace.clone()).or_insert_with(Domain::new).stamp())
    }
    pub fn invalidate_cache(&self) {
        STATE.with(|state| state.borrow_mut().domains.entry(self.namespace.clone()).or_insert_with(Domain::new).revision = crate::next_cache_revision());
    }
    pub fn check_available(&self) -> Result<(), StorageError> {
        STATE.with(|state| available(&state.borrow(), &self.namespace))
    }
    pub fn with_background_writes(mut self) -> Self {
        self.background_writes = true;
        self
    }
    pub fn new(root: impl Into<PathBuf>, namespace: impl Into<String>, extension: impl Into<String>) -> Self {
        let _ = (root.into(), extension.into());
        Self { namespace: Arc::from(namespace.into()), background_writes: false }
    }
    pub fn read(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        self.read_with_limit(key, crate::MAX_READ_BYTES)
    }
    pub fn read_with_limit(&self, key: &str, max_bytes: usize) -> Result<Option<Vec<u8>>, StorageError> {
        validate_key(key)?;
        STATE.with(|state| {
            let state = state.borrow();
            available(&state, &self.namespace)?;
            state.domains[self.namespace.as_ref()].read(key).map(|bytes| {
                crate::check_read_length(bytes.len() as u64, max_bytes)?;
                Ok(bytes.to_vec())
            }).transpose()
        })
    }
    pub fn contains(&self, key: &str) -> Result<bool, StorageError> {
        validate_key(key)?;
        STATE.with(|state| {
            let state = state.borrow();
            available(&state, &self.namespace)?;
            Ok(state.domains[self.namespace.as_ref()].read(key).is_some())
        })
    }
    pub fn enqueue_write(&self, key: &str, payload: &[u8]) -> Result<WriteQueued, StorageError> {
        self.enqueue_generation(vec![GenerationRecord { key: key.into(), extension: "bin".into(), payload: payload.to_vec() }])
    }
    pub fn enqueue_generation(&self, records: Vec<GenerationRecord>) -> Result<WriteQueued, StorageError> {
        self.submit(Operation::Publish(records))
    }
    pub fn enqueue_remove(&self, records: Vec<RemovalRecord>) -> Result<WriteQueued, StorageError> {
        self.submit(Operation::Remove(records))
    }
    pub fn enqueue_reclaim(&self, records: Vec<RemovalRecord>) -> Result<WriteQueued, StorageError> {
        self.submit(Operation::Reclaim(records))
    }
    /// Move the publication head and retire the source in the same transaction.
    pub fn enqueue_rename(&self, source: String, destination: GenerationRecord) -> Result<WriteQueued, StorageError> {
        self.submit(Operation::Rename { source, destination })
    }
    fn submit(&self, operation: Operation) -> Result<WriteQueued, StorageError> {
        operation.validate()?;
        let bytes = operation.queued_bytes().ok_or_else(|| failure("storage queue byte budget exceeded"))?;
        let (ticket, start) = STATE.with(|state| {
            let mut state = state.borrow_mut();
            available(&state, &self.namespace)?;
            let epoch = state.epoch;
            let domain = state.domains.get_mut(self.namespace.as_ref()).unwrap();
            if domain.pending >= MAX_PENDING_JOBS || bytes > MAX_PENDING_BYTES.saturating_sub(domain.bytes) {
                return Err(failure("storage queue budget exceeded"));
            }
            if let Operation::Publish(records) = &operation {
                if records[..records.len() - 1].iter().any(|record| domain.read(&record.key).is_some()) {
                    return Err(failure("generation already exists"));
                }
            }
            if let Operation::Rename { source, destination } = &operation
                && domain.read(source) != Some(destination.payload.as_slice())
            {
                return Err(failure("source changed before rename"));
            }
            let sequence = domain.accepted.checked_add(1).ok_or_else(|| failure("storage write identities exhausted"))?;
            let job = Rc::new(Job { namespace: self.namespace.clone(), epoch, sequence, bytes, operation });
            for (record, (key, _, _)) in job.operation.records().enumerate() {
                domain.visible.insert(key.into(), Overlay { job: job.clone(), record });
            }
            domain.accepted = sequence;
            domain.pending += 1;
            domain.bytes += bytes;
            domain.revision = crate::next_cache_revision();
            let ticket = WriteTicket { namespace: self.namespace.clone(), epoch, marker: domain.marker.clone(), sequence, stamp: domain.stamp() };
            state.jobs.push_back(job);
            let start = !state.flushing;
            state.flushing = true;
            Ok((ticket, start))
        })?;
        if start { wasm_bindgen_futures::spawn_local(flush(ticket.epoch)); }
        changed();
        Ok(WriteQueued { ticket })
    }
    pub fn durability_barrier(&self) -> Result<WriteQueued, StorageError> {
        let ticket = STATE.with(|state| {
            let state = state.borrow();
            available(&state, &self.namespace)?;
            let domain = &state.domains[self.namespace.as_ref()];
            Ok::<_, StorageError>(WriteTicket { namespace: self.namespace.clone(), epoch: state.epoch, marker: domain.marker.clone(), sequence: domain.accepted, stamp: domain.stamp() })
        })?;
        Ok(WriteQueued { ticket })
    }
    pub async fn wait_for_durability(&self) -> Result<(), StorageError> {
        self.durability_barrier()?.wait().await
    }
}

impl WriteTicket {
    pub(crate) fn cache_stamp(&self) -> CacheStamp { self.stamp }
    fn result(&self, state: &State) -> Option<Result<(), StorageError>> {
        if let Some(result) = self.marker.result(self.sequence) { return Some(result.map_err(failure)); }
        if state.epoch != self.epoch { return Some(Err(failure("storage session reset before durability"))); }
        if let RuntimeStorageStatus::Failed(error) = &state.status { return Some(Err(failure(error))); }
        let Some(domain) = state.domains.get(self.namespace.as_ref()) else { return Some(Err(failure("unknown storage domain"))); };
        if domain.durable >= self.sequence { return Some(Ok(())); }
        domain.failure.as_ref().map(|error| Err(failure(error)))
    }
    pub(crate) fn try_result(&self) -> Option<Result<(), StorageError>> {
        STATE.with(|state| self.result(&state.borrow()))
    }
    pub(crate) async fn wait(self) -> Result<(), StorageError> {
        std::future::poll_fn(|context| STATE.with(|state| {
            let mut state = state.borrow_mut();
            if let Some(result) = self.result(&state) { return Poll::Ready(result); }
            if !state.waiters.iter().any(|waker| waker.will_wake(context.waker())) { state.waiters.push(context.waker().clone()); }
            Poll::Pending
        })).await
    }
}

pub fn initialize_runtime(project: &str, stores: Vec<BufferedStorage>) {
    let project: Arc<str> = Arc::from(project);
    let epoch = crate::next_cache_revision();
    let mut domains = BTreeMap::<Arc<str>, Domain>::new();
    let mut namespaces = Vec::new();
    for store in stores {
        if let Some(existing) = domains.get_mut(store.namespace.as_ref()) {
            existing.background_writes &= store.background_writes;
        } else {
            let mut domain = Domain::new();
            domain.background_writes = store.background_writes;
            namespaces.push(store.namespace.clone());
            domains.insert(store.namespace, domain);
        }
    }
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        let waiters = std::mem::take(&mut state.waiters);
        for domain in state.domains.values() {
            domain.marker.retire(domain.durable, domain.failure.as_deref().unwrap_or("storage session reset before durability"));
        }
        *state = State { status: RuntimeStorageStatus::Loading, project: project.clone(),
            domains,
            jobs: VecDeque::new(), epoch, flushing: false, waiters };
    });
    changed();
    wasm_bindgen_futures::spawn_local(async move {
        let result = async {
            let mut caches = BTreeMap::new();
            for namespace in namespaces {
                let data = backend(&project, &namespace).initialize_legacy(&namespace).await?;
                caches.insert(namespace, data);
            }
            Ok::<_, StorageError>(caches)
        }.await;
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            if state.epoch != epoch { return; }
            match result {
                Ok(caches) => {
                    for (namespace, cache) in caches {
                        let domain = state.domains.get_mut(namespace.as_ref()).unwrap();
                        domain.cache = cache.into_iter().map(|(key, bytes)| (key, CachedBytes::Loaded(bytes))).collect();
                        domain.revision = crate::next_cache_revision();
                    }
                    state.status = RuntimeStorageStatus::Ready;
                }
                Err(error) => {
                    for domain in state.domains.values_mut() { domain.revision = crate::next_cache_revision(); }
                    state.status = RuntimeStorageStatus::Failed(error.to_string());
                }
            }
        });
        changed();
    });
}

async fn flush(epoch: u64) {
    loop {
        let next = STATE.with(|state| {
            let mut state = state.borrow_mut();
            if state.epoch != epoch { return None; }
            let job = state.jobs.pop_front();
            if job.is_none() { state.flushing = false; }
            job.map(|job| {
                let execute = state.domains[job.namespace.as_ref()].failure.is_none();
                (state.project.clone(), job, execute)
            })
        });
        let Some((project, job, execute)) = next else { changed(); return };
        let storage = backend(&project, &job.namespace);
        let result = if execute { match &job.operation {
            Operation::Publish(records) => storage.write_generation(records).await,
            Operation::Remove(records) | Operation::Reclaim(records) => storage.remove_records(records).await,
            Operation::Rename { source, destination } => storage.rename_record(source, destination).await,
        } } else { Err(failure("earlier storage publication failed")) };
        let soft_failure = execute && matches!(job.operation, Operation::Reclaim(_));
        if soft_failure && let Err(error) = &result { log::warn!("retired storage generation cleanup failed: {error}"); }
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            if state.epoch != job.epoch { return; }
            let domain = state.domains.get_mut(job.namespace.as_ref()).unwrap();
            for (key, _, _) in job.operation.records() {
                if domain.visible.get(key).is_some_and(|entry| Rc::ptr_eq(&entry.job, &job)) { domain.visible.remove(key); }
            }
            domain.pending -= 1;
            domain.bytes -= job.bytes;
            if result.is_ok() || soft_failure {
                domain.durable = job.sequence;
                if result.is_ok() {
                    for (record, (key, _, bytes)) in job.operation.records().enumerate() {
                        if bytes.is_some() {
                            domain.cache.insert(key.into(), CachedBytes::Published { job: job.clone(), record });
                        } else {
                            domain.cache.remove(key);
                        }
                    }
                }
            } else if domain.failure.is_none() { domain.failure = Some(result.unwrap_err().to_string()); }
            domain.revision = crate::next_cache_revision();
        });
        changed();
    }
}

pub fn runtime_status() -> RuntimeStorageStatus {
    STATE.with(|state| {
        let state = state.borrow();
        if state.status != RuntimeStorageStatus::Ready { return state.status.clone(); }
        if let Some(error) = state.domains.values().find_map(|domain| domain.failure.as_ref()) { return RuntimeStorageStatus::Failed(error.clone()); }
        if state.flushing { RuntimeStorageStatus::Writing } else { RuntimeStorageStatus::Ready }
    })
}

pub fn live_runtime_status() -> RuntimeStorageStatus {
    STATE.with(|state| {
        let state = state.borrow();
        if state.status != RuntimeStorageStatus::Ready { return state.status.clone(); }
        if let Some(error) = state.domains.values().find_map(|domain| domain.failure.as_ref()) { return RuntimeStorageStatus::Failed(error.clone()); }
        if state.domains.values().any(|domain| !domain.background_writes && domain.pending != 0) {
            RuntimeStorageStatus::Writing
        } else {
            RuntimeStorageStatus::Ready
        }
    })
}

pub async fn wait_for_durability() -> Result<(), StorageError> {
    let tickets = STATE.with(|state| {
        let state = state.borrow();
        if state.status != RuntimeStorageStatus::Ready { return Err(failure("storage cache has not initialized")); }
        Ok(state.domains.iter().map(|(namespace, domain)| WriteTicket {
            namespace: namespace.clone(), epoch: state.epoch, marker: domain.marker.clone(), sequence: domain.accepted, stamp: domain.stamp(),
        }).collect::<Vec<_>>())
    })?;
    let mut first_failure = None;
    for ticket in tickets {
        if let Err(error) = ticket.wait().await
            && first_failure.is_none()
        {
            first_failure = Some(error);
        }
    }
    first_failure.map_or(Ok(()), Err)
}
