//! Headless multi-process Engine Runner (`hiraku-editor --engine-ipc ...`).
//!
//! Runs `hiraku_engine` in an isolated OS process with no OS window, Editor UI, Hub, LSP, or
//! Node Graph. Renders `HirakuCanvas` offscreen and performs a zero-copy GPU-to-GPU blit into a
//! triple-buffered `hiraku_ipc::ExportedSharedSurface` set (`IOSurface` on macOS, DX12 shared
//! handle on Windows, Vulkan external FD + `SCM_RIGHTS` on Linux, or `ShmFallback` on software
//! adapters), notifying the Editor Host over local IPC.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

use bevy::{
    app::{AppExit, ScheduleRunnerPlugin},
    asset::{AssetId, AssetMetaCheck, AssetPlugin},
    log::{BoxedFmtLayer, DEFAULT_FILTER, Level, LogPlugin, tracing_subscriber},
    prelude::*,
    render::{
        Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems,
        render_asset::RenderAssets,
        render_resource::{CommandEncoderDescriptor, Extent3d, PollType},
        renderer::{RenderDevice, RenderQueue},
        texture::GpuImage,
    },
    window::{ExitCondition, RequestRedraw, WindowPlugin},
    winit::WinitPlugin,
};
use hiraku_engine::{
    HirakuCanvas, HirakuPluginGroup, HostPauseState, RuntimeLaunchConfig, RuntimePhase, SceneClock,
    StageCamera3dSnapshot, StageEditCommand, StageInspectElement, StageInspectSnapshot,
    StageInspectTarget, StagePickResult, StageProvenance, VfsOverlay, configure_runtime_app,
    input::{
        HirakuAction, HirakuActionInput, HirakuHostInput, HirakuPointerId, HirakuPointerInput,
        HirakuPointerPhase, HirakuScrollInput, HirakuScrollUnit,
    },
    runtime_control::{
        HostCheckpointRecording, RestartState, RuntimeControl, RuntimeControlStatus,
        RuntimeExitPolicy, RuntimeExitRequested, RuntimeProjectSwitchEvent, RuntimeStepFrame,
        SeekOutcome, TaggedRuntimeControl,
    },
};
use hiraku_ipc::{
    ExportedSharedSurface, HostToRunner, IPC_PROTOCOL_VERSION, IpcAction, IpcConnection,
    IpcEndpoint, IpcError, IpcPointerPhase, IpcRestartState, IpcRuntimeControl,
    IpcRuntimeDiagnostic, IpcRuntimeStatus, IpcScrollUnit, IpcSeekOutcome,
    IpcStageCamera3dSnapshot, IpcStageEditCommand, IpcStageInspectElement,
    IpcStageInspectSnapshot, IpcStageInspectTarget, IpcStagePickResult, IpcStageProvenance,
    RunnerToHost, SHARED_SURFACE_SLOTS, SharedPixelFormat, detect_preferred_backend,
};

/// Command-line launch arguments for headless Engine Runner mode.
#[derive(Clone, Debug)]
pub struct EngineRunnerArgs {
    pub endpoint: String,
    pub token: String,
    pub project_dir: PathBuf,
    pub storage_dir: Option<PathBuf>,
    pub start_paused: bool,
}

/// Thread-safe framed IPC sender shared across MainWorld, RenderWorld, and the panic hook.
#[derive(Clone)]
struct IpcWriter {
    conn: Arc<Mutex<IpcConnection>>,
    disconnected: Arc<AtomicBool>,
}

impl IpcWriter {
    fn new(conn: IpcConnection, disconnected: Arc<AtomicBool>) -> Self {
        Self {
            conn: Arc::new(Mutex::new(conn)),
            disconnected,
        }
    }

    fn send(&self, msg: &RunnerToHost) -> Result<(), IpcError> {
        let mut guard = self.conn.lock().map_err(|_| IpcError::Disconnected)?;
        let res = guard.send_message(msg);
        if res.is_err() {
            self.disconnected.store(true, Ordering::Release);
        }
        res
    }

    fn send_best_effort(&self, msg: &RunnerToHost) {
        if let Ok(mut guard) = self.conn.lock() {
            let _ = guard.send_message(msg);
        }
    }

    fn send_surface_set(
        &self,
        msg: &RunnerToHost,
        slots: &[ExportedSharedSurface; SHARED_SURFACE_SLOTS],
    ) -> Result<(), IpcError> {
        let mut guard = self.conn.lock().map_err(|_| IpcError::Disconnected)?;
        let res = std::cfg_select! {
            unix => {{
                let mut fds = Vec::with_capacity(SHARED_SURFACE_SLOTS);
                for slot in slots {
                    if let Some(fd) = slot.export_raw_fd() {
                        fds.push(fd);
                    }
                }
                if fds.is_empty() {
                    guard.send_message(msg)
                } else {
                    guard.send_message_with_fds(msg, &fds)
                }
            }}
            _ => {{
                let _ = slots;
                guard.send_message(msg)
            }}
        };
        if res.is_err() {
            self.disconnected.store(true, Ordering::Release);
        }
        res
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum SlotLease {
    #[default]
    Free,
    InFlight {
        frame_seq: u64,
    },
}

const EXPORT_RETRY_BASE_BACKOFF_MS: u64 = 50;
const EXPORT_RETRY_MAX_BACKOFF_MS: u64 = 1_000;
const MAX_CONSECUTIVE_EXPORT_FAILURES: u32 = 8;

fn export_retry_backoff(consecutive_failures: u32) -> Duration {
    let shift = consecutive_failures.saturating_sub(1).min(5);
    let ms = EXPORT_RETRY_BASE_BACKOFF_MS
        .saturating_mul(1u64 << shift)
        .min(EXPORT_RETRY_MAX_BACKOFF_MS);
    Duration::from_millis(ms)
}

/// Each slot belongs to the host until it acknowledges that specific frame.
#[derive(Default)]
struct SharedAckState {
    generation: u64,
    slots: [SlotLease; SHARED_SURFACE_SLOTS],
    next_preferred_slot: usize,
    /// Set only when publishing was deferred because all slots were in-flight.
    pending_redraw: bool,
    /// Separate bounded backoff for GPU poll / SHM sync / IPC send failures so paused
    /// runners sleep instead of spinning on persistent export errors.
    export_retry_after: Option<Instant>,
    consecutive_export_failures: u32,
    export_failed_terminally: bool,
}

impl SharedAckState {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn reset_for_generation(&mut self, generation: u64) {
        self.reset();
        self.generation = generation;
    }

    fn pick_free_slot(&self, generation: u64) -> Option<usize> {
        if generation == 0 || generation != self.generation {
            return None;
        }
        let preferred = self.next_preferred_slot % SHARED_SURFACE_SLOTS;
        (0..SHARED_SURFACE_SLOTS)
            .map(|offset| (preferred + offset) % SHARED_SURFACE_SLOTS)
            .find(|&slot| self.slots[slot] == SlotLease::Free)
    }

    fn mark_published(&mut self, generation: u64, slot: u8, frame_seq: u64) -> bool {
        let slot = usize::from(slot);
        if generation == 0
            || generation != self.generation
            || self.slots.get(slot) != Some(&SlotLease::Free)
        {
            return false;
        }
        self.slots[slot] = SlotLease::InFlight { frame_seq };
        self.next_preferred_slot = (slot + 1) % SHARED_SURFACE_SLOTS;
        self.pending_redraw = false;
        self.export_retry_after = None;
        self.consecutive_export_failures = 0;
        self.export_failed_terminally = false;
        true
    }

    fn release_unpublished(&mut self, generation: u64, slot: u8, frame_seq: u64) -> bool {
        self.release_unpublished_at(generation, slot, frame_seq, Instant::now())
    }

    fn release_unpublished_at(
        &mut self,
        generation: u64,
        slot: u8,
        frame_seq: u64,
        now: Instant,
    ) -> bool {
        if self.record_ack(generation, slot, frame_seq) {
            return self.note_export_failure_at(generation, now);
        }
        false
    }

    fn record_ack(&mut self, generation: u64, slot: u8, frame_seq: u64) -> bool {
        let slot = usize::from(slot);
        if generation != self.generation
            || self.slots.get(slot) != Some(&SlotLease::InFlight { frame_seq })
        {
            return false;
        }
        self.slots[slot] = SlotLease::Free;
        true
    }

    fn note_redraw_deferred(&mut self, generation: u64) {
        if generation != 0 && generation == self.generation {
            self.pending_redraw = true;
        }
    }

    fn has_pending_redraw(&self, generation: u64) -> bool {
        generation != 0 && generation == self.generation && self.pending_redraw
    }

    /// Records an export failure on `generation`. Returns `true` on the transition into terminal
    /// retry exhaustion (`consecutive_export_failures >= MAX_CONSECUTIVE_EXPORT_FAILURES`),
    /// halting further background retries on this surface generation.
    fn note_export_failure(&mut self, generation: u64) -> bool {
        self.note_export_failure_at(generation, Instant::now())
    }

    fn note_export_failure_at(&mut self, generation: u64, now: Instant) -> bool {
        if generation == 0 || generation != self.generation {
            return false;
        }
        self.pending_redraw = false;
        self.consecutive_export_failures = self.consecutive_export_failures.saturating_add(1);
        if self.consecutive_export_failures >= MAX_CONSECUTIVE_EXPORT_FAILURES {
            let newly_exhausted = !self.export_failed_terminally;
            self.export_failed_terminally = true;
            self.export_retry_after = None;
            return newly_exhausted;
        }
        let delay = export_retry_backoff(self.consecutive_export_failures);
        self.export_retry_after = Some(now + delay);
        false
    }

    fn is_export_failed_terminally(&self, generation: u64) -> bool {
        generation != 0 && generation == self.generation && self.export_failed_terminally
    }

    fn is_in_export_backoff_at(&self, generation: u64, now: Instant) -> bool {
        generation != 0
            && generation == self.generation
            && !self.export_failed_terminally
            && self.export_retry_after.is_some_and(|due| now < due)
    }

    fn is_export_retry_due_at(&self, generation: u64, now: Instant) -> bool {
        generation != 0
            && generation == self.generation
            && !self.export_failed_terminally
            && self.export_retry_after.is_some_and(|due| now >= due)
    }

    fn should_wake_for_deferred_redraw(&self) -> bool {
        self.should_wake_for_deferred_redraw_at(Instant::now())
    }

    fn should_wake_for_deferred_redraw_at(&self, now: Instant) -> bool {
        if self.export_failed_terminally || self.pick_free_slot(self.generation).is_none() {
            return false;
        }
        if self.pending_redraw {
            return true;
        }
        self.is_export_retry_due_at(self.generation, now)
    }
}

/// Wakes the runner out of paused idle sleep immediately when any IPC message or EOF arrives.
#[derive(Clone, Default)]
struct WakeSignal {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

impl WakeSignal {
    fn notify(&self) {
        let (lock, cvar) = &*self.inner;
        let mut woken = match lock.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        *woken = true;
        cvar.notify_all();
    }

    fn wait_timeout(&self, duration: Duration) {
        let (lock, cvar) = &*self.inner;
        let mut woken = match lock.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        if *woken {
            *woken = false;
            return;
        }
        let (mut guard, _) = match cvar.wait_timeout(woken, duration) {
            Ok(res) => res,
            Err(e) => e.into_inner(),
        };
        *guard = false;
    }
}

const MAX_SURFACE_RECREATE_ATTEMPTS: u32 = 3;
const PLAY_FRAME_INTERVAL: Duration = Duration::from_millis(16);

/// Lightweight background poller that sleeps on a `Condvar` at 0% CPU when idle and non-blockingly
/// polls `wgpu::Device::poll(PollType::Poll)` while zero-copy GPU copy callbacks are in flight so
/// `wgpu_core` fires `on_submitted_work_done` within sub-millisecond latency without stalling
/// `RenderApp` or waiting for the next 16ms/50ms `MainWorld` tick.
struct GpuFencePollerInner {
    device: Mutex<Option<wgpu::Device>>,
    cvar: Condvar,
    in_flight: Arc<AtomicUsize>,
    shutdown: AtomicBool,
}

#[derive(Clone)]
struct GpuFencePoller {
    inner: Arc<GpuFencePollerInner>,
}

impl GpuFencePoller {
    fn new(in_flight: Arc<AtomicUsize>) -> Self {
        Self {
            inner: Arc::new(GpuFencePollerInner {
                device: Mutex::new(None),
                cvar: Condvar::new(),
                in_flight,
                shutdown: AtomicBool::new(false),
            }),
        }
    }

    fn notify_submitted(&self, device: &wgpu::Device) {
        if self.inner.shutdown.load(Ordering::Acquire) {
            return;
        }
        let mut guard = match self.inner.device.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        let should_spawn = guard.is_none();
        if should_spawn {
            *guard = Some(device.clone());
        }
        drop(guard);
        if should_spawn {
            let inner = Arc::clone(&self.inner);
            let _ = std::thread::Builder::new()
                .name("hiraku-ipc-runner-gpu-poll".into())
                .spawn(move || run_runner_gpu_fence_poller(inner));
        } else {
            self.inner.cvar.notify_one();
        }
    }

    fn shutdown(&self) {
        self.inner.shutdown.store(true, Ordering::Release);
        if let Ok(mut guard) = self.inner.device.lock() {
            *guard = None;
        }
        self.inner.cvar.notify_all();
    }
}

fn run_runner_gpu_fence_poller(inner: Arc<GpuFencePollerInner>) {
    loop {
        if inner.shutdown.load(Ordering::Acquire) {
            return;
        }
        let device = {
            let mut guard = match inner.device.lock() {
                Ok(g) => g,
                Err(e) => e.into_inner(),
            };
            while !inner.shutdown.load(Ordering::Acquire)
                && inner.in_flight.load(Ordering::Acquire) == 0
            {
                guard = match inner.cvar.wait(guard) {
                    Ok(g) => g,
                    Err(e) => e.into_inner(),
                };
            }
            if inner.shutdown.load(Ordering::Acquire) {
                return;
            }
            guard.clone()
        };
        let Some(device) = device else {
            return;
        };
        let _ = device.poll(wgpu::PollType::Poll);
        if inner.in_flight.load(Ordering::Acquire) > 0 && !inner.shutdown.load(Ordering::Acquire) {
            let guard = match inner.device.lock() {
                Ok(g) => g,
                Err(e) => e.into_inner(),
            };
            if !inner.shutdown.load(Ordering::Acquire)
                && inner.in_flight.load(Ordering::Acquire) > 0
            {
                let _ = inner.cvar.wait_timeout(guard, Duration::from_micros(500));
            }
        }
    }
}

enum ZeroCopyTicketState {
    Pending,
    Ready(RunnerToHost),
    Cancelled,
}

/// Enforces strict FIFO socket delivery order across asynchronous zero-copy
/// `on_submitted_work_done` callbacks even if `RenderApp` and `GpuFencePoller` poll concurrently.
#[derive(Default)]
struct ZeroCopyPublishQueue {
    next_ticket: u64,
    entries: VecDeque<(u64, ZeroCopyTicketState)>,
}

impl ZeroCopyPublishQueue {
    fn reserve_ticket(&mut self) -> u64 {
        let ticket = self.next_ticket;
        self.next_ticket = self.next_ticket.wrapping_add(1);
        self.entries.push_back((ticket, ZeroCopyTicketState::Pending));
        ticket
    }

    fn complete_ticket(&mut self, ticket: u64, msg: RunnerToHost) -> Vec<RunnerToHost> {
        if let Some((_, slot_state)) = self.entries.iter_mut().find(|(t, _)| *t == ticket) {
            *slot_state = ZeroCopyTicketState::Ready(msg);
        }
        self.drain_ready()
    }

    fn cancel_ticket(&mut self, ticket: u64) -> Vec<RunnerToHost> {
        if let Some((_, slot_state)) = self.entries.iter_mut().find(|(t, _)| *t == ticket)
            && matches!(slot_state, ZeroCopyTicketState::Pending)
        {
            *slot_state = ZeroCopyTicketState::Cancelled;
        }
        self.drain_ready()
    }

    fn drain_ready(&mut self) -> Vec<RunnerToHost> {
        let mut ready = Vec::new();
        while let Some((_, front)) = self.entries.front() {
            match front {
                ZeroCopyTicketState::Pending => break,
                ZeroCopyTicketState::Ready(_) => {
                    if let Some((_, ZeroCopyTicketState::Ready(msg))) = self.entries.pop_front() {
                        ready.push(msg);
                    }
                }
                ZeroCopyTicketState::Cancelled => {
                    self.entries.pop_front();
                }
            }
        }
        ready
    }
}

fn deliver_zero_copy_frame(
    frame: &RunnerToHost,
    writer: &IpcWriter,
    ack_state: &Arc<Mutex<SharedAckState>>,
    presentation_dirty: &Arc<AtomicBool>,
    wake: &WakeSignal,
) {
    let RunnerToHost::FrameReady {
        generation,
        slot,
        frame_seq,
        ..
    } = *frame
    else {
        return;
    };
    let still_active_generation = ack_state
        .lock()
        .is_ok_and(|ack| ack.generation == generation);
    if !still_active_generation {
        return;
    }
    if let Err(err) = writer.send(frame) {
        let exhausted = ack_state
            .lock()
            .is_ok_and(|mut ack| ack.release_unpublished(generation, slot, frame_seq));
        presentation_dirty.store(true, Ordering::Release);
        wake.notify();
        if exhausted {
            let err_msg = format!(
                "Shared viewport FrameReady delivery failed after {MAX_CONSECUTIVE_EXPORT_FAILURES} consecutive attempts (generation {generation}): {err}"
            );
            bevy::log::error!("{err_msg}");
            let _ = writer.send(&RunnerToHost::Error(err_msg));
        }
        bevy::log::warn!("IPC runner failed to send FrameReady: {err}");
    }
}

struct ZeroCopyCallbackGuard {
    ticket: u64,
    generation: u64,
    slot: u8,
    frame_seq: u64,
    completed: bool,
    in_flight: Arc<AtomicUsize>,
    publish_queue: Arc<Mutex<ZeroCopyPublishQueue>>,
    writer: IpcWriter,
    ack_state: Arc<Mutex<SharedAckState>>,
    presentation_dirty: Arc<AtomicBool>,
    wake: WakeSignal,
}

impl ZeroCopyCallbackGuard {
    fn complete(&mut self, frame: RunnerToHost) {
        self.completed = true;
        if let Ok(mut queue) = self.publish_queue.lock() {
            let ready = queue.complete_ticket(self.ticket, frame);
            for msg in &ready {
                deliver_zero_copy_frame(
                    msg,
                    &self.writer,
                    &self.ack_state,
                    &self.presentation_dirty,
                    &self.wake,
                );
            }
        }
    }
}

impl Drop for ZeroCopyCallbackGuard {
    fn drop(&mut self) {
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
        if !self.completed {
            if let Ok(mut ack) = self.ack_state.lock() {
                ack.record_ack(self.generation, self.slot, self.frame_seq);
            }
            if let Ok(mut queue) = self.publish_queue.lock() {
                let ready = queue.cancel_ticket(self.ticket);
                for msg in &ready {
                    deliver_zero_copy_frame(
                        msg,
                        &self.writer,
                        &self.ack_state,
                        &self.presentation_dirty,
                        &self.wake,
                    );
                }
            }
            self.wake.notify();
        }
    }
}

/// Main-world handle to the IPC transport and reader thread state.
#[derive(Resource)]
struct RunnerIpcChannel {
    writer: IpcWriter,
    ack_state: Arc<Mutex<SharedAckState>>,
    rx: crossbeam_channel::Receiver<HostToRunner>,
    disconnected: Arc<AtomicBool>,
    shutdown_requested: Arc<AtomicBool>,
    urgent_host_message: Arc<AtomicBool>,
    wake: WakeSignal,
    gpu_poller: GpuFencePoller,
}

impl Drop for RunnerIpcChannel {
    fn drop(&mut self) {
        self.gpu_poller.shutdown();
    }
}

/// Main-world simulation pause and single-step state.
#[derive(Resource)]
struct RunnerControlState {
    user_paused: bool,
    effective_paused: bool,
    step_frames_remaining: u32,
    stepping_this_frame: bool,
    force_render_frames: u32,
    pending_control_frames: u32,
    post_seek_settle_frames: u32,
    settled_project_epoch: u64,
    settled_applied_request_id: u64,
    failed_generation: u64,
    force_shm_fallback: bool,
    recreate_attempts: u32,
    presentation_dirty: Arc<AtomicBool>,
    next_redraw_deadline: Option<bevy::platform::time::Instant>,
    last_play_frame_tick: Option<Instant>,
}

impl RunnerControlState {
    fn new(start_paused: bool, presentation_dirty: Arc<AtomicBool>) -> Self {
        presentation_dirty.store(true, Ordering::Release);
        Self {
            user_paused: start_paused,
            effective_paused: start_paused,
            step_frames_remaining: 0,
            stepping_this_frame: false,
            // Ensure initial frame(s) render and publish to the Host even when `--start-paused`.
            force_render_frames: 8,
            pending_control_frames: 0,
            post_seek_settle_frames: if start_paused { 8 } else { 0 },
            settled_project_epoch: 1,
            settled_applied_request_id: 0,
            failed_generation: 0,
            force_shm_fallback: false,
            recreate_attempts: 0,
            presentation_dirty,
            next_redraw_deadline: None,
            last_play_frame_tick: None,
        }
    }

    fn mark_presentation_dirty(&self) {
        self.presentation_dirty.store(true, Ordering::Release);
    }

    fn is_presentation_dirty(&self) -> bool {
        self.presentation_dirty.load(Ordering::Acquire)
    }
}

/// Marker placed on audio sinks paused by the runner so unpausing never overrides intentionally
/// paused game audio.
#[derive(Component)]
struct RunnerPausedAudio;

/// Render-world copy of the IPC writer and synchronization primitives.
#[derive(Resource, Clone)]
struct RenderIpcBridge {
    writer: IpcWriter,
    ack_state: Arc<Mutex<SharedAckState>>,
    presentation_dirty: Arc<AtomicBool>,
    ready_sent: Arc<AtomicBool>,
    wake: WakeSignal,
    in_flight_exports: Arc<AtomicUsize>,
    publish_queue: Arc<Mutex<ZeroCopyPublishQueue>>,
    gpu_poller: GpuFencePoller,
}

impl RenderIpcBridge {
    fn new(
        writer: IpcWriter,
        ack_state: Arc<Mutex<SharedAckState>>,
        presentation_dirty: Arc<AtomicBool>,
        wake: WakeSignal,
    ) -> Self {
        let in_flight_exports = Arc::new(AtomicUsize::new(0));
        let gpu_poller = GpuFencePoller::new(Arc::clone(&in_flight_exports));
        Self {
            writer,
            ack_state,
            presentation_dirty,
            ready_sent: Arc::new(AtomicBool::new(false)),
            wake,
            in_flight_exports,
            publish_queue: Arc::new(Mutex::new(ZeroCopyPublishQueue::default())),
            gpu_poller,
        }
    }
}

/// Extracted `HirakuCanvas` target descriptor for the current frame.
#[derive(Resource, Default, Clone)]
struct ExtractedCanvasTarget {
    image_id: Option<AssetId<Image>>,
    logical_size: UVec2,
    render_scale: f32,
    project_epoch: u64,
    applied_request_id: u64,
    should_publish: bool,
    failed_generation: u64,
    force_shm_fallback: bool,
    #[allow(dead_code)]
    recreate_attempts: u32,
}

/// Persistent triple-buffered exported shared GPU surface state inside `RenderApp`.
#[derive(Resource, Default)]
struct SharedSurfaceExportState {
    generation: u64,
    width: u32,
    height: u32,
    slots: Option<[ExportedSharedSurface; SHARED_SURFACE_SLOTS]>,
    last_published_generation: u64,
    frame_seq: u64,
}

/// `tracing_subscriber` writer that locks `stdout` and flushes immediately on every write so
/// piped child logs stream to the Editor host in real time without pipe buffering stalls.
struct FlushingStdout;

struct FlushingStdoutWriter(io::StdoutLock<'static>);

impl Write for FlushingStdoutWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.0.write(buf)?;
        self.0.flush()?;
        Ok(written)
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.0.write_all(buf)?;
        self.0.flush()
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for FlushingStdout {
    type Writer = FlushingStdoutWriter;

    fn make_writer(&'a self) -> Self::Writer {
        FlushingStdoutWriter(io::stdout().lock())
    }
}

fn runner_log_fmt_layer(_app: &mut App) -> Option<BoxedFmtLayer> {
    Some(Box::new(
        tracing_subscriber::fmt::Layer::default().with_writer(FlushingStdout),
    ))
}

fn runner_log_plugin() -> LogPlugin {
    LogPlugin {
        level: Level::INFO,
        filter: DEFAULT_FILTER.to_string(),
        fmt_layer: runner_log_fmt_layer,
        ..default()
    }
}

/// Runs the headless multi-process Engine Runner until the Host sends `Shutdown` or disconnects.
pub fn run_engine_ipc_runner(args: EngineRunnerArgs) -> ExitCode {
    let endpoint = match IpcEndpoint::from_cli_arg(&args.endpoint) {
        Ok(ep) => ep,
        Err(err) => {
            eprintln!("error: invalid `--engine-ipc` endpoint `{}`: {err}", args.endpoint);
            return ExitCode::from(2);
        }
    };

    let mut conn = match connect_with_retry(&endpoint) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("error: failed to connect to Host IPC `{endpoint}`: {err}");
            return ExitCode::from(1);
        }
    };

    if let Err(err) = perform_hello_handshake(&mut conn, &args.token) {
        eprintln!("error: IPC handshake failed: {err}");
        let _ = conn.send_message(&RunnerToHost::Error(format!("IPC handshake failed: {err}")));
        return ExitCode::from(1);
    }

    let reader_conn = match conn.try_clone() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("error: failed to clone IPC connection: {err}");
            let _ = conn.send_message(&RunnerToHost::Error(format!(
                "failed to clone IPC connection: {err}"
            )));
            return ExitCode::from(1);
        }
    };

    let disconnected = Arc::new(AtomicBool::new(false));
    let shutdown_requested = Arc::new(AtomicBool::new(false));
    let urgent_host_message = Arc::new(AtomicBool::new(false));
    let ack_state = Arc::new(Mutex::new(SharedAckState::default()));
    let presentation_dirty = Arc::new(AtomicBool::new(true));
    let wake = WakeSignal::default();
    let writer = IpcWriter::new(conn, Arc::clone(&disconnected));

    install_ipc_panic_hook(writer.clone());

    let rx = spawn_reader_thread(
        reader_conn,
        Arc::clone(&disconnected),
        Arc::clone(&shutdown_requested),
        Arc::clone(&urgent_host_message),
        Arc::clone(&ack_state),
        wake.clone(),
    );

    let mut launch =
        RuntimeLaunchConfig::directory(args.project_dir.to_string_lossy().into_owned());
    if let Some(storage_dir) = args.storage_dir.clone() {
        launch = launch.with_storage_root(storage_dir);
    }
    launch.window_title = "Hiraku Engine Runner".to_string();
    let asset_root = launch.asset_root.clone();

    let run_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let mut app = App::new();
        configure_runtime_app(&mut app, launch);

        app.add_plugins((
            DefaultPlugins
                .build()
                .disable::<WinitPlugin>()
                .set(runner_log_plugin())
                .set(AssetPlugin {
                    file_path: asset_root,
                    meta_check: AssetMetaCheck::Never,
                    ..default()
                })
                .set(WindowPlugin {
                    primary_window: None,
                    exit_condition: ExitCondition::DontExit,
                    ..default()
                }),
            ScheduleRunnerPlugin::run_loop(Duration::from_millis(4)),
        ));

        app.insert_resource(RuntimeExitPolicy::NotifyHost);
        app.insert_resource(HostCheckpointRecording::ENABLED);
        app.add_plugins(HirakuPluginGroup);
        let render_bridge = RenderIpcBridge::new(
            writer.clone(),
            Arc::clone(&ack_state),
            Arc::clone(&presentation_dirty),
            wake.clone(),
        );
        let gpu_poller = render_bridge.gpu_poller.clone();
        app.insert_resource(RunnerIpcChannel {
            writer,
            ack_state,
            rx,
            disconnected,
            shutdown_requested,
            urgent_host_message,
            wake,
            gpu_poller,
        })
        .add_plugins(EngineIpcRunnerPlugin {
            start_paused: args.start_paused,
            presentation_dirty: Arc::clone(&presentation_dirty),
            render_bridge,
        });

        app.run()
    }));

    match run_result {
        Ok(AppExit::Success) => ExitCode::SUCCESS,
        Ok(AppExit::Error(code)) => ExitCode::from(code.get()),
        Err(_) => ExitCode::from(101),
    }
}

fn connect_with_retry(endpoint: &IpcEndpoint) -> Result<IpcConnection, IpcError> {
    let mut last_err = None;
    for attempt in 0..20 {
        match IpcConnection::connect(endpoint) {
            Ok(conn) => return Ok(conn),
            Err(err) => {
                last_err = Some(err);
                if attempt < 19 {
                    std::thread::sleep(Duration::from_millis(25));
                }
            }
        }
    }
    Err(last_err.unwrap_or(IpcError::Disconnected))
}

fn perform_hello_handshake(conn: &mut IpcConnection, expected_token: &str) -> Result<(), String> {
    conn.set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|e| e.to_string())?;
    conn.set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;

    let msg: HostToRunner = conn
        .recv_message()
        .map_err(|e| format!("while awaiting Host Hello: {e}"))?;

    match msg {
        HostToRunner::Hello {
            protocol_version,
            token,
        } => {
            if protocol_version != IPC_PROTOCOL_VERSION {
                return Err(format!(
                    "protocol version mismatch: runner expects {IPC_PROTOCOL_VERSION}, host sent {protocol_version}"
                ));
            }
            if token != expected_token {
                return Err("authentication token mismatch".to_string());
            }
        }
        other => {
            return Err(format!("expected HostToRunner::Hello, received {other:?}"));
        }
    }

    conn.set_read_timeout(None).map_err(|e| e.to_string())?;
    Ok(())
}

fn install_ipc_panic_hook(writer: IpcWriter) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown panic payload".to_string()
        };
        let location = info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let message = format!("Engine runner panicked at {location}: {payload}");
        writer.send_best_effort(&RunnerToHost::Error(message));
        prev(info);
    }));
}

fn is_urgent_host_message(msg: &HostToRunner) -> bool {
    !matches!(
        msg,
        HostToRunner::AckFrame { .. }
            | HostToRunner::PointerInput {
                phase: IpcPointerPhase::Move,
                ..
            }
    )
}

fn spawn_reader_thread(
    mut reader_conn: IpcConnection,
    disconnected: Arc<AtomicBool>,
    shutdown_requested: Arc<AtomicBool>,
    urgent_host_message: Arc<AtomicBool>,
    ack_state: Arc<Mutex<SharedAckState>>,
    wake: WakeSignal,
) -> crossbeam_channel::Receiver<HostToRunner> {
    let (tx, rx) = crossbeam_channel::unbounded::<HostToRunner>();
    let _ = std::thread::Builder::new()
        .name("hiraku-ipc-runner-rx".into())
        .spawn(move || {
            loop {
                match reader_conn.recv_message::<HostToRunner>() {
                    Ok(HostToRunner::AckFrame {
                        surface_generation,
                        slot,
                        frame_seq,
                    }) => {
                        if let Ok(mut ack) = ack_state.lock() {
                            ack.record_ack(surface_generation, slot, frame_seq);
                        }
                        wake.notify();
                    }
                    Ok(HostToRunner::Shutdown) => {
                        shutdown_requested.store(true, Ordering::Release);
                        urgent_host_message.store(true, Ordering::Release);
                        let _ = tx.send(HostToRunner::Shutdown);
                        break;
                    }
                    Ok(msg) => {
                        let urgent = is_urgent_host_message(&msg);
                        if tx.send(msg).is_err() {
                            break;
                        }
                        if urgent {
                            urgent_host_message.store(true, Ordering::Release);
                        }
                        wake.notify();
                    }
                    Err(_) => {
                        disconnected.store(true, Ordering::Release);
                        break;
                    }
                }
            }
            if let Ok(mut ack) = ack_state.lock() {
                ack.reset();
            }
            wake.notify();
        });
    rx
}

struct EngineIpcRunnerPlugin {
    start_paused: bool,
    presentation_dirty: Arc<AtomicBool>,
    render_bridge: RenderIpcBridge,
}

fn install_runner_storage_waker(wake: WakeSignal) {
    hiraku_storage::set_runtime_waker(Some(Arc::new(move || {
        wake.notify();
    })));
}

impl Plugin for EngineIpcRunnerPlugin {
    fn build(&self, app: &mut App) {
        let wake = app
            .world()
            .get_resource::<RunnerIpcChannel>()
            .expect("RunnerIpcChannel must be inserted before EngineIpcRunnerPlugin")
            .wake
            .clone();

        install_runner_storage_waker(wake);

        app.insert_resource(RunnerControlState::new(
            self.start_paused,
            Arc::clone(&self.presentation_dirty),
        ))
        .add_systems(
                First,
                drain_host_messages
                    .in_set(HirakuHostInput)
                    .before(bevy::time::TimeSystems),
            )
            .add_systems(
                Update,
                enforce_scene_clock_pause.before(RuntimePhase::Input),
            )
            .add_systems(
                Update,
                sync_runner_audio_pause.after(RuntimePhase::Animate),
            )
            .add_systems(
                Last,
                (
                    publish_runtime_status_and_exit,
                    idle_sleep_when_paused,
                )
                    .chain(),
            );

        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app
                .insert_resource(self.render_bridge.clone())
                .init_resource::<ExtractedCanvasTarget>()
                .init_resource::<SharedSurfaceExportState>()
                .add_systems(RenderStartup, send_runner_ready_on_startup)
                .add_systems(ExtractSchedule, extract_canvas_target)
                .add_systems(
                    Render,
                    export_canvas_to_shared_surface
                        .after(RenderSystems::Render)
                        .before(RenderSystems::Cleanup),
                );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn drain_host_messages(
    channel: Res<RunnerIpcChannel>,
    mut runner: ResMut<RunnerControlState>,
    status: Option<Res<RuntimeControlStatus>>,
    mut host_pause: Option<ResMut<HostPauseState>>,
    mut virtual_time: ResMut<Time<Virtual>>,
    mut tagged_control: MessageWriter<TaggedRuntimeControl>,
    mut step_frames: MessageWriter<RuntimeStepFrame>,
    mut stage_edits: MessageWriter<StageEditCommand>,
    mut pointers: MessageWriter<HirakuPointerInput>,
    mut scrolls: MessageWriter<HirakuScrollInput>,
    mut actions: MessageWriter<HirakuActionInput>,
    mut app_exit: MessageWriter<AppExit>,
) {
    if channel.shutdown_requested.load(Ordering::Acquire)
        || channel.disconnected.load(Ordering::Acquire)
    {
        app_exit.write(AppExit::Success);
        return;
    }

    let current_epoch = status
        .as_deref()
        .map_or(1, |s| s.project_epoch.max(1));

    let mut received_any = false;
    channel.urgent_host_message.store(false, Ordering::Release);
    while let Ok(msg) = channel.rx.try_recv() {
        received_any = true;
        match msg {
            HostToRunner::Hello { .. } | HostToRunner::AckFrame { .. } => {}
            HostToRunner::RuntimeControl {
                request_id,
                project_epoch,
                command,
            } => {
                if project_epoch == 0 {
                    bevy::log::warn!(
                        "Rejecting IPC RuntimeControl request_id={request_id} with invalid project_epoch=0"
                    );
                    continue;
                }
                tagged_control.write(TaggedRuntimeControl {
                    request_id,
                    project_epoch: Some(project_epoch),
                    control: convert_runtime_control(command),
                });
                runner.pending_control_frames = runner.pending_control_frames.max(4);
                runner.force_render_frames = runner.force_render_frames.max(8);
                runner.mark_presentation_dirty();
            }
            HostToRunner::StageEdit {
                project_epoch,
                command,
            } => {
                if project_epoch != 0 && project_epoch == current_epoch {
                    stage_edits.write(convert_stage_edit_command(command));
                    runner.force_render_frames = runner.force_render_frames.max(3);
                    runner.mark_presentation_dirty();
                }
            }
            HostToRunner::SetPaused(paused) => {
                runner.user_paused = paused;
                if !paused {
                    runner.step_frames_remaining = 0;
                    runner.force_render_frames = runner.force_render_frames.max(2);
                    runner.mark_presentation_dirty();
                }
            }
            HostToRunner::StepFrame => {
                if runner.user_paused {
                    runner.step_frames_remaining =
                        runner.step_frames_remaining.saturating_add(1);
                    runner.force_render_frames = runner.force_render_frames.max(2);
                    runner.mark_presentation_dirty();
                    step_frames.write(RuntimeStepFrame);
                }
            }
            HostToRunner::PointerInput {
                id,
                phase,
                normalized,
            } => {
                pointers.write(HirakuPointerInput {
                    pointer: HirakuPointerId::Pointer(id),
                    uv: Vec2::new(normalized[0], normalized[1]),
                    phase: match phase {
                        IpcPointerPhase::Move => HirakuPointerPhase::Move,
                        IpcPointerPhase::Press => HirakuPointerPhase::Press,
                        IpcPointerPhase::Release => HirakuPointerPhase::Release,
                        IpcPointerPhase::Cancel => HirakuPointerPhase::Cancel,
                        IpcPointerPhase::Reproject => HirakuPointerPhase::Reproject,
                    },
                });
                runner.force_render_frames = runner.force_render_frames.max(2);
                runner.mark_presentation_dirty();
            }
            HostToRunner::ScrollInput {
                unit,
                delta,
                normalized,
            } => {
                scrolls.write(HirakuScrollInput {
                    pointer: HirakuPointerId::Pointer(0),
                    uv: Vec2::new(normalized[0], normalized[1]),
                    delta: Vec2::new(delta[0], delta[1]),
                    unit: match unit {
                        IpcScrollUnit::Line => HirakuScrollUnit::Line,
                        IpcScrollUnit::Pixel => HirakuScrollUnit::Pixel,
                    },
                });
                runner.force_render_frames = runner.force_render_frames.max(2);
                runner.mark_presentation_dirty();
            }
            HostToRunner::ActionInput(action) => {
                actions.write(HirakuActionInput(match action {
                    IpcAction::NextDialogue => HirakuAction::NextDialogue,
                    IpcAction::Back => HirakuAction::Back,
                    IpcAction::Choice(index) => HirakuAction::Choice(index),
                    IpcAction::FastForwardHeld(held) => HirakuAction::FastForwardHeld(held),
                }));
                runner.force_render_frames = runner.force_render_frames.max(2);
                runner.mark_presentation_dirty();
            }
            HostToRunner::SurfaceImportFailed { generation, reason } => {
                if generation > runner.failed_generation {
                    if runner.recreate_attempts < MAX_SURFACE_RECREATE_ATTEMPTS {
                        runner.failed_generation = generation;
                        runner.force_shm_fallback = true;
                        runner.recreate_attempts = runner.recreate_attempts.saturating_add(1);
                        bevy::log::warn!(
                            "Host reported shared surface import failure for generation {generation} ({reason}); falling back to ShmFallback (attempt {})",
                            runner.recreate_attempts
                        );
                        runner.force_render_frames = runner.force_render_frames.max(4);
                        runner.mark_presentation_dirty();
                    } else {
                        let err_msg = format!(
                            "Shared viewport surface recovery exhausted after {} attempts (generation {generation}: {reason})",
                            runner.recreate_attempts
                        );
                        bevy::log::error!("{err_msg}");
                        let _ = channel.writer.send(&RunnerToHost::Error(err_msg));
                    }
                }
            }
            HostToRunner::Shutdown => {
                channel.shutdown_requested.store(true, Ordering::Release);
                app_exit.write(AppExit::Success);
                return;
            }
        }
    }

    if let Some(ref mut hp) = host_pause {
        hp.paused = runner.user_paused;
    }

    let status_seeking = status.as_deref().is_none_or(|s| {
        !s.ready
            || s.settling
            || s.seeking
            || matches!(s.restart, RestartState::Compiling | RestartState::Applying)
    });
    if runner.pending_control_frames > 0 {
        runner.pending_control_frames -= 1;
    }
    if status_seeking {
        runner.post_seek_settle_frames = 4;
    }
    let seek_unpause = runner.pending_control_frames > 0
        || status_seeking
        || runner.post_seek_settle_frames > 0;
    if !status_seeking && runner.pending_control_frames == 0 && runner.post_seek_settle_frames > 0 {
        runner.post_seek_settle_frames -= 1;
    }

    if runner.user_paused {
        if runner.step_frames_remaining > 0 {
            runner.step_frames_remaining -= 1;
            runner.stepping_this_frame = true;
            runner.effective_paused = false;
            runner.force_render_frames = runner.force_render_frames.max(2);
            virtual_time.set_max_delta(Duration::from_millis(16));
            virtual_time.unpause();
        } else if seek_unpause {
            runner.stepping_this_frame = false;
            runner.effective_paused = false;
            virtual_time.set_max_delta(Duration::from_millis(16));
            virtual_time.unpause();
            runner.force_render_frames = runner.force_render_frames.max(4);
        } else {
            runner.stepping_this_frame = false;
            runner.effective_paused = true;
            virtual_time.pause();
        }
    } else {
        runner.post_seek_settle_frames = 0;
        runner.stepping_this_frame = false;
        runner.effective_paused = false;
        virtual_time.set_max_delta(Duration::from_millis(250));
        virtual_time.unpause();
    }

    if received_any && !runner.effective_paused {
        runner.force_render_frames = runner.force_render_frames.max(2);
    }
}

fn convert_ipc_stage_target(target: IpcStageInspectTarget) -> StageInspectTarget {
    match target {
        IpcStageInspectTarget::Background => StageInspectTarget::Background,
        IpcStageInspectTarget::Character { id } => StageInspectTarget::Character { id },
        IpcStageInspectTarget::Picture { id } => StageInspectTarget::Picture { id },
        IpcStageInspectTarget::StageAnchor { id } => StageInspectTarget::StageAnchor { id },
        IpcStageInspectTarget::StageCamera => StageInspectTarget::StageCamera,
    }
}

fn convert_stage_target_to_ipc(target: &StageInspectTarget) -> IpcStageInspectTarget {
    match target {
        StageInspectTarget::Background => IpcStageInspectTarget::Background,
        StageInspectTarget::Character { id } => IpcStageInspectTarget::Character { id: id.clone() },
        StageInspectTarget::Picture { id } => IpcStageInspectTarget::Picture { id: id.clone() },
        StageInspectTarget::StageAnchor { id } => {
            IpcStageInspectTarget::StageAnchor { id: id.clone() }
        }
        StageInspectTarget::StageCamera => IpcStageInspectTarget::StageCamera,
    }
}

fn convert_stage_edit_command(cmd: IpcStageEditCommand) -> StageEditCommand {
    match cmd {
        IpcStageEditCommand::PickAt { request_id, uv } => {
            StageEditCommand::PickAt { request_id, uv }
        }
        IpcStageEditCommand::SetTransform2dOverride {
            target,
            position_norm,
            offset_px,
            scale,
            rotation_deg,
        } => StageEditCommand::SetTransform2dOverride {
            target: convert_ipc_stage_target(target),
            position_norm,
            offset_px,
            scale,
            rotation_deg,
        },
        IpcStageEditCommand::SetTransform3dOverride {
            target,
            world_pos,
            world_rot_quat,
            world_scale,
        } => StageEditCommand::SetTransform3dOverride {
            target: convert_ipc_stage_target(target),
            world_pos,
            world_rot_quat,
            world_scale,
        },
        IpcStageEditCommand::ClearTransformOverride { target } => {
            StageEditCommand::ClearTransformOverride {
                target: target.map(convert_ipc_stage_target),
            }
        }
        IpcStageEditCommand::SetEditOverlayFlags {
            show_3d_grid,
            show_3d_anchors,
        } => StageEditCommand::SetEditOverlayFlags {
            show_3d_grid,
            show_3d_anchors,
        },
    }
}

fn convert_stage_provenance_to_ipc(prov: &StageProvenance) -> IpcStageProvenance {
    IpcStageProvenance {
        script_path: prov.script_path.clone(),
        line: prov.line,
        span: prov.span,
        in_helper_call: prov.in_helper_call,
    }
}

fn convert_stage_element_to_ipc(elem: &StageInspectElement) -> IpcStageInspectElement {
    IpcStageInspectElement {
        target: convert_stage_target_to_ipc(&elem.target),
        label: elem.label.clone(),
        z_order: elem.z_order,
        is_3d: elem.is_3d,
        visible: elem.visible,
        has_override: elem.has_override,
        position_norm: elem.position_norm,
        stage_pos_px: elem.stage_pos_px,
        stage_rel_pct: elem.stage_rel_pct,
        offset_px: elem.offset_px,
        pivot_uv: elem.pivot_uv,
        bounds_uv: elem.bounds_uv,
        unrotated_bounds_uv: elem.unrotated_bounds_uv,
        quad_corners_uv: elem.quad_corners_uv,
        size_px: elem.size_px,
        scale: elem.scale,
        rotation_deg: elem.rotation_deg,
        world_pos: elem.world_pos,
        world_rot_quat: elem.world_rot_quat,
        world_scale: elem.world_scale,
        provenance: elem.provenance.as_ref().map(convert_stage_provenance_to_ipc),
        stage_asset_path: elem.stage_asset_path.clone(),
        camera_id: elem.camera_id.clone(),
        gizmo_pivot_3d: elem.gizmo_pivot_3d,
        drag_2d_inv_basis: elem.drag_2d_inv_basis,
    }
}

fn convert_stage_camera_3d_to_ipc(cam: &StageCamera3dSnapshot) -> IpcStageCamera3dSnapshot {
    IpcStageCamera3dSnapshot {
        view_proj: cam.view_proj,
        camera_pos: cam.camera_pos,
        fov_deg: cam.fov_deg,
    }
}

fn convert_stage_inspect_snapshot(
    snap: &StageInspectSnapshot,
    project_epoch: u64,
    control_request_id: u64,
) -> IpcStageInspectSnapshot {
    IpcStageInspectSnapshot {
        revision: snap.revision,
        project_epoch,
        control_request_id,
        canvas_size: snap.canvas_size,
        stage_uv_rect: snap.stage_uv_rect,
        camera_2d_inv_basis: snap.camera_2d_inv_basis,
        elements: snap
            .elements
            .iter()
            .map(convert_stage_element_to_ipc)
            .collect(),
        camera_3d: snap.camera_3d.as_ref().map(convert_stage_camera_3d_to_ipc),
        active_modal_ui: snap.active_modal_ui,
        has_interactive_screen: snap.has_interactive_screen,
        has_editable_stage_elements: snap.has_editable_stage_elements,
    }
}

fn convert_stage_pick_result(
    pick: &StagePickResult,
    project_epoch: u64,
    control_request_id: u64,
) -> IpcStagePickResult {
    IpcStagePickResult {
        request_id: pick.request_id,
        project_epoch,
        control_request_id,
        hit: pick.hit.as_ref().map(convert_stage_target_to_ipc),
    }
}

fn convert_seek_outcome_to_ipc(outcome: SeekOutcome) -> IpcSeekOutcome {
    match outcome {
        SeekOutcome::Arrived => IpcSeekOutcome::Arrived,
        SeekOutcome::BlockedByChoice => IpcSeekOutcome::BlockedByChoice,
        SeekOutcome::BlockedByModal => IpcSeekOutcome::BlockedByModal,
        SeekOutcome::Unreachable => IpcSeekOutcome::Unreachable,
        SeekOutcome::TimedOut => IpcSeekOutcome::TimedOut,
        SeekOutcome::Failed => IpcSeekOutcome::Failed,
    }
}

fn convert_runtime_control(cmd: IpcRuntimeControl) -> RuntimeControl {
    match cmd {
        IpcRuntimeControl::RestartSavedProject => RuntimeControl::RestartSavedProject,
        IpcRuntimeControl::SwitchProjectWithStorage { root, storage_root } => {
            RuntimeControl::SwitchProjectWithStorage { root, storage_root }
        }
        IpcRuntimeControl::PlayScript { path } => RuntimeControl::PlayScript { path },
        IpcRuntimeControl::PlayScriptAtLine { path, line } => {
            RuntimeControl::PlayScriptAtLine { path, line }
        }
        IpcRuntimeControl::RestartWithOverlay {
            overlay_files,
            overlay_redirects,
            overlay_deleted,
            entry_script,
            target_line,
        } => {
            let mut overlay = VfsOverlay::default();
            for (path, bytes) in overlay_files {
                overlay.insert_bytes(path, bytes);
            }
            for (path, target) in overlay_redirects {
                overlay.redirect_file(path, target);
            }
            for path in overlay_deleted {
                overlay.hide_path(path);
            }
            if target_line.is_some() {
                RuntimeControl::RestartWithOverlayAtLine {
                    overlay,
                    entry_script,
                    target_line,
                }
            } else {
                RuntimeControl::RestartWithOverlay {
                    overlay,
                    entry_script,
                }
            }
        }
    }
}

fn enforce_scene_clock_pause(
    runner: Res<RunnerControlState>,
    mut host_pause: Option<ResMut<HostPauseState>>,
    mut clock: Option<ResMut<Time<SceneClock>>>,
) {
    if let Some(ref mut hp) = host_pause {
        hp.paused = runner.user_paused;
    }
    if runner.effective_paused
        && let Some(ref mut clock) = clock
    {
        clock.context_mut().paused = true;
    }
}

fn sync_runner_audio_pause(
    mut commands: Commands,
    runner: Res<RunnerControlState>,
    mut sinks: Query<(
        Entity,
        &mut bevy::audio::PlaybackSettings,
        Option<&bevy::audio::AudioSink>,
        Has<RunnerPausedAudio>,
    )>,
) {
    use bevy::audio::AudioSinkPlayback;
    for (entity, mut settings, sink, owned) in &mut sinks {
        let already_paused = sink.map_or(settings.paused, AudioSinkPlayback::is_paused);
        if runner.user_paused && !already_paused {
            if let Some(sink) = sink {
                sink.pause();
            }
            settings.paused = true;
            commands.entity(entity).try_insert(RunnerPausedAudio);
        } else if !runner.user_paused && owned {
            if let Some(sink) = sink {
                sink.play();
            }
            settings.paused = false;
            commands.entity(entity).try_remove::<RunnerPausedAudio>();
        }
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct SentStageInspectState {
    project_epoch: u64,
    control_request_id: u64,
    revision: u64,
    was_seeking: bool,
}

#[allow(clippy::too_many_arguments)]
fn publish_runtime_status_and_exit(
    channel: Res<RunnerIpcChannel>,
    status: Option<Res<RuntimeControlStatus>>,
    canvas: Option<Res<HirakuCanvas>>,
    stage_inspect: Option<Res<StageInspectSnapshot>>,
    mut pick_results: MessageReader<StagePickResult>,
    mut switch_events: MessageReader<RuntimeProjectSwitchEvent>,
    (blend_space, rendering): (
        Option<Res<hiraku_engine::BlendSpace>>,
        Option<Res<hiraku_engine::RenderingSettings>>,
    ),
    (mut redraw_requests, mut image_events, mut font_events): (
        MessageReader<RequestRedraw>,
        MessageReader<AssetEvent<Image>>,
        MessageReader<AssetEvent<Font>>,
    ),
    mut runner: ResMut<RunnerControlState>,
    mut exit_requests: MessageReader<RuntimeExitRequested>,
    mut app_exit: MessageWriter<AppExit>,
    mut last_sent: Local<Option<IpcRuntimeStatus>>,
    mut last_sent_inspect: Local<SentStageInspectState>,
) {
    let saw_redraw = redraw_requests.read().count() > 0;
    let saw_image_upload = image_events.read().any(|ev| {
        matches!(
            ev,
            AssetEvent::Added { .. }
                | AssetEvent::Modified { .. }
                | AssetEvent::LoadedWithDependencies { .. }
        )
    });
    let saw_font = font_events.read().count() > 0;
    let saw_visual_settings_change = blend_space.as_ref().is_some_and(Res::is_changed)
        || rendering.as_ref().is_some_and(Res::is_changed);
    if saw_redraw || saw_image_upload || saw_font || saw_visual_settings_change {
        runner.mark_presentation_dirty();
        runner.force_render_frames = runner.force_render_frames.max(if saw_visual_settings_change {
            4
        } else if saw_font || saw_image_upload {
            3
        } else {
            2
        });
    }

    for switch_ev in switch_events.read() {
        match switch_ev {
            RuntimeProjectSwitchEvent::Applied {
                request_id,
                project_epoch,
                active_root,
                storage_root,
                entry_script,
                canvas_size,
            } => {
                runner.settled_project_epoch = *project_epoch;
                runner.settled_applied_request_id = *request_id;
                let _ = channel.writer.send(&RunnerToHost::ProjectApplied {
                    request_id: *request_id,
                    project_epoch: *project_epoch,
                    active_root: active_root.clone(),
                    storage_root: storage_root.clone(),
                    entry_script: entry_script.clone(),
                    canvas_size: *canvas_size,
                });
                runner.mark_presentation_dirty();
                runner.force_render_frames = runner.force_render_frames.max(4);
            }
            RuntimeProjectSwitchEvent::Failed {
                request_id,
                failed_project_epoch,
                active_project_epoch,
                active_root,
                active_storage_root,
                error,
                diagnostics,
            } => {
                let _ = channel.writer.send(&RunnerToHost::ProjectSwitchFailed {
                    request_id: *request_id,
                    failed_project_epoch: *failed_project_epoch,
                    active_project_epoch: *active_project_epoch,
                    active_root: active_root.clone(),
                    active_storage_root: active_storage_root.clone(),
                    error: error.clone(),
                    diagnostics: diagnostics
                        .iter()
                        .map(|d| IpcRuntimeDiagnostic {
                            path: d.path.clone(),
                            span: d.span.as_ref().map(|r| [r.start, r.end]),
                            line: d.line,
                            column: d.column,
                            message: d.message.clone(),
                        })
                        .collect(),
                });
            }
        }
    }

    for _ in exit_requests.read() {
        let _ = channel.writer.send(&RunnerToHost::ExitRequested);
    }

    let current_epoch = status
        .as_deref()
        .map_or(1, |s| s.project_epoch.max(1));
    let current_req_id = status.as_deref().map_or(0, |s| s.control_request_id);
    let status_seeking = status.as_deref().is_some_and(|s| {
        !s.ready
            || s.settling
            || s.seeking
            || matches!(s.restart, RestartState::Compiling | RestartState::Applying)
    });
    let seek_just_finished = last_sent_inspect.was_seeking && !status_seeking;
    last_sent_inspect.was_seeking = status_seeking;

    let mut answered_pick = false;
    for pick in pick_results.read() {
        answered_pick = true;
        let _ = channel.writer.send(&RunnerToHost::StagePickResult(
            convert_stage_pick_result(pick, current_epoch, current_req_id),
        ));
    }

    // Suppress per-frame `StageInspect` JSON serialization & IPC traffic during live gameplay
    // after the initial snapshot for `(current_epoch, current_req_id)`, while sending immediately
    // whenever paused, seeking finishes, project epoch / control request changes, or a pick query
    // is answered.
    let suppress_live_play_inspect = !runner.user_paused
        && !status_seeking
        && !seek_just_finished
        && !answered_pick
        && last_sent_inspect.project_epoch == current_epoch
        && last_sent_inspect.control_request_id == current_req_id
        && last_sent_inspect.revision > 0;

    if !suppress_live_play_inspect
        && let Some(inspect) = stage_inspect.as_deref()
        && inspect.revision > 0
        && (current_epoch, current_req_id, inspect.revision)
            != (
                last_sent_inspect.project_epoch,
                last_sent_inspect.control_request_id,
                last_sent_inspect.revision,
            )
        && channel
            .writer
            .send(&RunnerToHost::StageInspect(convert_stage_inspect_snapshot(
                inspect,
                current_epoch,
                current_req_id,
            )))
            .is_ok()
    {
        last_sent_inspect.project_epoch = current_epoch;
        last_sent_inspect.control_request_id = current_req_id;
        last_sent_inspect.revision = inspect.revision;
        runner.mark_presentation_dirty();
        runner.force_render_frames = runner.force_render_frames.max(2);
    }

    if let Some(status) = status.as_deref() {
        if runner.settled_project_epoch != current_epoch {
            runner.settled_project_epoch = current_epoch;
            runner.settled_applied_request_id = status.control_request_id;
        }
        // Advance `settled_applied_request_id` as soon as the control request has installed its
        // target story (`!status.seeking` and not in `Compiling`/`Applying`/`Failed`), even while
        // paused-settle quiescence (`status.settling`) is still running, so the very first frame
        // exported for Request N carries `applied_request_id == N` (never `N - 1` or `0`!).
        let request_installed = !status.seeking
            && !matches!(
                status.restart,
                RestartState::Compiling | RestartState::Applying | RestartState::Failed
            );
        if request_installed && runner.settled_applied_request_id != status.control_request_id {
            runner.settled_applied_request_id = status.control_request_id;
            runner.mark_presentation_dirty();
            runner.force_render_frames = runner.force_render_frames.max(2);
        }
        if !status.ready
            || status.settling
            || status.seeking
            || matches!(status.restart, RestartState::Compiling | RestartState::Applying)
        {
            runner.mark_presentation_dirty();
            runner.force_render_frames = runner.force_render_frames.max(4);
        }

        let snapshot = IpcRuntimeStatus {
            project_epoch: current_epoch,
            control_request_id: status.control_request_id,
            ready: status.ready,
            restart_state: match status.restart {
                RestartState::Idle => IpcRestartState::Idle,
                RestartState::Compiling => IpcRestartState::Compiling,
                RestartState::Applying => IpcRestartState::Applying,
                RestartState::Restarted => IpcRestartState::Restarted,
                RestartState::Failed => IpcRestartState::Failed,
            },
            current_script: status.current_script.clone(),
            current_line: status.current_line,
            last_error: status.last_error.clone(),
            diagnostics: status
                .diagnostics
                .iter()
                .map(|d| IpcRuntimeDiagnostic {
                    path: d.path.clone(),
                    span: d.span.as_ref().map(|r| [r.start, r.end]),
                    line: d.line,
                    column: d.column,
                    message: d.message.clone(),
                })
                .collect(),
            seek_active: status.seeking,
            seek_outcome: status.seek_outcome.map(convert_seek_outcome_to_ipc),
            settling: status.settling,
            settle_wait_reason: status.settle_wait_reason.clone(),
            canvas_size: canvas
                .as_deref()
                .map_or([0, 0], |c| [c.logical_size().x, c.logical_size().y]),
            render_size: canvas
                .as_deref()
                .map_or([0, 0], |c| [c.render_size().x, c.render_size().y]),
            render_scale: canvas.as_deref().map_or(1.0, HirakuCanvas::render_scale),
            paused: runner.user_paused,
            pending_count: 0,
        };

        if last_sent.as_ref() != Some(&snapshot)
            && channel
                .writer
                .send(&RunnerToHost::StatusUpdate(snapshot.clone()))
                .is_ok()
        {
            *last_sent = Some(snapshot);
        }
    }

    if channel.shutdown_requested.load(Ordering::Acquire)
        || channel.disconnected.load(Ordering::Acquire)
    {
        app_exit.write(AppExit::Success);
    }
}

fn idle_sleep_when_paused(
    channel: Res<RunnerIpcChannel>,
    canvas: Option<Res<HirakuCanvas>>,
    status: Option<Res<RuntimeControlStatus>>,
    mut deadlines: Option<ResMut<hiraku_engine::RuntimeRedrawDeadline>>,
    mut runner: ResMut<RunnerControlState>,
) {
    if let Some(deadlines) = deadlines.as_deref_mut()
        && let Some(new_dl) = deadlines.take()
    {
        runner.next_redraw_deadline = Some(
            runner
                .next_redraw_deadline
                .map_or(new_dl, |prev| prev.min(new_dl)),
        );
    }

    let now_platform = bevy::platform::time::Instant::now();
    if runner
        .next_redraw_deadline
        .is_some_and(|due| now_platform >= due)
    {
        runner.next_redraw_deadline = None;
        runner.mark_presentation_dirty();
        runner.force_render_frames = runner.force_render_frames.max(2);
    }

    runner.force_render_frames = runner.force_render_frames.saturating_sub(1);

    if channel.shutdown_requested.load(Ordering::Acquire)
        || channel.disconnected.load(Ordering::Acquire)
    {
        return;
    }

    let initialized = canvas.is_some() && status.as_deref().is_some_and(|s| s.ready);
    let busy = status.as_deref().is_none_or(|s| {
        !s.ready
            || s.settling
            || s.seeking
            || matches!(s.restart, RestartState::Compiling | RestartState::Applying)
    });
    if busy || !initialized {
        runner.last_play_frame_tick = None;
        return;
    }

    if runner.effective_paused {
        runner.last_play_frame_tick = None;
        if runner.force_render_frames == 0 {
            if channel.ack_state.lock().is_ok_and(|ack| {
                ack.should_wake_for_deferred_redraw()
                    || (runner.is_presentation_dirty()
                        && (ack.generation == 0
                            || (!ack.is_export_failed_terminally(ack.generation)
                                && ack.pick_free_slot(ack.generation).is_some()
                                && !ack.is_in_export_backoff_at(ack.generation, Instant::now()))))
            }) {
                return;
            }
            let max_sleep = Duration::from_millis(50);
            let sleep_dur = match runner.next_redraw_deadline {
                Some(due) => due
                    .checked_duration_since(bevy::platform::time::Instant::now())
                    .unwrap_or(Duration::ZERO)
                    .min(max_sleep),
                None => max_sleep,
            };
            if !sleep_dur.is_zero() {
                channel.wake.wait_timeout(sleep_dur);
            }
        }
        return;
    }

    // Playing (`!runner.effective_paused && !busy`):
    // 1. Backpressure-sleep when all shared-surface slots are occupied on the Host so MainWorld +
    //    RenderApp never wastefully render 2560x1440 frames on the GPU just to discard them. Wakes
    //    immediately when `AckFrame` frees a slot or an urgent host control/input message arrives.
    let backpressure_deadline = Instant::now() + PLAY_FRAME_INTERVAL;
    while !channel.shutdown_requested.load(Ordering::Acquire)
        && !channel.disconnected.load(Ordering::Acquire)
        && !channel.urgent_host_message.load(Ordering::Acquire)
    {
        let all_slots_in_flight = channel.ack_state.lock().is_ok_and(|ack| {
            ack.generation > 0
                && !ack.is_export_failed_terminally(ack.generation)
                && ack.pick_free_slot(ack.generation).is_none()
        });
        if !all_slots_in_flight {
            break;
        }
        let rem = backpressure_deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        channel.wake.wait_timeout(rem);
    }

    // 2. Pace normal gameplay frames to ~60fps (`16ms` target interval), waking early on discrete
    //    host control/action/click messages without letting `AckFrame` or mouse-hover `Move` events
    //    spin the runner above 60fps.
    if let Some(prev_tick) = runner.last_play_frame_tick {
        let target_due = prev_tick + PLAY_FRAME_INTERVAL;
        let deadline_cap = runner.next_redraw_deadline;
        while !channel.shutdown_requested.load(Ordering::Acquire)
            && !channel.disconnected.load(Ordering::Acquire)
            && !channel.urgent_host_message.load(Ordering::Acquire)
        {
            let now = Instant::now();
            if now >= target_due {
                break;
            }
            let mut rem = target_due.saturating_duration_since(now);
            if let Some(dl) = deadline_cap {
                let dl_rem = dl
                    .checked_duration_since(bevy::platform::time::Instant::now())
                    .unwrap_or(Duration::ZERO);
                if dl_rem.is_zero() {
                    break;
                }
                rem = rem.min(dl_rem);
            }
            channel.wake.wait_timeout(rem);
        }
    }
    runner.last_play_frame_tick = Some(Instant::now());
}

fn send_runner_ready_on_startup(
    render_device: Res<RenderDevice>,
    bridge: Res<RenderIpcBridge>,
) {
    if bridge.ready_sent.swap(true, Ordering::AcqRel) {
        return;
    }
    let backend = detect_preferred_backend(render_device.wgpu_device());
    let _ = bridge.writer.send(&RunnerToHost::Ready {
        pid: std::process::id(),
        backend,
    });
}

fn extract_canvas_target(
    canvas: Extract<Option<Res<HirakuCanvas>>>,
    status: Extract<Option<Res<RuntimeControlStatus>>>,
    runner: Extract<Res<RunnerControlState>>,
    mut extracted: ResMut<ExtractedCanvasTarget>,
) {
    extracted.project_epoch = status
        .as_ref()
        .as_ref()
        .map_or(1, |s| s.project_epoch.max(1));
    let status_applied_id = status.as_ref().as_ref().and_then(|s| {
        (!s.seeking
            && !matches!(
                s.restart,
                RestartState::Compiling | RestartState::Applying | RestartState::Failed
            ))
        .then_some(s.control_request_id)
    });
    extracted.applied_request_id = status_applied_id.unwrap_or(runner.settled_applied_request_id);
    extracted.failed_generation = runner.failed_generation;
    extracted.force_shm_fallback = runner.force_shm_fallback;
    extracted.recreate_attempts = runner.recreate_attempts;
    if let Some(canvas) = canvas.as_ref() {
        extracted.image_id = Some(canvas.image.id());
        extracted.logical_size = canvas.logical_size();
        extracted.render_scale = canvas.render_scale();
        extracted.should_publish = !runner.effective_paused
            || runner.stepping_this_frame
            || runner.force_render_frames > 0
            || runner.is_presentation_dirty();
    } else {
        extracted.image_id = None;
        extracted.logical_size = UVec2::ZERO;
        extracted.render_scale = 1.0;
        extracted.should_publish = false;
    }
}

fn is_gpu_poll_complete(res: Result<wgpu::PollStatus, wgpu::PollError>) -> bool {
    matches!(
        res,
        Ok(wgpu::PollStatus::WaitSucceeded | wgpu::PollStatus::QueueEmpty)
    )
}

fn export_canvas_to_shared_surface(
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    extracted: Res<ExtractedCanvasTarget>,
    bridge: Res<RenderIpcBridge>,
    mut state: ResMut<SharedSurfaceExportState>,
) {
    if !bridge.ready_sent.swap(true, Ordering::AcqRel) {
        let backend = detect_preferred_backend(render_device.wgpu_device());
        let _ = bridge.writer.send(&RunnerToHost::Ready {
            pid: std::process::id(),
            backend,
        });
    }

    // Non-blocking poll up front so completed zero-copy GPU copy callbacks fire promptly.
    let _ = render_device.poll(PollType::Poll);

    let Some(image_id) = extracted.image_id else {
        return;
    };
    let Some(gpu_image) = gpu_images.get(image_id) else {
        return;
    };

    let src_size = gpu_image.texture_descriptor.size;
    let width = src_size.width;
    let height = src_size.height;
    if width == 0 || height == 0 {
        return;
    }

    let wgpu_device = render_device.wgpu_device();
    let min_failed_gen = extracted.failed_generation;
    let force_shm = extracted.force_shm_fallback;
    let recovery_recreate = state.generation > 0 && min_failed_gen >= state.generation;
    let needs_recreate =
        state.slots.is_none() || state.width != width || state.height != height || recovery_recreate;
    if needs_recreate {
        if state.slots.is_some() {
            // Drain any in-flight zero-copy GPU blits referencing the previous surface generation
            // before dropping its textures or advancing `ack_state.generation`.
            let _ = render_device.poll(PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(2)),
            });
        }
        let alloc_res = if force_shm {
            ExportedSharedSurface::create_triple_buffered_shm_fallback(
                wgpu_device,
                width,
                height,
                SharedPixelFormat::Rgba8UnormSrgb,
            )
        } else {
            ExportedSharedSurface::create_triple_buffered(
                wgpu_device,
                width,
                height,
                SharedPixelFormat::Rgba8UnormSrgb,
            )
        };
        match alloc_res {
            Ok(triple) => {
                let next_gen = state
                    .generation
                    .max(min_failed_gen)
                    .wrapping_add(1)
                    .max(1);
                let logical_size = if extracted.logical_size.x > 0 && extracted.logical_size.y > 0 {
                    [extracted.logical_size.x, extracted.logical_size.y]
                } else {
                    [width, height]
                };
                let render_scale = if extracted.render_scale.is_finite() && extracted.render_scale > 0.0 {
                    extracted.render_scale
                } else {
                    1.0
                };
                let msg = RunnerToHost::SurfaceSet {
                    generation: next_gen,
                    width,
                    height,
                    logical_size,
                    render_scale,
                    format: SharedPixelFormat::Rgba8UnormSrgb,
                    slots: std::array::from_fn(|i| triple[i].handle().clone()),
                };
                if let Err(err) = bridge.writer.send_surface_set(&msg, &triple) {
                    bevy::log::warn!("IPC runner failed to send SurfaceSet: {err}");
                    return;
                }
                state.generation = next_gen;
                state.width = width;
                state.height = height;
                state.slots = Some(triple);
                state.last_published_generation = 0;
                if let Ok(mut ack) = bridge.ack_state.lock() {
                    ack.reset_for_generation(next_gen);
                }
            }
            Err(err) => {
                let err_msg = format!(
                    "failed to allocate {width}x{height} shared GPU surfaces: {err}"
                );
                bevy::log::error!("{err_msg}");
                let _ = bridge.writer.send(&RunnerToHost::Error(err_msg));
                return;
            }
        }
    }

    let Some(slots) = state.slots.as_ref() else {
        return;
    };

    // Only the render system publishes. The reader can release slots while the GPU runs.
    let back_slot = {
        let Ok(mut ack) = bridge.ack_state.lock() else {
            return;
        };
        if ack.is_export_failed_terminally(state.generation) {
            return;
        }
        let now = Instant::now();
        if ack.is_in_export_backoff_at(state.generation, now) {
            return;
        }
        let must_publish_initial = state.last_published_generation != state.generation;
        let deferred_redraw = ack.has_pending_redraw(state.generation);
        let export_retry_due = ack.is_export_retry_due_at(state.generation, now);
        if !extracted.should_publish && !must_publish_initial && !deferred_redraw && !export_retry_due
        {
            return;
        }
        let Some(slot) = ack.pick_free_slot(state.generation) else {
            ack.note_redraw_deferred(state.generation);
            return;
        };
        slot
    };
    let dst_surface = &slots[back_slot];

    let mut encoder = render_device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("hiraku_ipc_canvas_blit"),
    });
    encoder.copy_texture_to_texture(
        gpu_image.texture.as_image_copy(),
        dst_surface.texture().as_image_copy(),
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );

    let next_frame_seq = state.frame_seq.wrapping_add(1).max(1);
    let slot = back_slot as u8;
    let logical_size = if extracted.logical_size.x > 0 && extracted.logical_size.y > 0 {
        [extracted.logical_size.x, extracted.logical_size.y]
    } else {
        [width, height]
    };
    let render_scale = if extracted.render_scale.is_finite() && extracted.render_scale > 0.0 {
        extracted.render_scale
    } else {
        1.0
    };
    let frame = RunnerToHost::FrameReady {
        generation: state.generation,
        slot,
        width,
        height,
        logical_size,
        render_scale,
        frame_seq: next_frame_seq,
        project_epoch: extracted.project_epoch.max(1),
        applied_request_id: extracted.applied_request_id,
    };

    if dst_surface.backend().is_zero_copy() {
        // Zero-copy GPU path (`IOSurface`, DX12 shared handle, Vulkan external FD):
        // Mark the slot in-flight before submitting, then deliver `FrameReady` asynchronously via
        // `on_submitted_work_done` without blocking `RenderApp` in `PollType::Wait`.
        if !bridge
            .ack_state
            .lock()
            .is_ok_and(|mut ack| ack.mark_published(state.generation, slot, next_frame_seq))
        {
            return;
        }
        let Ok(ticket) = bridge
            .publish_queue
            .lock()
            .map(|mut q| q.reserve_ticket())
        else {
            if let Ok(mut ack) = bridge.ack_state.lock() {
                ack.record_ack(state.generation, slot, next_frame_seq);
            }
            return;
        };

        bridge.presentation_dirty.store(false, Ordering::Release);
        state.frame_seq = next_frame_seq;
        state.last_published_generation = state.generation;

        bridge.in_flight_exports.fetch_add(1, Ordering::AcqRel);
        let mut cb_guard = ZeroCopyCallbackGuard {
            ticket,
            generation: state.generation,
            slot,
            frame_seq: next_frame_seq,
            completed: false,
            in_flight: Arc::clone(&bridge.in_flight_exports),
            publish_queue: Arc::clone(&bridge.publish_queue),
            writer: bridge.writer.clone(),
            ack_state: Arc::clone(&bridge.ack_state),
            presentation_dirty: Arc::clone(&bridge.presentation_dirty),
            wake: bridge.wake.clone(),
        };

        render_queue.submit([encoder.finish()]);
        render_queue.on_submitted_work_done(move || {
            cb_guard.complete(frame);
        });
        bridge.gpu_poller.notify_submitted(wgpu_device);
        return;
    }

    // `ShmFallback` path: synchronously wait for the texture blit and copy into shared memory.
    let submission_index = render_queue.submit([encoder.finish()]);
    let poll_result = render_device.poll(PollType::Wait {
        submission_index: Some(submission_index),
        timeout: Some(Duration::from_secs(5)),
    });
    if !is_gpu_poll_complete(poll_result) {
        bevy::log::warn!("IPC runner could not confirm GPU copy completion for slot {back_slot}");
        let exhausted = bridge
            .ack_state
            .lock()
            .is_ok_and(|mut ack| ack.note_export_failure(state.generation));
        if exhausted {
            let err_msg = format!(
                "Shared viewport GPU copy completion failed after {MAX_CONSECUTIVE_EXPORT_FAILURES} consecutive attempts (generation {})",
                state.generation
            );
            bevy::log::error!("{err_msg}");
            let _ = bridge.writer.send(&RunnerToHost::Error(err_msg));
        }
        return;
    }
    if let Err(err) = dst_surface.sync_to_shared_memory(wgpu_device, &render_queue) {
        bevy::log::warn!("IPC runner ShmFallback sync failed: {err}");
        let exhausted = bridge
            .ack_state
            .lock()
            .is_ok_and(|mut ack| ack.note_export_failure(state.generation));
        if exhausted {
            let err_msg = format!(
                "Shared viewport ShmFallback synchronization failed after {MAX_CONSECUTIVE_EXPORT_FAILURES} consecutive attempts (generation {}): {err}",
                state.generation
            );
            bevy::log::error!("{err_msg}");
            let _ = bridge.writer.send(&RunnerToHost::Error(err_msg));
        }
        return;
    }

    // Install the lease before sending so even an immediate ACK can release it.
    if !bridge
        .ack_state
        .lock()
        .is_ok_and(|mut ack| ack.mark_published(state.generation, slot, next_frame_seq))
    {
        return;
    }

    if let Err(err) = bridge.writer.send(&frame) {
        let exhausted = bridge
            .ack_state
            .lock()
            .is_ok_and(|mut ack| ack.release_unpublished(state.generation, slot, next_frame_seq));
        if exhausted {
            let err_msg = format!(
                "Shared viewport FrameReady delivery failed after {MAX_CONSECUTIVE_EXPORT_FAILURES} consecutive attempts (generation {}): {err}",
                state.generation
            );
            bevy::log::error!("{err_msg}");
            let _ = bridge.writer.send(&RunnerToHost::Error(err_msg));
        }
        bevy::log::warn!("IPC runner failed to send FrameReady: {err}");
        return;
    }
    bridge.presentation_dirty.store(false, Ordering::Release);
    state.frame_seq = next_frame_seq;
    state.last_published_generation = state.generation;
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;
    use hiraku_ipc::IpcServer;

    #[test]
    fn third_frame_waits_for_an_exact_slot_ack_before_reuse() {
        let mut ack = SharedAckState::default();
        assert_eq!(ack.pick_free_slot(0), None);
        assert!(!ack.mark_published(0, 0, 1));
        ack.reset_for_generation(1);
        assert_eq!(ack.pick_free_slot(2), None);
        assert!(!ack.mark_published(2, 0, 1));
        assert!(!ack.mark_published(1, 3, 1));

        // No ACKs between frames 1, 2, 3 and 4. None of the 3 slots may be overwritten.
        assert_eq!(ack.pick_free_slot(1), Some(0));
        assert!(ack.mark_published(1, 0, 1));
        assert_eq!(ack.pick_free_slot(1), Some(1));
        assert!(ack.mark_published(1, 1, 2));
        assert_eq!(ack.pick_free_slot(1), Some(2));
        assert!(ack.mark_published(1, 2, 3));
        assert_eq!(ack.pick_free_slot(1), None);
        ack.note_redraw_deferred(1);
        assert!(!ack.mark_published(1, 0, 4));
        assert!(ack.has_pending_redraw(1));
        assert!(!ack.has_pending_redraw(2));
        assert!(!ack.should_wake_for_deferred_redraw());
        assert!(!ack.record_ack(1, 3, 1));
        assert!(!ack.record_ack(1, 0, 2));
        assert_eq!(ack.pick_free_slot(1), None);

        assert!(ack.record_ack(1, 0, 1));
        assert!(!ack.record_ack(1, 0, 1));
        assert!(ack.should_wake_for_deferred_redraw());
        assert_eq!(ack.pick_free_slot(1), Some(0));
        assert!(ack.mark_published(1, 0, 4));
        assert!(!ack.has_pending_redraw(1));
        assert!(!ack.record_ack(1, 0, 1));
        assert_eq!(ack.pick_free_slot(1), None);

        ack.note_redraw_deferred(1);
        ack.reset_for_generation(2);
        ack.note_redraw_deferred(1);
        assert!(!ack.has_pending_redraw(2));
        assert_eq!(ack.pick_free_slot(2), Some(0));
        assert!(ack.mark_published(2, 0, 4));
        assert!(!ack.record_ack(1, 0, 4));
        assert_eq!(ack.pick_free_slot(2), Some(1));
        ack.note_redraw_deferred(2);
        ack.reset();
        assert_eq!(ack.pick_free_slot(2), None);
        assert_eq!(ack.pick_free_slot(0), None);
        assert!(!ack.has_pending_redraw(0));
        assert!(!ack.record_ack(2, 0, 4));
        ack.reset_for_generation(1);
        assert_eq!(ack.pick_free_slot(1), Some(0));
    }

    #[test]
    fn failed_send_rolls_back_only_the_matching_lease_and_retries() {
        let t0 = Instant::now();
        let mut ack = SharedAckState::default();
        ack.reset_for_generation(4);
        assert!(ack.mark_published(4, 0, 10));
        assert!(ack.mark_published(4, 1, 11));
        assert!(ack.mark_published(4, 2, 12));
        ack.release_unpublished_at(3, 1, 11, t0);
        ack.release_unpublished_at(4, 1, 9, t0);
        assert_eq!(ack.pick_free_slot(4), None);
        assert!(!ack.has_pending_redraw(4));
        ack.release_unpublished_at(4, 1, 11, t0);
        assert!(!ack.has_pending_redraw(4));
        assert!(ack.is_in_export_backoff_at(4, t0));
        assert!(!ack.should_wake_for_deferred_redraw_at(t0));
        let due = t0 + Duration::from_millis(EXPORT_RETRY_BASE_BACKOFF_MS);
        assert!(!ack.is_in_export_backoff_at(4, due));
        assert!(ack.should_wake_for_deferred_redraw_at(due));
        assert_eq!(ack.pick_free_slot(4), Some(1));
        assert!(ack.mark_published(4, 1, 11));
        assert!(!ack.is_in_export_backoff_at(4, due));
        assert!(!ack.is_export_retry_due_at(4, due));
        assert!(ack.record_ack(4, 1, 11));
        assert!(!ack.should_wake_for_deferred_redraw_at(due));
        assert!(ack.record_ack(4, 0, 10));
        assert!(ack.record_ack(4, 2, 12));
        assert_eq!(ack.pick_free_slot(4), Some(2));
    }

    #[test]
    fn zero_copy_publish_queue_preserves_strict_fifo_order_across_out_of_order_completions() {
        let mk_frame = |slot, frame_seq| RunnerToHost::FrameReady {
            generation: 1,
            slot,
            width: 2560,
            height: 1440,
            logical_size: [1280, 720],
            render_scale: 2.0,
            frame_seq,
            project_epoch: 1,
            applied_request_id: 0,
        };
        let mut q = ZeroCopyPublishQueue::default();
        let t0 = q.reserve_ticket();
        let t1 = q.reserve_ticket();
        let t2 = q.reserve_ticket();

        // Ticket 1 completes before Ticket 0: must hold until Ticket 0 completes or cancels.
        assert!(q.complete_ticket(t1, mk_frame(1, 2)).is_empty());
        // Ticket 0 completes: drains [Ticket 0, Ticket 1] in strict FIFO order.
        assert_eq!(
            q.complete_ticket(t0, mk_frame(0, 1)),
            vec![mk_frame(0, 1), mk_frame(1, 2)]
        );
        // Ticket 2 completes normally.
        assert_eq!(q.complete_ticket(t2, mk_frame(2, 3)), vec![mk_frame(2, 3)]);

        // Cancelled head ticket unblocks ready trailing tickets cleanly.
        let t3 = q.reserve_ticket();
        let t4 = q.reserve_ticket();
        assert!(q.complete_ticket(t4, mk_frame(0, 5)).is_empty());
        assert_eq!(q.cancel_ticket(t3), vec![mk_frame(0, 5)]);
    }

    #[test]
    fn persistent_export_failures_apply_bounded_backoff_and_do_not_bypass_paused_idle_sleep() {
        let mut ack = SharedAckState::default();
        ack.reset_for_generation(1);
        let mut now = Instant::now();

        let expected_delays_ms = [50, 100, 200, 400, 800, 1_000, 1_000];
        for expected_ms in expected_delays_ms {
            assert!(!ack.note_export_failure_at(1, now));
            assert!(!ack.is_export_failed_terminally(1));
            assert!(!ack.has_pending_redraw(1));
            assert!(ack.is_in_export_backoff_at(1, now));
            assert!(
                !ack.should_wake_for_deferred_redraw_at(now),
                "paused idle sleep must not be bypassed immediately after export failure"
            );

            let just_before_due = now + Duration::from_millis(expected_ms - 1);
            assert!(ack.is_in_export_backoff_at(1, just_before_due));
            assert!(!ack.should_wake_for_deferred_redraw_at(just_before_due));

            let at_due = now + Duration::from_millis(expected_ms);
            assert!(!ack.is_in_export_backoff_at(1, at_due));
            assert!(ack.is_export_retry_due_at(1, at_due));
            assert!(ack.should_wake_for_deferred_redraw_at(at_due));
            now = at_due;
        }

        // Failure #8 reaches `MAX_CONSECUTIVE_EXPORT_FAILURES`: emits terminal exhaustion once
        // and stops all further background retry wakeups!
        assert!(ack.note_export_failure_at(1, now));
        assert!(ack.is_export_failed_terminally(1));
        assert!(!ack.note_export_failure_at(1, now));
        assert!(!ack.is_in_export_backoff_at(1, now));
        assert!(!ack.is_export_retry_due_at(1, now + Duration::from_secs(10)));
        assert!(!ack.should_wake_for_deferred_redraw_at(now + Duration::from_secs(10)));

        // Successful publish resets backoff and terminal flag immediately.
        assert!(ack.mark_published(1, 0, 1));
        assert!(!ack.is_export_failed_terminally(1));
        assert!(!ack.is_in_export_backoff_at(1, now));
        assert!(!ack.is_export_retry_due_at(1, now));
        assert!(!ack.note_export_failure_at(1, now));
        let after_reset_due = now + Duration::from_millis(EXPORT_RETRY_BASE_BACKOFF_MS);
        assert!(ack.is_in_export_backoff_at(1, now + Duration::from_millis(49)));
        assert!(ack.is_export_retry_due_at(1, after_reset_due));

        // New surface generation also resets backoff & terminal state.
        ack.reset_for_generation(2);
        assert!(!ack.is_export_failed_terminally(2));
        assert!(!ack.is_in_export_backoff_at(2, now));
        assert!(!ack.is_export_retry_due_at(2, now));
        assert!(!ack.should_wake_for_deferred_redraw_at(after_reset_due));
    }

    #[test]
    fn frame_ready_requires_completed_gpu_wait() {
        use wgpu::{PollError, PollStatus};

        assert!(is_gpu_poll_complete(Ok(PollStatus::WaitSucceeded)));
        assert!(is_gpu_poll_complete(Ok(PollStatus::QueueEmpty)));
        assert!(!is_gpu_poll_complete(Ok(PollStatus::Poll)));
        assert!(!is_gpu_poll_complete(Err(PollError::Timeout)));
        assert!(!is_gpu_poll_complete(Err(PollError::WrongSubmissionIndex(
            2, 1
        ))));
    }

    #[test]
    fn convert_runtime_control_rebuilds_vfs_overlay_and_seek_line() {
        let mut files = BTreeMap::new();
        files.insert("startup.hks".to_string(), b"log(\"hi\")\n".to_vec());
        let mut redirects = BTreeMap::new();
        redirects.insert("textures/bg.png".to_string(), PathBuf::from("/tmp/bg.png"));

        let cmd = convert_runtime_control(IpcRuntimeControl::RestartWithOverlay {
            overlay_files: files.clone(),
            overlay_redirects: redirects.clone(),
            overlay_deleted: BTreeSet::from(["scripts/old.hks".into()]),
            entry_script: Some("startup.hks".into()),
            target_line: None,
        });
        match cmd {
            RuntimeControl::RestartWithOverlay {
                overlay,
                entry_script,
            } => {
                assert_eq!(entry_script.as_deref(), Some("startup.hks"));
                assert!(overlay.deleted.contains("scripts/old.hks"));
                assert_eq!(
                    overlay.files.get("startup.hks"),
                    Some(&b"log(\"hi\")\n".to_vec())
                );
                assert_eq!(
                    overlay.redirects.get("textures/bg.png"),
                    Some(&PathBuf::from("/tmp/bg.png"))
                );
            }
            other => panic!("expected RestartWithOverlay, got {other:?}"),
        }

        let seek_cmd = convert_runtime_control(IpcRuntimeControl::RestartWithOverlay {
            overlay_files: files,
            overlay_redirects: redirects,
            overlay_deleted: BTreeSet::from(["startup.hks".into(), "textures/bg.png".into()]),
            entry_script: Some("startup.hks".into()),
            target_line: Some(12),
        });
        match seek_cmd {
            RuntimeControl::RestartWithOverlayAtLine {
                overlay,
                entry_script,
                target_line,
            } => {
                assert_eq!(entry_script.as_deref(), Some("startup.hks"));
                assert_eq!(target_line, Some(12));
                assert!(overlay.files.is_empty());
                assert!(overlay.redirects.is_empty());
                assert!(overlay.deleted.contains("startup.hks"));
                assert!(overlay.deleted.contains("textures/bg.png"));
            }
            other => panic!("expected RestartWithOverlayAtLine, got {other:?}"),
        }
    }

    #[test]
    fn deleted_only_overlay_survives_local_ipc_and_conversion() {
        let server = IpcServer::bind_local().unwrap();
        let endpoint = server.endpoint().clone();
        let runner = std::thread::spawn(move || {
            let mut conn = IpcConnection::connect(&endpoint).unwrap();
            conn.recv_message::<HostToRunner>().unwrap()
        });
        let mut host = server.accept().unwrap();
        let deleted = BTreeSet::from(["scripts/old.hks".into(), "textures/bg.png".into()]);
        host.send_message(&HostToRunner::RuntimeControl {
            request_id: 1,
            project_epoch: 1,
            command: IpcRuntimeControl::RestartWithOverlay {
                overlay_files: BTreeMap::new(),
                overlay_redirects: BTreeMap::new(),
                overlay_deleted: deleted.clone(),
                entry_script: None,
                target_line: None,
            },
        })
        .unwrap();
        let HostToRunner::RuntimeControl { command: cmd, .. } = runner.join().unwrap() else {
            panic!("expected RuntimeControl");
        };
        let RuntimeControl::RestartWithOverlay { overlay, .. } = convert_runtime_control(cmd)
        else {
            panic!("expected RestartWithOverlay");
        };
        assert_eq!(overlay.deleted, deleted);
        assert!(overlay.files.is_empty());
        assert!(overlay.redirects.is_empty());
        assert!(!overlay.is_empty());
    }

    #[test]
    fn hello_handshake_validates_protocol_version_and_token() {
        let token = "secret-token-123".to_string();

        // 1. Valid Hello succeeds.
        {
            let server = IpcServer::bind_local().expect("bind local IPC server");
            let ep = server.endpoint().clone();
            let tok_ok = token.clone();
            let client_handle = std::thread::spawn(move || {
                let mut client = IpcConnection::connect(&ep).expect("connect client");
                perform_hello_handshake(&mut client, &tok_ok)
            });
            let mut host = server.accept().expect("accept valid client");
            host.send_message(&HostToRunner::Hello {
                protocol_version: IPC_PROTOCOL_VERSION,
                token: token.clone(),
            })
            .expect("send valid hello");
            assert!(client_handle.join().expect("join").is_ok());
        }

        // 2. Wrong token is rejected.
        {
            let server = IpcServer::bind_local().expect("bind local IPC server 2");
            let ep2 = server.endpoint().clone();
            let tok_bad = token.clone();
            let client_handle = std::thread::spawn(move || {
                let mut client = IpcConnection::connect(&ep2).expect("connect client 2");
                perform_hello_handshake(&mut client, &tok_bad)
            });
            let mut host2 = server.accept().expect("accept bad-token client");
            host2
                .send_message(&HostToRunner::Hello {
                    protocol_version: IPC_PROTOCOL_VERSION,
                    token: "wrong-token".into(),
                })
                .expect("send bad-token hello");
            assert!(client_handle.join().expect("join").is_err());
        }

        // 3. Protocol version mismatch is rejected.
        {
            let server = IpcServer::bind_local().expect("bind local IPC server 3");
            let ep3 = server.endpoint().clone();
            let tok_ver = token.clone();
            let client_handle = std::thread::spawn(move || {
                let mut client = IpcConnection::connect(&ep3).expect("connect client 3");
                perform_hello_handshake(&mut client, &tok_ver)
            });
            let mut host3 = server.accept().expect("accept bad-version client");
            host3
                .send_message(&HostToRunner::Hello {
                    protocol_version: IPC_PROTOCOL_VERSION + 99,
                    token: "secret-token-123".into(),
                })
                .expect("send bad-version hello");
            assert!(client_handle.join().expect("join").is_err());
        }
    }

    #[test]
    fn runner_log_plugin_enables_info_and_flushing_fmt_layer() {
        let plugin = runner_log_plugin();
        assert_eq!(plugin.level, Level::INFO);
        assert_eq!(plugin.filter, DEFAULT_FILTER);

        let mut app = App::new();
        assert!((plugin.fmt_layer)(&mut app).is_some());

        // Exercise FlushingStdout MakeWriter directly to verify locking + flushing works cleanly.
        use tracing_subscriber::fmt::MakeWriter;
        let mut writer = FlushingStdout.make_writer();
        writer.flush().expect("flush stdout writer");
    }

    fn block_on_future<F: std::future::Future>(fut: F) -> F::Output {
        let mut fut = std::pin::pin!(fut);
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        loop {
            if let std::task::Poll::Ready(val) = fut.as_mut().poll(&mut cx) {
                return val;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
    }

    fn create_test_host_wgpu_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = block_on_future(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .ok()?;
        block_on_future(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("hiraku_runner_test_host_device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
        }))
        .ok()
    }

    fn sample_shared_surface_center_rgb(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        format: SharedPixelFormat,
        handle: &hiraku_ipc::SharedSurfaceHandle,
    ) -> [u8; 3] {
        let imported =
            hiraku_ipc::ImportedSharedSurface::open(device, width, height, format, handle)
                .expect("import shared surface in host test");
        if !imported.backend().is_zero_copy() {
            imported
                .sync_from_shared_memory(queue)
                .expect("sync SHM fallback surface");
        }
        let bytes_per_row = ((width * 4) + 255) & !255;
        let buffer_size = u64::from(bytes_per_row) * u64::from(height);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hiraku_runner_test_readback"),
            size: buffer_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("hiraku_runner_test_readback_enc"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: imported.texture(),
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(std::iter::once(encoder.finish()));
        let slice = readback.slice(..);
        let (tx, rx) = crossbeam_channel::bounded(1);
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .expect("map callback")
            .expect("map shared surface readback");
        let mapped = slice.get_mapped_range().expect("mapped range");
        let cx = (width as usize) / 2;
        let cy = (height as usize) / 2;
        let offset = cy * (bytes_per_row as usize) + cx * 4;
        let rgb = [mapped[offset], mapped[offset + 1], mapped[offset + 2]];
        drop(mapped);
        readback.unmap();
        rgb
    }

    fn write_test_texture(proj_root: &std::path::Path, texture_id: &str, rgba: [u8; 4]) {
        let slug = texture_id.replace('/', "_");
        let tex_dir = proj_root.join("textures");
        std::fs::create_dir_all(&tex_dir).expect("create textures dir");
        let png_name = format!("{slug}.png");
        let img = image::RgbaImage::from_pixel(32, 32, image::Rgba(rgba));
        img.save(tex_dir.join(&png_name))
            .expect("write solid test png");
        std::fs::write(
            tex_dir.join(format!("{slug}.texture.hson")),
            format!(".{{ name: \"{texture_id}\", image: \"{png_name}\" }}\n"),
        )
        .expect("write texture descriptor");
    }

    static RUNNER_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn headless_paused_runner_settles_non_black_frames_on_boot_switch_and_play() {
        let _guard = RUNNER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let Some((host_device, host_queue)) = create_test_host_wgpu_device() else {
            return;
        };

        struct TempDirGuard(PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let base = TempDirGuard(
            std::env::temp_dir().join(format!("hiraku-paused-boot-test-{}", std::process::id())),
        );
        let proj_a = base.0.join("proj_a");
        let temp_a = base.0.join("temp_a");
        let proj_b = base.0.join("proj_b");
        let temp_b = base.0.join("temp_b");
        std::fs::create_dir_all(proj_a.join("ui")).unwrap();
        std::fs::create_dir_all(proj_a.join("fonts")).unwrap();
        std::fs::create_dir_all(&temp_a).unwrap();
        std::fs::create_dir_all(proj_b.join("fonts")).unwrap();
        std::fs::create_dir_all(&temp_b).unwrap();

        // Project A: async profile.read + composition capture/reveal fade + ui.open(@ui.title.main)
        write_test_texture(&proj_a, "images/red_bg", [235, 24, 24, 255]);
        std::fs::write(
            proj_a.join("settings.hson"),
            ".{ canvasSize: (320, 180), startup: \"startup.hks\" }\n",
        )
        .unwrap();
        std::fs::write(
            proj_a.join("ui/title.hks"),
            "@:context(modal: Modal<Unit, String>)\n\
             global fn main() -> UiNode {\n\
                 box {\n\
                     image(\"images/red_bg\").fill()\n\
                     button { text(\"Start\").fontSize(18).color(1.0, 1.0, 1.0, 1.0) }\n\
                         .position(.pct(5), .pct(5))\n\
                         .size(80, 28)\n\
                         .onClick { modal.close(\"start\"); () }\n\
                 }\n\
             }\n",
        )
        .unwrap();
        std::fs::write(
            proj_a.join("startup.hks"),
            "let saved = profile.read<String>(\"lang\")\n\
             if saved == null { profile.write(\"lang\", \"en\") }\n\
             scene.captureComposition().await()\n\
             scene.picture(\"bg\", \"images/red_bg\").at(.rel(50, 50)).size(320, 180).layer(1).tint(255, 255, 255, 255).time(0ms)\n\
             scene.waitPictureReady(\"bg\").await()\n\
             scene.revealComposition().time(500ms).await()\n\
             let _choice = ui.open(@ui.title.main, ())\n",
        )
        .unwrap();

        // Project B: async profile.read + composition reveal to green + unscaled delay -> blue on Play!
        write_test_texture(&proj_b, "images/green_bg", [24, 230, 32, 255]);
        write_test_texture(&proj_b, "images/blue_bg", [24, 40, 238, 255]);
        std::fs::write(
            proj_b.join("settings.hson"),
            ".{ canvasSize: (320, 180), startup: \"startup.hks\" }\n",
        )
        .unwrap();
        std::fs::write(
            proj_b.join("startup.hks"),
            "let saved = profile.read<String>(\"lang\")\n\
             if saved == null { profile.write(\"lang\", \"ja\") }\n\
             scene.captureComposition().await()\n\
             scene.picture(\"bg\", \"images/green_bg\").at(.rel(50, 50)).size(320, 180).layer(1).tint(255, 255, 255, 255).time(0ms)\n\
             scene.waitPictureReady(\"bg\").await()\n\
             scene.revealComposition().time(500ms).await()\n\
             delay().unscaled().time(80ms).await()\n\
             scene.picture(\"bg2\", \"images/blue_bg\").at(.rel(50, 50)).size(320, 180).layer(2).tint(255, 255, 255, 255).time(0ms)\n\
             scene.waitPictureReady(\"bg2\").await()\n\
             delay().unscaled().time(30s).await()\n",
        )
        .unwrap();

        let server = IpcServer::bind_local().expect("bind local IPC server");
        let endpoint = server.endpoint().clone();
        let token = hiraku_ipc::generate_auth_token();
        let token_runner = token.clone();
        let proj_a_runner = proj_a.clone();
        let temp_a_runner = temp_a.clone();

        let runner_thread = std::thread::Builder::new()
            .name("test-headless-paused-runner".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let mut conn = connect_with_retry(&endpoint).expect("runner connect");
                perform_hello_handshake(&mut conn, &token_runner).expect("runner handshake");
                let reader_conn = conn.try_clone().expect("clone runner conn");

                let disconnected = Arc::new(AtomicBool::new(false));
                let shutdown_requested = Arc::new(AtomicBool::new(false));
                let urgent_host_message = Arc::new(AtomicBool::new(false));
                let ack_state = Arc::new(Mutex::new(SharedAckState::default()));
                let presentation_dirty = Arc::new(AtomicBool::new(true));
                let wake = WakeSignal::default();
                let writer = IpcWriter::new(conn, Arc::clone(&disconnected));
                let rx = spawn_reader_thread(
                    reader_conn,
                    Arc::clone(&disconnected),
                    Arc::clone(&shutdown_requested),
                    Arc::clone(&urgent_host_message),
                    Arc::clone(&ack_state),
                    wake.clone(),
                );

                let launch =
                    RuntimeLaunchConfig::directory(proj_a_runner.to_string_lossy().into_owned())
                        .with_storage_root(temp_a_runner);
                let asset_root = launch.asset_root.clone();

                let mut app = App::new();
                configure_runtime_app(&mut app, launch);
                app.add_plugins((
                    DefaultPlugins
                        .build()
                        .disable::<WinitPlugin>()
                        .disable::<bevy::log::LogPlugin>()
                        .set(AssetPlugin {
                            file_path: asset_root,
                            meta_check: AssetMetaCheck::Never,
                            ..default()
                        })
                        .set(WindowPlugin {
                            primary_window: None,
                            exit_condition: ExitCondition::DontExit,
                            ..default()
                        }),
                    ScheduleRunnerPlugin::run_loop(Duration::from_millis(4)),
                ));
                app.insert_resource(RuntimeExitPolicy::NotifyHost);
        app.insert_resource(HostCheckpointRecording::ENABLED);
                app.add_plugins(HirakuPluginGroup);
                let render_bridge = RenderIpcBridge::new(
                    writer.clone(),
                    Arc::clone(&ack_state),
                    Arc::clone(&presentation_dirty),
                    wake.clone(),
                );
                let gpu_poller = render_bridge.gpu_poller.clone();
                app.insert_resource(RunnerIpcChannel {
                    writer,
                    ack_state,
                    rx,
                    disconnected,
                    shutdown_requested,
                    urgent_host_message,
                    wake,
                    gpu_poller,
                })
                .add_plugins(EngineIpcRunnerPlugin {
                    start_paused: true,
                    presentation_dirty: Arc::clone(&presentation_dirty),
                    render_bridge,
                });
                app.run()
            })
            .expect("spawn runner thread");

        let mut host = server.accept().expect("accept runner");
        host.set_read_timeout(Some(Duration::from_millis(120)))
            .expect("set read timeout");
        host.send_message(&HostToRunner::Hello {
            protocol_version: IPC_PROTOCOL_VERSION,
            token,
        })
        .expect("send hello");

        let mut surfaces: BTreeMap<
            u64,
            (
                u32,
                u32,
                SharedPixelFormat,
                [hiraku_ipc::SharedSurfaceHandle; SHARED_SURFACE_SLOTS],
            ),
        > = BTreeMap::new();
        let mut last_status: Option<IpcRuntimeStatus> = None;
        let mut last_rgb: Option<[u8; 3]> = None;

        let pump_until =
            |host: &mut IpcConnection,
             surfaces: &mut BTreeMap<
                u64,
                (
                    u32,
                    u32,
                    SharedPixelFormat,
                    [hiraku_ipc::SharedSurfaceHandle; SHARED_SURFACE_SLOTS],
                ),
            >,
             last_status: &mut Option<IpcRuntimeStatus>,
             last_rgb: &mut Option<[u8; 3]>,
             deadline: Instant,
             predicate: &dyn Fn(Option<&IpcRuntimeStatus>, Option<[u8; 3]>) -> bool|
             -> (IpcRuntimeStatus, [u8; 3]) {
                while Instant::now() < deadline {
                    match host.recv_message::<RunnerToHost>() {
                        Ok(RunnerToHost::SurfaceSet {
                            generation,
                            width,
                            height,
                            format,
                            slots,
                            ..
                        }) => {
                            surfaces.insert(generation, (width, height, format, slots));
                        }
                        Ok(RunnerToHost::FrameReady {
                            generation,
                            slot,
                            frame_seq,
                            ..
                        }) => {
                            if let Some((w, h, fmt, slots)) = surfaces.get(&generation) {
                                *last_rgb = Some(sample_shared_surface_center_rgb(
                                    &host_device,
                                    &host_queue,
                                    *w,
                                    *h,
                                    *fmt,
                                    &slots[slot as usize],
                                ));
                            }
                            host.send_message(&HostToRunner::AckFrame {
                                surface_generation: generation,
                                slot,
                                frame_seq,
                            })
                            .expect("ack frame");
                        }
                        Ok(RunnerToHost::StatusUpdate(st)) => {
                            *last_status = Some(st);
                        }
                        Ok(RunnerToHost::Error(err)) => {
                            panic!("headless runner reported error: {err}");
                        }
                        Ok(_) => {}
                        Err(_) => {}
                    }
                    if predicate(last_status.as_ref(), *last_rgb) {
                        return (
                            last_status.clone().expect("status"),
                            last_rgb.expect("rendered frame"),
                        );
                    }
                }
                panic!(
                    "timed out waiting for runner state; last_status={last_status:?}, last_rgb={last_rgb:?}"
                );
            };

        // Phase 1: Initial `--start-paused` boot on Project A must settle to bright non-black RED!
        let (st_a, rgb_a) = pump_until(
            &mut host,
            &mut surfaces,
            &mut last_status,
            &mut last_rgb,
            Instant::now() + Duration::from_secs(12),
            &|st, rgb| {
                st.is_some_and(|s| s.ready && !s.settling && !s.seek_active && s.paused)
                    && rgb.is_some_and(|c| c[0] > 180 && c[1] < 60 && c[2] < 60)
            },
        );
        assert!(st_a.paused);
        assert!(!st_a.settling);
        assert!(
            rgb_a[0] > 180 && rgb_a[1] < 60 && rgb_a[2] < 60,
            "expected settled red frame on paused boot, got {rgb_a:?}"
        );

        // Phase 2: `SwitchProjectWithStorage` while STILL PAUSED must settle to bright GREEN!
        last_rgb = None;
        host.send_message(&HostToRunner::RuntimeControl {
            request_id: 2,
            project_epoch: 2,
            command: IpcRuntimeControl::SwitchProjectWithStorage {
                root: proj_b,
                storage_root: Some(temp_b),
            },
        })
        .expect("send SwitchProjectWithStorage");

        let (st_b, rgb_b) = pump_until(
            &mut host,
            &mut surfaces,
            &mut last_status,
            &mut last_rgb,
            Instant::now() + Duration::from_secs(12),
            &|st, rgb| {
                st.is_some_and(|s| {
                    s.ready
                        && s.restart_state == IpcRestartState::Restarted
                        && !s.settling
                        && !s.seek_active
                        && s.paused
                }) && rgb.is_some_and(|c| c[1] > 180 && c[0] < 60 && c[2] < 60)
            },
        );
        assert!(st_b.paused);
        assert!(!st_b.settling);
        assert!(
            rgb_b[1] > 180 && rgb_b[0] < 60 && rgb_b[2] < 60,
            "expected settled green frame after paused SwitchProjectWithStorage, got {rgb_b:?}"
        );

        // Phase 3: Clicking Play (`SetPaused(false)`) must unpause cleanly and advance to BLUE!
        host.send_message(&HostToRunner::SetPaused(false))
            .expect("send SetPaused(false)");
        let (st_play, rgb_play) = pump_until(
            &mut host,
            &mut surfaces,
            &mut last_status,
            &mut last_rgb,
            Instant::now() + Duration::from_secs(10),
            &|st, rgb| {
                st.is_some_and(|s| s.ready && !s.paused && !s.settling)
                    && rgb.is_some_and(|c| c[2] > 180 && c[0] < 60 && c[1] < 80)
            },
        );
        assert!(!st_play.paused);
        assert!(
            rgb_play[2] > 180 && rgb_play[0] < 60 && rgb_play[1] < 80,
            "expected blue frame after resuming Play, got {rgb_play:?}"
        );

        host.send_message(&HostToRunner::Shutdown)
            .expect("send Shutdown");
        let exit = runner_thread.join().expect("join runner thread");
        assert_eq!(exit, AppExit::Success);
    }

    #[test]
    fn paused_late_texture_upload_publishes_frame() {
        use std::sync::atomic::AtomicU8;

        let _guard = RUNNER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let Some((host_device, host_queue)) = create_test_host_wgpu_device() else {
            return;
        };

        struct TempDirGuard(PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let base = TempDirGuard(std::env::temp_dir().join(format!(
            "hiraku-paused-late-tex-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        )));
        let proj = base.0.join("proj");
        let temp = base.0.join("temp");
        std::fs::create_dir_all(proj.join("fonts")).unwrap();
        std::fs::create_dir_all(&temp).unwrap();

        // Start with a solid GREEN 32x32 background picture while `--start-paused` is active.
        write_test_texture(&proj, "images/bg", [24, 224, 36, 255]);
        std::fs::write(
            proj.join("settings.hson"),
            ".{ canvasSize: (160, 90), startup: \"startup.hks\" }\n",
        )
        .unwrap();
        std::fs::write(
            proj.join("startup.hks"),
            "scene.picture(\"bg\", \"images/bg\").at(.rel(50, 50)).size(160, 90).layer(1).tint(255, 255, 255, 255).time(0ms)\n\
             scene.waitPictureReady(\"bg\").await()\n\
             delay().unscaled().time(30s).await()\n",
        )
        .unwrap();

        #[derive(Resource, Clone)]
        struct LateTextureTrigger(Arc<AtomicU8>);

        fn drive_late_paused_texture_upload(
            trigger: Res<LateTextureTrigger>,
            mut deadlines: ResMut<hiraku_engine::RuntimeRedrawDeadline>,
            mut images: ResMut<Assets<Image>>,
            mut due_at: Local<Option<bevy::platform::time::Instant>>,
        ) {
            match trigger.0.load(Ordering::Acquire) {
                1 => {
                    // Arm ONLY `RuntimeRedrawDeadline` (no immediate `RequestRedraw`) while the
                    // runner is settled & paused, proving `idle_sleep_when_paused` wakes on the
                    // deadline rather than dropping `deadlines.take()`.
                    let target = bevy::platform::time::Instant::now() + Duration::from_millis(25);
                    deadlines.request_at(target);
                    *due_at = Some(target);
                    trigger.0.store(2, Ordering::Release);
                }
                2 => {
                    if due_at.is_some_and(|due| bevy::platform::time::Instant::now() >= due) {
                        // Simulate a late deferred GPU texture upload finishing while STILL paused:
                        // replace the 32x32 texture asset in `Assets<Image>` with fresh BLUE pixel
                        // data (`MAIN_WORLD | RENDER_WORLD`) so `RenderAssets<GpuImage>` re-uploads
                        // it to GPU memory and emits `AssetEvent::Modified`.
                        let target_ids: Vec<AssetId<Image>> = images
                            .iter()
                            .filter_map(|(id, img)| {
                                (img.width() == 32 && img.height() == 32).then_some(id)
                            })
                            .collect();
                        for id in target_ids {
                            if let Some(mut img) = images.get_mut(id) {
                                *img = Image::new_fill(
                                    bevy::render::render_resource::Extent3d {
                                        width: 32,
                                        height: 32,
                                        depth_or_array_layers: 1,
                                    },
                                    bevy::render::render_resource::TextureDimension::D2,
                                    &[24, 36, 238, 255],
                                    bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
                                    bevy::asset::RenderAssetUsages::MAIN_WORLD
                                        | bevy::asset::RenderAssetUsages::RENDER_WORLD,
                                );
                            }
                        }
                        trigger.0.store(3, Ordering::Release);
                    }
                }
                _ => {}
            }
        }

        let late_phase = Arc::new(AtomicU8::new(0));
        let late_phase_runner = Arc::clone(&late_phase);

        let server = IpcServer::bind_local().expect("bind local IPC server");
        let endpoint = server.endpoint().clone();
        let token = hiraku_ipc::generate_auth_token();
        let token_runner = token.clone();
        let proj_runner = proj.clone();
        let temp_runner = temp.clone();

        let runner_thread = std::thread::Builder::new()
            .name("test-paused-late-texture-runner".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let mut conn = connect_with_retry(&endpoint).expect("runner connect");
                perform_hello_handshake(&mut conn, &token_runner).expect("runner handshake");
                let reader_conn = conn.try_clone().expect("clone runner conn");

                let disconnected = Arc::new(AtomicBool::new(false));
                let shutdown_requested = Arc::new(AtomicBool::new(false));
                let urgent_host_message = Arc::new(AtomicBool::new(false));
                let ack_state = Arc::new(Mutex::new(SharedAckState::default()));
                let presentation_dirty = Arc::new(AtomicBool::new(true));
                let wake = WakeSignal::default();
                let writer = IpcWriter::new(conn, Arc::clone(&disconnected));
                let rx = spawn_reader_thread(
                    reader_conn,
                    Arc::clone(&disconnected),
                    Arc::clone(&shutdown_requested),
                    Arc::clone(&urgent_host_message),
                    Arc::clone(&ack_state),
                    wake.clone(),
                );

                let launch =
                    RuntimeLaunchConfig::directory(proj_runner.to_string_lossy().into_owned())
                        .with_storage_root(temp_runner);
                let asset_root = launch.asset_root.clone();

                let mut app = App::new();
                configure_runtime_app(&mut app, launch);
                app.add_plugins((
                    DefaultPlugins
                        .build()
                        .disable::<WinitPlugin>()
                        .disable::<bevy::log::LogPlugin>()
                        .set(AssetPlugin {
                            file_path: asset_root,
                            meta_check: AssetMetaCheck::Never,
                            ..default()
                        })
                        .set(WindowPlugin {
                            primary_window: None,
                            exit_condition: ExitCondition::DontExit,
                            ..default()
                        }),
                    ScheduleRunnerPlugin::run_loop(Duration::from_millis(4)),
                ));
                app.insert_resource(RuntimeExitPolicy::NotifyHost);
        app.insert_resource(HostCheckpointRecording::ENABLED);
                app.insert_resource(LateTextureTrigger(late_phase_runner));
                app.add_plugins(HirakuPluginGroup);
                let render_bridge = RenderIpcBridge::new(
                    writer.clone(),
                    Arc::clone(&ack_state),
                    Arc::clone(&presentation_dirty),
                    wake.clone(),
                );
                let gpu_poller = render_bridge.gpu_poller.clone();
                app.insert_resource(RunnerIpcChannel {
                    writer,
                    ack_state,
                    rx,
                    disconnected,
                    shutdown_requested,
                    urgent_host_message,
                    wake,
                    gpu_poller,
                })
                .add_plugins(EngineIpcRunnerPlugin {
                    start_paused: true,
                    presentation_dirty: Arc::clone(&presentation_dirty),
                    render_bridge,
                });
                app.add_systems(Update, drive_late_paused_texture_upload);
                app.run()
            })
            .expect("spawn runner thread");

        let mut host = server.accept().expect("accept runner");
        host.set_read_timeout(Some(Duration::from_millis(80)))
            .expect("set read timeout");
        host.send_message(&HostToRunner::Hello {
            protocol_version: IPC_PROTOCOL_VERSION,
            token,
        })
        .expect("send hello");

        let mut surfaces: BTreeMap<
            u64,
            (
                u32,
                u32,
                SharedPixelFormat,
                [hiraku_ipc::SharedSurfaceHandle; SHARED_SURFACE_SLOTS],
            ),
        > = BTreeMap::new();
        let mut last_status: Option<IpcRuntimeStatus> = None;
        let mut last_rgb: Option<[u8; 3]> = None;
        let mut latest_frame_seq = 0u64;
        let mut latest_gen = 0u64;

        // 1. Wait until initial `--start-paused` boot settles on GREEN (`!settling && paused`).
        let settle_deadline = Instant::now() + Duration::from_secs(12);
        while Instant::now() < settle_deadline {
            match host.recv_message::<RunnerToHost>() {
                Ok(RunnerToHost::SurfaceSet {
                    generation,
                    width,
                    height,
                    format,
                    slots,
                    ..
                }) => {
                    surfaces.insert(generation, (width, height, format, slots));
                }
                Ok(RunnerToHost::FrameReady {
                    generation,
                    slot,
                    frame_seq,
                    ..
                }) => {
                    latest_gen = generation;
                    latest_frame_seq = frame_seq;
                    if let Some((w, h, fmt, slots)) = surfaces.get(&generation) {
                        last_rgb = Some(sample_shared_surface_center_rgb(
                            &host_device,
                            &host_queue,
                            *w,
                            *h,
                            *fmt,
                            &slots[slot as usize],
                        ));
                    }
                    host.send_message(&HostToRunner::AckFrame {
                        surface_generation: generation,
                        slot,
                        frame_seq,
                    })
                    .expect("ack initial frame");
                }
                Ok(RunnerToHost::StatusUpdate(st)) => {
                    last_status = Some(st);
                }
                Ok(RunnerToHost::Error(err)) => panic!("runner reported error: {err}"),
                Ok(_) | Err(_) => {}
            }
            if last_status
                .as_ref()
                .is_some_and(|s| s.ready && !s.settling && !s.seek_active && s.paused)
                && last_rgb.is_some_and(|c| c[1] > 180 && c[0] < 60 && c[2] < 60)
            {
                break;
            }
        }
        assert!(
            last_rgb.is_some_and(|c| c[1] > 180 && c[0] < 60 && c[2] < 60),
            "expected initial settled paused GREEN frame, got status={last_status:?}, rgb={last_rgb:?}"
        );

        // Drain any trailing post-settle frame for 100ms so the runner is genuinely parked in
        // `idle_sleep_when_paused` (`force_render_frames == 0`, `presentation_dirty == false`).
        let quiet_until = Instant::now() + Duration::from_millis(100);
        while Instant::now() < quiet_until {
            if let Ok(RunnerToHost::FrameReady {
                generation,
                slot,
                frame_seq,
                ..
            }) = host.recv_message::<RunnerToHost>()
            {
                latest_gen = generation;
                latest_frame_seq = frame_seq;
                host.send_message(&HostToRunner::AckFrame {
                    surface_generation: generation,
                    slot,
                    frame_seq,
                })
                .expect("ack trailing frame");
            }
        }
        let seq_before_late_upload = latest_frame_seq;
        let gen_before_fallback = latest_gen;

        // 2. Trigger late `RuntimeRedrawDeadline` + deferred `Assets<Image>` upload WITHOUT sending
        // ANY IPC wakeup or toggling `SetPaused`!
        late_phase.store(1, Ordering::Release);

        let mut published_blue_rgb = None;
        let late_deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < late_deadline {
            match host.recv_message::<RunnerToHost>() {
                Ok(RunnerToHost::FrameReady {
                    generation,
                    slot,
                    frame_seq,
                    ..
                }) => {
                    latest_frame_seq = frame_seq;
                    if let Some((w, h, fmt, slots)) = surfaces.get(&generation) {
                        let rgb = sample_shared_surface_center_rgb(
                            &host_device,
                            &host_queue,
                            *w,
                            *h,
                            *fmt,
                            &slots[slot as usize],
                        );
                        if frame_seq > seq_before_late_upload
                            && rgb[2] > 180
                            && rgb[1] < 80
                            && rgb[0] < 60
                        {
                            published_blue_rgb = Some(rgb);
                        }
                    }
                    host.send_message(&HostToRunner::AckFrame {
                        surface_generation: generation,
                        slot,
                        frame_seq,
                    })
                    .expect("ack late frame");
                    if published_blue_rgb.is_some() {
                        break;
                    }
                }
                Ok(RunnerToHost::StatusUpdate(st)) => {
                    assert!(st.paused, "runner must remain paused throughout late upload");
                }
                Ok(RunnerToHost::Error(err)) => panic!("runner reported error: {err}"),
                Ok(_) | Err(_) => {}
            }
        }
        assert!(
            published_blue_rgb.is_some(),
            "paused runner must wake on RuntimeRedrawDeadline and publish late uploaded BLUE texture frame (seq {} -> {})",
            seq_before_late_upload,
            latest_frame_seq
        );

        // 3. Also verify live `HostToRunner::SurfaceImportFailed` recovery on the paused runner:
        // Runner must recreate a new generation using `SharedSurfaceBackend::ShmFallback` and publish!
        host.send_message(&HostToRunner::SurfaceImportFailed {
            generation: gen_before_fallback,
            reason: "synthetic host IOSurface import failure".into(),
        })
        .expect("send SurfaceImportFailed");

        let mut recovered_shm_rgb = None;
        let recover_deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < recover_deadline {
            match host.recv_message::<RunnerToHost>() {
                Ok(RunnerToHost::SurfaceSet {
                    generation,
                    width,
                    height,
                    format,
                    slots,
                    ..
                }) => {
                    assert!(generation > gen_before_fallback);
                    assert_eq!(
                        slots[0].backend(),
                        hiraku_ipc::SharedSurfaceBackend::ShmFallback,
                        "SurfaceImportFailed must force ShmFallback surface recreation"
                    );
                    surfaces.insert(generation, (width, height, format, slots));
                }
                Ok(RunnerToHost::FrameReady {
                    generation,
                    slot,
                    frame_seq,
                    ..
                }) => {
                    if generation > gen_before_fallback
                        && let Some((w, h, fmt, slots)) = surfaces.get(&generation)
                    {
                        recovered_shm_rgb = Some(sample_shared_surface_center_rgb(
                            &host_device,
                            &host_queue,
                            *w,
                            *h,
                            *fmt,
                            &slots[slot as usize],
                        ));
                    }
                    host.send_message(&HostToRunner::AckFrame {
                        surface_generation: generation,
                        slot,
                        frame_seq,
                    })
                    .expect("ack recovered frame");
                    if recovered_shm_rgb.is_some() {
                        break;
                    }
                }
                Ok(RunnerToHost::Error(err)) => panic!("runner reported error during recovery: {err}"),
                Ok(_) | Err(_) => {}
            }
        }
        let shm_rgb = recovered_shm_rgb.expect("expected FrameReady on recreated ShmFallback surface");
        assert!(
            shm_rgb[2] > 180 && shm_rgb[1] < 80 && shm_rgb[0] < 60,
            "expected BLUE frame on recovered ShmFallback surface, got {shm_rgb:?}"
        );

        host.send_message(&HostToRunner::Shutdown)
            .expect("send Shutdown");
        let exit = runner_thread.join().expect("join runner thread");
        assert_eq!(exit, AppExit::Success);
    }

    #[test]
    fn first_post_switch_status_updates_settled_request_id_and_rejects_zero_epoch_ipc_controls() {
        let server = IpcServer::bind_local().expect("bind local ipc server");
        let endpoint = server.endpoint().clone();
        let connect_thread =
            std::thread::spawn(move || IpcConnection::connect(&endpoint).expect("connect client"));
        let mut host = server.accept().expect("accept client");
        let client_conn = connect_thread.join().expect("join client");

        let (tx, rx) = crossbeam_channel::unbounded();
        let wake = WakeSignal::default();
        let disconnected = Arc::new(AtomicBool::new(false));
        let presentation_dirty = Arc::new(AtomicBool::new(true));
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_message::<TaggedRuntimeControl>()
            .add_message::<RuntimeStepFrame>()
            .add_message::<StageEditCommand>()
            .add_message::<HirakuPointerInput>()
            .add_message::<HirakuScrollInput>()
            .add_message::<HirakuActionInput>()
            .add_message::<StagePickResult>()
            .add_message::<RuntimeProjectSwitchEvent>()
            .add_message::<RequestRedraw>()
            .add_message::<AssetEvent<Image>>()
            .add_message::<AssetEvent<Font>>()
            .add_message::<RuntimeExitRequested>()
            .insert_resource(RunnerIpcChannel {
                writer: IpcWriter::new(client_conn, disconnected.clone()),
                ack_state: Arc::new(Mutex::new(SharedAckState::default())),
                rx,
                disconnected,
                shutdown_requested: Arc::new(AtomicBool::new(false)),
                urgent_host_message: Arc::new(AtomicBool::new(false)),
                wake,
                gpu_poller: GpuFencePoller::new(Arc::new(AtomicUsize::new(0))),
            })
            .insert_resource(RunnerControlState::new(true, presentation_dirty))
            .insert_resource(RuntimeControlStatus {
                project_epoch: 1,
                expected_project_epoch: 1,
                ready: true,
                restart: RestartState::Restarted,
                ..Default::default()
            })
            .add_systems(First, drain_host_messages)
            .add_systems(Last, publish_runtime_status_and_exit);

        // 1. Untagged `project_epoch: 0` IPC controls and `StageEdit` MUST be rejected!
        tx.send(HostToRunner::RuntimeControl {
            request_id: 99,
            project_epoch: 0,
            command: IpcRuntimeControl::RestartSavedProject,
        })
        .unwrap();
        tx.send(HostToRunner::StageEdit {
            project_epoch: 0,
            command: IpcStageEditCommand::PickAt {
                request_id: 77,
                uv: [0.5, 0.5],
            },
        })
        .unwrap();
        tx.send(HostToRunner::RuntimeControl {
            request_id: 1,
            project_epoch: 2,
            command: IpcRuntimeControl::SwitchProjectWithStorage {
                root: PathBuf::from("/tmp/proj_b"),
                storage_root: None,
            },
        })
        .unwrap();
        app.update();
        let _ = host.recv_message::<RunnerToHost>();

        let mut tagged_cursor = bevy::ecs::message::MessageCursor::<TaggedRuntimeControl>::default();
        let forwarded_controls: Vec<_> = tagged_cursor
            .read(app.world().resource::<Messages<TaggedRuntimeControl>>())
            .cloned()
            .collect();
        assert_eq!(
            forwarded_controls.len(),
            1,
            "project_epoch=0 IPC RuntimeControl must be rejected while tagged epoch=2 is forwarded"
        );
        assert_eq!(forwarded_controls[0].request_id, 1);
        assert_eq!(forwarded_controls[0].project_epoch, Some(2));

        let mut edit_cursor = bevy::ecs::message::MessageCursor::<StageEditCommand>::default();
        assert_eq!(
            edit_cursor
                .read(app.world().resource::<Messages<StageEditCommand>>())
                .count(),
            0,
            "project_epoch=0 IPC StageEdit must be rejected"
        );

        // 2. Simulate Request 1 (`project_epoch = 2, control_request_id = 1`) applying while
        // `status.settling` is still `true` (`verifying_quiescence`) on its very first frame!
        {
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.project_epoch = 2;
            st.expected_project_epoch = 2;
            st.control_request_id = 1;
            st.restart = RestartState::Restarted;
            st.seeking = false;
            st.settling = true;
            st.settle_wait_reason = Some("verifying_quiescence".into());
        }
        app.world_mut()
            .write_message(RuntimeProjectSwitchEvent::Applied {
                request_id: 1,
                project_epoch: 2,
                active_root: PathBuf::from("/tmp/proj_b"),
                storage_root: None,
                entry_script: "boot.hks".into(),
                canvas_size: [1920, 1080],
            });
        app.update();

        let runner_state = app.world().resource::<RunnerControlState>();
        assert_eq!(runner_state.settled_project_epoch, 2);
        assert_eq!(
            runner_state.settled_applied_request_id, 1,
            "Request 1's first post-switch frame must carry applied_request_id == 1 even while settling quiescence"
        );
    }

    #[test]
    fn stage_inspect_suppressed_during_live_play_and_resumes_on_pause_seek_or_pick() {
        let server = IpcServer::bind_local().expect("bind local ipc server");
        let endpoint = server.endpoint().clone();
        let connect_thread =
            std::thread::spawn(move || IpcConnection::connect(&endpoint).expect("connect client"));
        let mut host = server.accept().expect("accept client");
        host.set_nonblocking(true).expect("nonblocking host");
        let client_conn = connect_thread.join().expect("join client");

        let (tx, rx) = crossbeam_channel::unbounded();
        let wake = WakeSignal::default();
        let disconnected = Arc::new(AtomicBool::new(false));
        let presentation_dirty = Arc::new(AtomicBool::new(true));
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_message::<TaggedRuntimeControl>()
            .add_message::<RuntimeStepFrame>()
            .add_message::<StageEditCommand>()
            .add_message::<HirakuPointerInput>()
            .add_message::<HirakuScrollInput>()
            .add_message::<HirakuActionInput>()
            .add_message::<StagePickResult>()
            .add_message::<RuntimeProjectSwitchEvent>()
            .add_message::<RequestRedraw>()
            .add_message::<AssetEvent<Image>>()
            .add_message::<AssetEvent<Font>>()
            .add_message::<RuntimeExitRequested>()
            .insert_resource(RunnerIpcChannel {
                writer: IpcWriter::new(client_conn, disconnected.clone()),
                ack_state: Arc::new(Mutex::new(SharedAckState::default())),
                rx,
                disconnected,
                shutdown_requested: Arc::new(AtomicBool::new(false)),
                urgent_host_message: Arc::new(AtomicBool::new(false)),
                wake,
                gpu_poller: GpuFencePoller::new(Arc::new(AtomicUsize::new(0))),
            })
            .insert_resource(RunnerControlState::new(false, presentation_dirty))
            .insert_resource(RuntimeControlStatus {
                project_epoch: 1,
                expected_project_epoch: 1,
                ready: true,
                restart: RestartState::Restarted,
                ..Default::default()
            })
            .insert_resource(StageInspectSnapshot {
                revision: 1,
                canvas_size: [2560, 1440],
                ..Default::default()
            })
            .add_systems(First, drain_host_messages)
            .add_systems(Last, publish_runtime_status_and_exit);

        let drain_inspects = |host: &mut IpcConnection| -> Vec<u64> {
            let mut revs = Vec::new();
            while let Ok(Some(msg)) = host.try_recv_message::<RunnerToHost>() {
                if let RunnerToHost::StageInspect(snap) = msg {
                    revs.push(snap.revision);
                }
            }
            revs
        };

        // 1. Initial frame of epoch 1 in live Play mode MUST publish initial StageInspect(rev=1).
        app.update();
        assert_eq!(drain_inspects(&mut host), vec![1]);

        // 2. Subsequent animated gameplay frames (rev 2, rev 3) while Playing (`!user_paused && !seeking`)
        //    MUST NOT spam StageInspect over IPC!
        app.world_mut().resource_mut::<StageInspectSnapshot>().revision = 2;
        app.update();
        app.world_mut().resource_mut::<StageInspectSnapshot>().revision = 3;
        app.update();
        assert!(
            drain_inspects(&mut host).is_empty(),
            "live gameplay frames must not spam StageInspect over IPC"
        );

        // 3. Answering a StagePickResult while Playing immediately delivers updated StageInspect(rev=4).
        app.world_mut().resource_mut::<StageInspectSnapshot>().revision = 4;
        app.world_mut().write_message(StagePickResult {
            request_id: 9,
            hit: None,
        });
        app.update();
        assert_eq!(drain_inspects(&mut host), vec![4]);

        // 4. Pausing (`SetPaused(true)`) immediately delivers the latest StageInspect(rev=6).
        app.world_mut().resource_mut::<StageInspectSnapshot>().revision = 5;
        app.update();
        assert!(drain_inspects(&mut host).is_empty());
        app.world_mut().resource_mut::<StageInspectSnapshot>().revision = 6;
        tx.send(HostToRunner::SetPaused(true)).unwrap();
        app.update();
        assert_eq!(drain_inspects(&mut host), vec![6]);

        // While Paused, every revision update (e.g. Gizmo transform drag) publishes immediately.
        app.world_mut().resource_mut::<StageInspectSnapshot>().revision = 7;
        app.update();
        assert_eq!(drain_inspects(&mut host), vec![7]);
    }

    #[test]
    fn storage_runtime_waker_wakes_paused_runner_wait_immediately() {
        let wake = WakeSignal::default();
        install_runner_storage_waker(wake.clone());
        assert!(hiraku_storage::has_runtime_waker());

        // Consume the initial `notify_runtime()` emitted by `set_runtime_waker`.
        wake.wait_timeout(Duration::ZERO);

        let started = Instant::now();
        let notifier = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(15));
            hiraku_storage::notify_runtime();
        });
        wake.wait_timeout(Duration::from_secs(5));
        notifier.join().expect("join storage notifier");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "hiraku_storage::notify_runtime() must wake paused runner sleep immediately"
        );
    }

    #[test]
    fn export_retry_exhaustion_halts_deferred_redraw_and_transitions_once() {
        let mut ack = SharedAckState::default();
        ack.reset_for_generation(1);
        let t0 = Instant::now();
        for attempt in 1..MAX_CONSECUTIVE_EXPORT_FAILURES {
            assert!(
                !ack.note_export_failure_at(1, t0),
                "attempt {attempt} should remain in bounded retry backoff"
            );
            assert!(!ack.is_export_failed_terminally(1));
        }
        assert!(
            ack.note_export_failure_at(1, t0),
            "attempt {MAX_CONSECUTIVE_EXPORT_FAILURES} must emit terminal transition once"
        );
        assert!(ack.is_export_failed_terminally(1));
        assert!(
            !ack.note_export_failure_at(1, t0),
            "subsequent failures on exhausted generation must not duplicate terminal error"
        );
        assert!(
            !ack.should_wake_for_deferred_redraw_at(t0 + Duration::from_secs(60)),
            "exhausted generation must stop infinite deferred-redraw wake loops"
        );
    }

    #[test]
    fn headless_runner_switches_blend_space_between_linear_and_srgb_with_gamma_parity() {
        let _guard = RUNNER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let Some((host_device, host_queue)) = create_test_host_wgpu_device() else {
            return;
        };

        struct TempDirGuard(PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let base = TempDirGuard(std::env::temp_dir().join(format!(
            "hiraku-ipc-blend-space-parity-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        )));

        let setup_blend_project = |name: &str, settings_body: &str| -> (PathBuf, PathBuf) {
            let proj = base.0.join(name);
            let temp = base.0.join(format!("{name}_temp"));
            std::fs::create_dir_all(proj.join("fonts")).unwrap();
            std::fs::create_dir_all(&temp).unwrap();
            write_test_texture(&proj, "images/black", [0, 0, 0, 255]);
            write_test_texture(&proj, "images/opaque_gray", [128, 128, 128, 255]);
            write_test_texture(&proj, "images/half_gray", [128, 128, 128, 128]);
            std::fs::write(proj.join("settings.hson"), settings_body).unwrap();
            std::fs::write(
                proj.join("startup.hks"),
                "scene.picture(\"bg\", \"images/black\").at(.rel(50, 50)).size(160, 90).layer(0).tint(255, 255, 255, 255).time(0ms)\n\
                 scene.picture(\"opaque\", \"images/opaque_gray\").at(.rel(25, 50)).size(80, 90).layer(1).tint(255, 255, 255, 255).time(0ms)\n\
                 scene.picture(\"half\", \"images/half_gray\").at(.rel(75, 50)).size(80, 90).layer(2).tint(255, 255, 255, 255).time(0ms)\n\
                 scene.waitPictureReady(\"bg\").await()\n\
                 scene.waitPictureReady(\"opaque\").await()\n\
                 scene.waitPictureReady(\"half\").await()\n\
                 delay().unscaled().time(30s).await()\n",
            )
            .unwrap();
            (proj, temp)
        };

        let (proj_linear, temp_linear) = setup_blend_project(
            "proj_linear",
            ".{ canvasSize: (160, 90), startup: \"startup.hks\" }\n",
        );
        let (proj_srgb, temp_srgb) = setup_blend_project(
            "proj_srgb",
            ".{ canvasSize: (160, 90), startup: \"startup.hks\", blendSpace: .srgb }\n",
        );

        let sample_left_and_right_rgb = |width: u32,
                                         height: u32,
                                         format: SharedPixelFormat,
                                         handle: &hiraku_ipc::SharedSurfaceHandle|
         -> ([u8; 3], [u8; 3]) {
            let imported = hiraku_ipc::ImportedSharedSurface::open(
                &host_device,
                width,
                height,
                format,
                handle,
            )
            .expect("import shared surface");
            if !imported.backend().is_zero_copy() {
                imported
                    .sync_from_shared_memory(&host_queue)
                    .expect("sync SHM fallback");
            }
            let bytes_per_row = ((width * 4) + 255) & !255;
            let readback = host_device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("hiraku_blend_space_ipc_readback"),
                size: u64::from(bytes_per_row) * u64::from(height),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = host_device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("hiraku_blend_space_ipc_readback_enc"),
            });
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: imported.texture(),
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(bytes_per_row),
                        rows_per_image: Some(height),
                    },
                },
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            host_queue.submit(std::iter::once(encoder.finish()));
            let slice = readback.slice(..);
            let (tx, rx) = crossbeam_channel::bounded(1);
            slice.map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
            let _ = host_device.poll(wgpu::PollType::wait_indefinitely());
            rx.recv().unwrap().unwrap();
            let mapped = slice.get_mapped_range().unwrap();
            let y = (height as usize) / 2;
            let lx = (width as usize) / 4;
            let rx_px = ((width as usize) * 3) / 4;
            let l_off = y * (bytes_per_row as usize) + lx * 4;
            let r_off = y * (bytes_per_row as usize) + rx_px * 4;
            let left = [mapped[l_off], mapped[l_off + 1], mapped[l_off + 2]];
            let right = [mapped[r_off], mapped[r_off + 1], mapped[r_off + 2]];
            drop(mapped);
            readback.unmap();
            (left, right)
        };

        let server = IpcServer::bind_local().expect("bind local IPC server");
        let endpoint = server.endpoint().clone();
        let token = hiraku_ipc::generate_auth_token();
        let token_runner = token.clone();
        let proj_runner = proj_linear.clone();
        let temp_runner = temp_linear.clone();

        let runner_thread = std::thread::Builder::new()
            .name("test-ipc-blend-space-runner".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let mut conn = connect_with_retry(&endpoint).expect("runner connect");
                perform_hello_handshake(&mut conn, &token_runner).expect("runner handshake");
                let reader_conn = conn.try_clone().expect("clone runner conn");

                let disconnected = Arc::new(AtomicBool::new(false));
                let shutdown_requested = Arc::new(AtomicBool::new(false));
                let urgent_host_message = Arc::new(AtomicBool::new(false));
                let ack_state = Arc::new(Mutex::new(SharedAckState::default()));
                let presentation_dirty = Arc::new(AtomicBool::new(true));
                let wake = WakeSignal::default();
                let writer = IpcWriter::new(conn, Arc::clone(&disconnected));
                let rx = spawn_reader_thread(
                    reader_conn,
                    Arc::clone(&disconnected),
                    Arc::clone(&shutdown_requested),
                    Arc::clone(&urgent_host_message),
                    Arc::clone(&ack_state),
                    wake.clone(),
                );

                let launch =
                    RuntimeLaunchConfig::directory(proj_runner.to_string_lossy().into_owned())
                        .with_storage_root(temp_runner);
                let asset_root = launch.asset_root.clone();

                let mut app = App::new();
                configure_runtime_app(&mut app, launch);
                app.add_plugins((
                    DefaultPlugins
                        .build()
                        .disable::<WinitPlugin>()
                        .disable::<bevy::log::LogPlugin>()
                        .set(AssetPlugin {
                            file_path: asset_root,
                            meta_check: AssetMetaCheck::Never,
                            ..default()
                        })
                        .set(WindowPlugin {
                            primary_window: None,
                            exit_condition: ExitCondition::DontExit,
                            ..default()
                        }),
                    ScheduleRunnerPlugin::run_loop(Duration::from_millis(4)),
                ));
                app.insert_resource(RuntimeExitPolicy::NotifyHost);
        app.insert_resource(HostCheckpointRecording::ENABLED);
                app.add_plugins(HirakuPluginGroup);
                let render_bridge = RenderIpcBridge::new(
                    writer.clone(),
                    Arc::clone(&ack_state),
                    Arc::clone(&presentation_dirty),
                    wake.clone(),
                );
                let gpu_poller = render_bridge.gpu_poller.clone();
                app.insert_resource(RunnerIpcChannel {
                    writer,
                    ack_state,
                    rx,
                    disconnected,
                    shutdown_requested,
                    urgent_host_message,
                    wake,
                    gpu_poller,
                })
                .add_plugins(EngineIpcRunnerPlugin {
                    start_paused: true,
                    presentation_dirty: Arc::clone(&presentation_dirty),
                    render_bridge,
                });
                app.run()
            })
            .expect("spawn runner thread");

        let mut host = server.accept().expect("accept runner");
        host.set_read_timeout(Some(Duration::from_millis(100)))
            .expect("set read timeout");
        host.send_message(&HostToRunner::Hello {
            protocol_version: IPC_PROTOCOL_VERSION,
            token,
        })
        .expect("send hello");

        let mut surfaces: BTreeMap<
            u64,
            (
                u32,
                u32,
                SharedPixelFormat,
                [hiraku_ipc::SharedSurfaceHandle; SHARED_SURFACE_SLOTS],
            ),
        > = BTreeMap::new();

        let wait_for_epoch_pixels = |host: &mut IpcConnection,
                                     surfaces: &mut BTreeMap<
                                        u64,
                                        (
                                            u32,
                                            u32,
                                            SharedPixelFormat,
                                            [hiraku_ipc::SharedSurfaceHandle; SHARED_SURFACE_SLOTS],
                                        ),
                                    >,
                                     expected_epoch: u64,
                                     expected_half_range: std::ops::RangeInclusive<u8>|
         -> ([u8; 3], [u8; 3]) {
            let deadline = Instant::now() + Duration::from_secs(12);
            let mut last_pair = None;
            let mut settled = false;
            while Instant::now() < deadline {
                match host.recv_message::<RunnerToHost>() {
                    Ok(RunnerToHost::SurfaceSet {
                        generation,
                        width,
                        height,
                        format,
                        slots,
                        ..
                    }) => {
                        surfaces.insert(generation, (width, height, format, slots));
                    }
                    Ok(RunnerToHost::FrameReady {
                        generation,
                        slot,
                        frame_seq,
                        project_epoch,
                        ..
                    }) => {
                        if project_epoch == expected_epoch
                            && let Some((w, h, fmt, slots)) = surfaces.get(&generation)
                        {
                            last_pair = Some(sample_left_and_right_rgb(
                                *w,
                                *h,
                                *fmt,
                                &slots[slot as usize],
                            ));
                        }
                        host.send_message(&HostToRunner::AckFrame {
                            surface_generation: generation,
                            slot,
                            frame_seq,
                        })
                        .expect("ack frame");
                    }
                    Ok(RunnerToHost::StatusUpdate(st)) => {
                        if st.project_epoch == expected_epoch
                            && st.ready
                            && !st.settling
                            && !st.seek_active
                            && st.paused
                        {
                            settled = true;
                        }
                    }
                    Ok(RunnerToHost::Error(err)) => panic!("runner reported error: {err}"),
                    Ok(_) | Err(_) => {}
                }
                if settled
                    && let Some((opaque, half)) = last_pair
                    && (125..=131).contains(&opaque[0])
                    && expected_half_range.contains(&half[0])
                {
                    return (opaque, half);
                }
            }
            panic!(
                "timed out waiting for epoch {expected_epoch} blend pixels in {expected_half_range:?}; settled={settled}, last_pair={last_pair:?}"
            );
        };

        // 1. Epoch 1 (`BlendSpace::Linear`): opaque gray == ~128, 50% alpha gray over black == ~94!
        let (lin_opaque, lin_half) = wait_for_epoch_pixels(&mut host, &mut surfaces, 1, 90..=98);
        assert!(
            (126..=130).contains(&lin_opaque[0]),
            "Linear opaque 128 must stay ~128: {lin_opaque:?}"
        );
        assert!(
            (90..=98).contains(&lin_half[0]),
            "Linear 50% alpha 128 over black must be ~94: {lin_half:?}"
        );

        // 2. Switch to Epoch 2 (`BlendSpace::Srgb`): opaque gray MUST STAY ~128 (no double gamma!),
        //    while 50% alpha gray over black switches to ~64!
        host.send_message(&HostToRunner::RuntimeControl {
            request_id: 1,
            project_epoch: 2,
            command: IpcRuntimeControl::SwitchProjectWithStorage {
                root: proj_srgb,
                storage_root: Some(temp_srgb),
            },
        })
        .expect("switch to sRGB project");
        let (srgb_opaque, srgb_half) = wait_for_epoch_pixels(&mut host, &mut surfaces, 2, 60..=68);
        assert!(
            (126..=130).contains(&srgb_opaque[0]),
            "sRGB opaque 128 must stay ~128 without double-gamma: {srgb_opaque:?}"
        );
        assert!(
            (60..=68).contains(&srgb_half[0]),
            "sRGB 50% alpha 128 over black must be ~64: {srgb_half:?}"
        );

        // 3. Switch back to Epoch 3 (`BlendSpace::Linear`): opaque stays ~128, 50% alpha returns to ~94!
        host.send_message(&HostToRunner::RuntimeControl {
            request_id: 2,
            project_epoch: 3,
            command: IpcRuntimeControl::SwitchProjectWithStorage {
                root: proj_linear,
                storage_root: Some(temp_linear),
            },
        })
        .expect("switch back to Linear project");
        let (lin2_opaque, lin2_half) = wait_for_epoch_pixels(&mut host, &mut surfaces, 3, 90..=98);
        assert!((126..=130).contains(&lin2_opaque[0]));
        assert!((90..=98).contains(&lin2_half[0]));

        host.send_message(&HostToRunner::Shutdown)
            .expect("send Shutdown");
        let exit = runner_thread.join().expect("join runner thread");
        assert_eq!(exit, AppExit::Success);
    }
}
