use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use futures_channel::oneshot;
use js_sys::{Array, Reflect, Uint8Array};
use serde::Serialize;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::{Event, MessageEvent, Worker};

use super::protocol::{Job, Reply, Response, MAX_TRANSFER_BYTES, VERSION};

#[derive(Serialize)]
struct RequestRef<'a> {
    protocol: u16,
    id: u32,
    job: &'a Job,
}

const MAX_IN_FLIGHT: usize = 32;
const TIMEOUT_MS: u32 = 120_000;

struct Pending {
    sender: oneshot::Sender<Result<Reply, String>>,
    message: Option<(JsValue, Array)>,
    fallback: Option<Job>,
    transfer_bytes: usize,
    _timeout: gloo_timers::callback::Timeout,
}

#[derive(Default)]
struct State {
    ready: bool,
    fault: Option<String>,
    next_id: u32,
    transfer_bytes: usize,
    jobs: BTreeMap<u32, Pending>,
}

type Shared = Rc<RefCell<State>>;

struct Pool {
    worker: Worker,
    state: Shared,
    _message: Closure<dyn FnMut(MessageEvent)>,
    _error: Closure<dyn FnMut(Event)>,
    _message_error: Closure<dyn FnMut(MessageEvent)>,
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.worker.set_onmessage(None);
        self.worker.set_onerror(None);
        self.worker.set_onmessageerror(None);
        self.worker.terminate();
    }
}

thread_local! {
    static POOL: RefCell<Option<Pool>> = const { RefCell::new(None) };
    static DECODE_POOL: RefCell<Option<Pool>> = const { RefCell::new(None) };
    static SESSION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static WORKER_UNAVAILABLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

// A slow snapshot must not leave all PNGs behind it in the worker's FIFO.
// Neither worker is created before its first request.
#[derive(Clone, Copy)]
pub(crate) enum ReadLane { Snapshot, Thumbnail }

static CAPACITY_CHANGED: event_listener::Event = event_listener::Event::new();

impl ReadLane {
    fn pool(self) -> &'static std::thread::LocalKey<RefCell<Option<Pool>>> {
        match self {
            Self::Snapshot => &POOL,
            Self::Thumbnail => &DECODE_POOL,
        }
    }

    /// Wait before copying a record out of the browser cache. The caller reads
    /// and posts synchronously in the same browser turn once this is ready.
    pub(crate) async fn wait_for_capacity(self) -> Result<(), String> {
        let session = SESSION.with(std::cell::Cell::get);
        loop {
            if SESSION.with(std::cell::Cell::get) != session {
                return Err("storage runtime is shutting down".into());
            }
            if self.pool().with_borrow(|pool| pool.as_ref().is_none_or(|pool| pool.state.borrow().jobs.is_empty())) {
                return Ok(());
            }
            // Thread-local worker callbacks cannot run between the check and
            // attaching this listener (there is no intervening yield).
            CAPACITY_CHANGED.listen().await;
        }
    }
}

pub(super) fn message(error: JsValue) -> String {
    error.as_string().unwrap_or_else(|| format!("{error:?}"))
}

fn fail(state: &Shared, reason: String) {
    let jobs = {
        let mut state = state.borrow_mut();
        state.fault = Some(reason.clone());
        state.transfer_bytes = 0;
        std::mem::take(&mut state.jobs)
    };
    for (_, pending) in jobs { let _ = pending.sender.send(Err(reason.clone())); }
    CAPACITY_CHANGED.notify(usize::MAX);
}

fn fallback_unavailable(state: &Shared) {
    WORKER_UNAVAILABLE.with(|flag| flag.set(true));
    let jobs = {
        let mut state = state.borrow_mut();
        state.fault = Some("storage worker script unavailable".into());
        state.transfer_bytes = 0;
        std::mem::take(&mut state.jobs)
    };
    for (_, pending) in jobs {
        let result = match pending.fallback {
            Some(job) => super::process(job),
            None => Err("storage worker script unavailable".into()),
        };
        let _ = pending.sender.send(result);
    }
    CAPACITY_CHANGED.notify(usize::MAX);
}

impl Pool {
    fn new() -> Result<Self, String> {
        // The SDK loader is a normal same-origin script: no blob: CSP exception,
        // cross-origin isolation, atomics, or game initialization in the worker.
        let worker = Worker::new("storage-worker.js").map_err(message)?;
        let state: Shared = Rc::default();
        let callback_state = state.clone();
        let callback_worker = worker.clone();
        let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
            let data = event.data();
            if let Some(reason) = Reflect::get(&data, &"fatal".into()).ok().and_then(|value| value.as_string()) {
                fail(&callback_state, format!("storage worker failed: {reason}"));
                return;
            }
            if let Some(version) = Reflect::get(&data, &"ready".into()).ok().and_then(|value| value.as_f64()) {
                if version != f64::from(VERSION) {
                    fail(&callback_state, "incompatible storage worker protocol".into());
                    return;
                }
                let error = {
                    let mut state = callback_state.borrow_mut();
                    if state.fault.is_some() { return; }
                    state.ready = true;
                    state.jobs.values_mut().find_map(|pending| {
                        let (message, transfer) = pending.message.take()?;
                        pending.fallback = None;
                        callback_worker.post_message_with_transfer(&message, &transfer).err()
                    })
                };
                if let Some(error) = error { fail(&callback_state, message(error)); }
                return;
            }
            match serde_wasm_bindgen::from_value::<Response>(data) {
                Ok(response) if response.protocol == VERSION => {
                    let pending = {
                        let mut state = callback_state.borrow_mut();
                        let pending = state.jobs.remove(&response.id);
                        if let Some(pending) = &pending { state.transfer_bytes -= pending.transfer_bytes; }
                        pending
                    };
                    if let Some(pending) = pending { let _ = pending.sender.send(response.result); }
                    CAPACITY_CHANGED.notify(usize::MAX);
                }
                Ok(_) => fail(&callback_state, "incompatible storage worker protocol".into()),
                Err(error) => fail(&callback_state, format!("invalid storage worker response: {error}")),
            }
        });
        worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        let callback_state = state.clone();
        let on_error = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            // A failed Worker script load (e.g. HTTP 404 when `storage-worker.js` is not
            // deployed alongside the page) dispatches a plain `Event` whose `.message` is
            // `undefined`, not an `ErrorEvent` with a string message. Read `.message`
            // defensively so wasm-bindgen never throws `TypeError: reading 'length'`.
            let detail = Reflect::get(event.as_ref(), &"message".into())
                .ok()
                .and_then(|value| value.as_string())
                .filter(|msg| !msg.is_empty());
            let not_ready = !callback_state.borrow().ready;
            if not_ready && detail.is_none() {
                fallback_unavailable(&callback_state);
            } else {
                let reason = detail.unwrap_or_else(|| "worker error".into());
                fail(&callback_state, format!("storage worker failed: {reason}"));
            }
        });
        worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        let callback_state = state.clone();
        let on_message_error = Closure::<dyn FnMut(MessageEvent)>::new(move |_| {
            fail(&callback_state, "storage worker message could not be cloned".into());
        });
        worker.set_onmessageerror(Some(on_message_error.as_ref().unchecked_ref()));
        Ok(Self { worker, state, _message: on_message, _error: on_error, _message_error: on_message_error })
    }
}

fn field(value: &JsValue, name: &str) -> Result<JsValue, String> {
    Reflect::get(value, &name.into()).map_err(message)
}

fn buffer(value: JsValue, transfer: &Array) -> Result<(), String> {
    let bytes = value.dyn_into::<Uint8Array>().map_err(|_| "worker byte field is not a typed array")?;
    if bytes.byte_length() != 0 { transfer.push(&bytes.buffer()); }
    Ok(())
}

fn input_transfer(job: &Job, wire: &JsValue) -> Result<Array, String> {
    let payload = field(&field(wire, "job")?, "payload")?;
    let transfer = Array::new();
    match job {
        Job::Preview(_) => buffer(field(&payload, "bytes")?, &transfer)?,
        Job::Decode(_) | Job::InspectIndex(_) | Job::ValidateSnapshot(_) => buffer(payload, &transfer)?,
        Job::Save { image, .. } => {
            buffer(field(&payload, "thumbnail")?, &transfer)?;
            if image.is_some() { buffer(field(&field(&payload, "image")?, "bytes")?, &transfer)?; }
        }
    }
    Ok(transfer)
}

fn submit(job: Job) -> Result<oneshot::Receiver<Result<Reply, String>>, String> {
    let transfer_bytes = job.transfer_bytes();
    let lane = if matches!(&job, Job::Decode(_) | Job::InspectIndex(_)) { ReadLane::Thumbnail } else { ReadLane::Snapshot };
    lane.pool().with(|pool| {
        let mut pool = pool.borrow_mut();
        if pool.as_ref().is_some_and(|pool| pool.state.borrow().fault.is_some()) { *pool = None; }
        if pool.is_none() { *pool = Some(Pool::new()?); }
        let pool = pool.as_ref().expect("initialized storage worker");
        let (id, ready) = {
            let mut state = pool.state.borrow_mut();
            if state.jobs.len() >= MAX_IN_FLIGHT
                || transfer_bytes > MAX_TRANSFER_BYTES.saturating_sub(state.transfer_bytes)
            {
                return Err("storage worker preparation queue is full".into());
            }
            state.next_id = state.next_id.checked_add(1).ok_or("storage worker request IDs exhausted")?;
            (state.next_id, state.ready)
        };
        let request = RequestRef { protocol: VERSION, id, job: &job };
        // BigInt is required for exact UInt/Duration/seed values. JSON and JS
        // Number are not an admissible transport for frozen VM state.
        let serializer = serde_wasm_bindgen::Serializer::new().serialize_large_number_types_as_bigints(true);
        let wire = request.serialize(&serializer).map_err(|error| error.to_string())?;
        let transfer = input_transfer(&job, &wire)?;
        let (sender, receiver) = oneshot::channel();
        let timeout = gloo_timers::callback::Timeout::new(TIMEOUT_MS, move || {
            lane.pool().with(|pool| {
                let mut pool = pool.borrow_mut();
                if pool.as_ref().is_some_and(|pool| pool.state.borrow().jobs.contains_key(&id)) {
                    let expired = pool.take().expect("expired storage worker");
                    fail(&expired.state, "storage worker preparation timed out".into());
                }
            });
        });
        let (queued, immediate, fallback) = if ready {
            (None, Some((wire, transfer)), None)
        } else {
            (Some((wire, transfer)), None, Some(job))
        };
        {
            let mut state = pool.state.borrow_mut();
            state.jobs.insert(id, Pending { sender, message: queued, fallback, transfer_bytes, _timeout: timeout });
            state.transfer_bytes += transfer_bytes;
        }
        if let Some((wire, transfer)) = immediate
            && let Err(error) = pool.worker.post_message_with_transfer(&wire, &transfer)
        {
            fail(&pool.state, message(error));
        }
        Ok(receiver)
    })
}

pub(super) async fn run(job: Job) -> Result<Reply, String> {
    if WORKER_UNAVAILABLE.with(std::cell::Cell::get) {
        return super::process(job);
    }
    let receiver = submit(job)?;
    receiver.await.map_err(|_| "storage worker reply channel closed".to_owned())?
}

pub(super) fn shutdown() {
    SESSION.with(|session| session.set(session.get().checked_add(1).expect("storage session exhausted")));
    WORKER_UNAVAILABLE.with(|flag| flag.set(false));
    for lane in [ReadLane::Snapshot, ReadLane::Thumbnail] {
        lane.pool().with_borrow_mut(|pool| {
            if let Some(pool) = pool.take() { fail(&pool.state, "storage runtime is shutting down".into()); }
        });
    }
    CAPACITY_CHANGED.notify(usize::MAX);
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
