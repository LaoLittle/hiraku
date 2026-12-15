use super::native::PlatformStorage;
use crate::{Mutation, RuntimeStorageStatus, StorageError};
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock, Mutex, Weak, mpsc},
    task::{Poll, Waker},
};

const MAX_PENDING_JOBS: usize = 256;
const MAX_PENDING_BYTES: usize = 256 * 1024 * 1024;

type Records = BTreeMap<String, BTreeMap<String, Overlay>>;

#[derive(Default)]
struct State {
    epoch: u64,
    marker: Arc<crate::durability::Epoch>,
    accepted: u64,
    durable: u64,
    pending: usize,
    bytes: usize,
    failure: Option<String>,
    visible: Records,
    waiters: Vec<Waker>,
}

pub(super) struct Backend {
    store: PlatformStorage,
    state: Mutex<State>,
}

impl std::fmt::Debug for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Backend").field("identity", &self.store.cache_stamp().identity).finish()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct WriteTicket {
    backend: Arc<Backend>,
    epoch: u64,
    marker: Arc<crate::durability::Epoch>,
    sequence: u64,
    stamp: crate::CacheStamp,
}

struct Job {
    backend: Arc<Backend>,
    store: PlatformStorage,
    epoch: u64,
    sequence: u64,
    bytes: usize,
    mutation: Mutation,
}

struct Overlay {
    job: Arc<Job>,
    record: usize,
}

fn io(message: impl Into<String>) -> StorageError {
    std::io::Error::other(message.into()).into()
}

fn sender() -> Result<&'static mpsc::Sender<Arc<Job>>, StorageError> {
    static WORKER: LazyLock<Result<mpsc::Sender<Arc<Job>>, String>> = LazyLock::new(|| {
        let (send, receive) = mpsc::channel::<Arc<Job>>();
        std::thread::Builder::new().name("hiraku-storage".into()).spawn(move || {
            for job in receive { job.run(); }
        }).map(|_| send).map_err(|error| error.to_string())
    });
    WORKER.as_ref().map_err(|message| io(message.clone()))
}

pub(super) fn backend(store: &PlatformStorage) -> Arc<Backend> {
    static BACKENDS: LazyLock<Mutex<BTreeMap<u64, Weak<Backend>>>> = LazyLock::new(Default::default);
    let mut backends = BACKENDS.lock().unwrap_or_else(|error| error.into_inner());
    let identity = store.cache_stamp().identity;
    if let Some(backend) = backends.get(&identity).and_then(Weak::upgrade) { return backend; }
    backends.retain(|_, backend| backend.strong_count() != 0);
    let backend = Arc::new(Backend { store: store.clone(), state: Mutex::new(State::default()) });
    backends.insert(identity, Arc::downgrade(&backend));
    backend
}

impl Backend {
    pub(super) fn submit(self: &Arc<Self>, store: &PlatformStorage, mutation: Mutation) -> Result<crate::WriteQueued, StorageError> {
        mutation.validate()?;
        let bytes = mutation.queued_bytes().ok_or_else(|| io("storage queue byte budget exceeded"))?;
        let send = sender()?;
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(error) = &state.failure { return Err(io(error.clone())); }
        if state.pending >= MAX_PENDING_JOBS || bytes > MAX_PENDING_BYTES.saturating_sub(state.bytes) {
            return Err(io("storage queue budget exceeded"));
        }
        let sequence = state.accepted.checked_add(1).ok_or_else(|| io("storage write identities exhausted"))?;
        let job = Arc::new(Job { backend: self.clone(), store: store.clone(), epoch: state.epoch, sequence, bytes, mutation });
        for (record, (key, extension, _)) in job.mutation.records().enumerate() {
            state.visible.entry(key.into()).or_default().insert(extension.into(), Overlay { job: job.clone(), record });
        }
        state.accepted = sequence;
        state.pending += 1;
        state.bytes += bytes;
        // Sending while holding the domain lock preserves caller order, even
        // when multiple threads accept writes to the same canonical directory.
        if send.send(job).is_err() {
            state.visible.clear();
            state.pending = 0;
            state.bytes = 0;
            state.failure = Some("storage worker disconnected".into());
            store.invalidate_cache();
            let waiters = std::mem::take(&mut state.waiters);
            drop(state);
            for waiter in waiters { waiter.wake(); }
            crate::notify_runtime();
            return Err(io("storage worker disconnected"));
        }
        store.invalidate_cache();
        let queued = crate::WriteQueued { ticket: WriteTicket {
            backend: self.clone(), epoch: state.epoch, sequence, stamp: store.cache_stamp(),
            marker: state.marker.clone(),
        } };
        drop(state);
        crate::notify_runtime();
        Ok(queued)
    }

    pub(super) fn read(&self, store: &PlatformStorage, key: &str, max_bytes: usize) -> Result<Option<Option<Vec<u8>>>, StorageError> {
        let entry = {
            let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(error) = &state.failure { return Err(io(error.clone())); }
            state.visible.get(key).and_then(|records| records.get(store.extension()))
                .map(|entry| (entry.job.clone(), entry.record))
        };
        // Pin the accepted version, not the shared queue lock, while copying bytes.
        entry.map(|(job, record)| {
            job.mutation.record(record).2.map(|bytes| {
                crate::check_read_length(bytes.len() as u64, max_bytes)?;
                Ok(bytes.to_vec())
            }).transpose()
        }).transpose()
    }

    pub(super) fn contains(&self, store: &PlatformStorage, key: &str) -> Result<Option<bool>, StorageError> {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(error) = &state.failure { return Err(io(error.clone())); }
        Ok(state.visible.get(key).and_then(|records| records.get(store.extension()))
            .map(|entry| entry.job.mutation.record(entry.record).2.is_some()))
    }

    pub(super) fn checkpoint(self: &Arc<Self>) -> WriteTicket {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        WriteTicket { backend: self.clone(), epoch: state.epoch, marker: state.marker.clone(), sequence: state.accepted, stamp: self.store.cache_stamp() }
    }

    pub(super) fn check_available(&self) -> Result<(), StorageError> {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        match &state.failure { Some(error) => Err(io(error.clone())), None => Ok(()) }
    }

    pub(super) fn status(&self) -> RuntimeStorageStatus {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(error) = &state.failure { RuntimeStorageStatus::Failed(error.clone()) }
        else if state.pending != 0 { RuntimeStorageStatus::Writing }
        else { RuntimeStorageStatus::Ready }
    }

    pub(super) fn reset(&self) {
        let waiters = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let Some(epoch) = state.epoch.checked_add(1) else {
                state.failure = Some("storage epoch identities exhausted".into());
                return;
            };
            state.marker.retire(state.durable, state.failure.as_deref().unwrap_or("storage session reset before durability"));
            let waiters = std::mem::take(&mut state.waiters);
            *state = State { epoch, ..Default::default() };
            self.store.invalidate_cache();
            waiters
        };
        for waiter in waiters { waiter.wake(); }
    }
}

impl WriteTicket {
    pub(crate) fn cache_stamp(&self) -> crate::CacheStamp { self.stamp }

    fn result(&self, state: &State) -> Option<Result<(), StorageError>> {
        if let Some(result) = self.marker.result(self.sequence) { return Some(result.map_err(io)); }
        if state.epoch != self.epoch { return Some(Err(io("storage session reset before durability"))); }
        if state.durable >= self.sequence { return Some(Ok(())); }
        state.failure.as_ref().map(|error| Err(io(error.clone())))
    }

    pub(crate) fn try_result(&self) -> Option<Result<(), StorageError>> {
        self.result(&self.backend.state.lock().unwrap_or_else(|error| error.into_inner()))
    }

    pub(crate) async fn wait(self) -> Result<(), StorageError> {
        std::future::poll_fn(|context| {
            let mut state = self.backend.state.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(result) = self.result(&state) { return Poll::Ready(result); }
            if !state.waiters.iter().any(|waker| waker.will_wake(context.waker())) {
                state.waiters.push(context.waker().clone());
            }
            Poll::Pending
        }).await
    }
}

impl Job {
    fn run(self: Arc<Self>) {
        let execute = {
            let state = self.backend.state.lock().unwrap_or_else(|error| error.into_inner());
            if state.epoch != self.epoch { return; }
            state.failure.is_none()
        };
        let result = if execute {
            match &self.mutation {
                Mutation::Publish(records) => self.store.publish_accepted_generation(records),
                Mutation::Remove(records) | Mutation::Reclaim(records) => self.store.remove_accepted_records(records),
                Mutation::Rename { source, destination } => self.store.rename_accepted_record(source, destination),
            }
        } else { Err(io("earlier storage publication failed")) };
        let waiters = {
            let mut state = self.backend.state.lock().unwrap_or_else(|error| error.into_inner());
            if state.epoch != self.epoch {
                self.store.invalidate_cache();
                drop(state);
                crate::notify_runtime();
                return;
            }
            for (key, extension, _) in self.mutation.records() {
                if let Some(records) = state.visible.get_mut(key) {
                    if records.get(extension).is_some_and(|entry| Arc::ptr_eq(&entry.job, &self)) { records.remove(extension); }
                    if records.is_empty() { state.visible.remove(key); }
                }
            }
            state.pending -= 1;
            state.bytes -= self.bytes;
            match &result {
                Ok(()) => state.durable = self.sequence,
                Err(_) if execute && matches!(self.mutation, Mutation::Reclaim(_)) => state.durable = self.sequence,
                Err(error) => { if state.failure.is_none() { state.failure = Some(error.to_string()); } }
            }
            if result.is_err() { self.store.invalidate_cache(); }
            std::mem::take(&mut state.waiters)
        };
        if execute && matches!(self.mutation, Mutation::Reclaim(_)) && let Err(error) = result {
            log::warn!("retired storage generation cleanup failed: {error}");
        }
        for waiter in waiters { waiter.wake(); }
        crate::notify_runtime();
    }
}

#[cfg(test)]
#[path = "native_queue_tests.rs"]
mod tests;
