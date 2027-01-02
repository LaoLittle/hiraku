//! Native multi-process embedded viewport host (`EngineIpcHostPlugin`).
//!
//! Spawns the Hiraku Engine in an isolated headless child process (`--engine-ipc ...`), imports
//! its triple-buffered zero-copy shared GPU textures (`IOSurface` on macOS, DX12 shared handles
//! on Windows, Vulkan external memory FDs on Linux, or SHM fallback) directly into Bevy's
//! `RenderAssets<GpuImage>`, and exposes the exact same Bevy ECS resource & message surface
//! (`HirakuCanvas`, `RuntimeControl`, `RuntimeControlStatus`, `Time<SceneClock>`,
//! `HirakuPointerInput`, `HirakuScrollInput`, `HirakuActionInput`, `RuntimeExitRequested`,
//! `RuntimeExitPolicy`, `RuntimeRedrawDeadline`) that all editor panels already consume.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc, Condvar, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bevy::{
    app::AppExit,
    asset::{
        RenderAssetUsages,
        io::{AssetReader, AssetReaderError, AssetSourceBuilder, AssetSourceId, PathStream, VecReader},
    },
    image::ImageSamplerDescriptor,
    prelude::*,
    render::{
        ExtractSchedule, MainWorld, Render, RenderApp, RenderSystems,
        render_asset::{RenderAssets, prepare_assets},
        render_resource::{
            Extent3d, PollType, Texture as BevyTexture, TextureDimension, TextureFormat,
            TextureViewDescriptor,
        },
        renderer::{RenderDevice, RenderQueue},
        texture::GpuImage,
    },
    tasks::{
        AsyncComputeTaskPool, ComputeTaskPool, IoTaskPool, TaskPoolBuilder, available_parallelism,
        futures_lite::stream,
    },
    window::RequestRedraw,
    winit::{EventLoopProxyWrapper, WinitUserEvent},
};
use hiraku_engine::{
    BlendSpace, HirakuCanvas, HostPauseState, RenderingSettings, RuntimeRedrawDeadline, SceneClock,
    StageCamera3dSnapshot, StageEditCommand, StageEditOverlayFlags, StageInspectElement,
    StageInspectSnapshot, StageInspectTarget, StagePickResult, StageProvenance,
    input::{
        HirakuAction, HirakuActionInput, HirakuPointerId, HirakuPointerInput, HirakuPointerPhase,
        HirakuScrollInput, HirakuScrollUnit,
    },
    runtime_control::{
        RestartState, RuntimeControl, RuntimeControlStatus, RuntimeDiagnostic, RuntimeExitPolicy,
        RuntimeExitRequested, SeekOutcome,
    },
};
use hiraku_ipc::{
    HostToRunner, IPC_PROTOCOL_VERSION, ImportedFds, ImportedSharedSurface, IpcAction,
    IpcLogLevel, IpcPointerPhase, IpcRestartState, IpcRuntimeControl, IpcRuntimeDiagnostic,
    IpcRuntimeStatus, IpcScrollUnit, IpcSeekOutcome, IpcServer, IpcStageCamera3dSnapshot,
    IpcStageEditCommand, IpcStageInspectElement, IpcStageInspectSnapshot, IpcStageInspectTarget,
    IpcStagePickResult, IpcStageProvenance, RunnerToHost, SHARED_SURFACE_SLOTS, SharedPixelFormat,
    SharedSurfaceBackend, SharedSurfaceHandle, generate_auth_token, shared_texture_descriptor,
};

use crate::model::EditorProject;
use crate::ui::viewport::{ViewportPlaybackState, ViewportSeekFreezeState, ViewportSyncSet};

/// Maximum number of recent child `stderr` lines retained for crash diagnostics.
const MAX_STDERR_TAIL_LINES: usize = 48;

/// Graceful wait timeout before force-killing the runner child process on shutdown/restart.
const CHILD_SHUTDOWN_GRACE: Duration = Duration::from_millis(350);

/// Touch pointer namespace bit used to distinguish touch contacts from mouse pointers over IPC.
const TOUCH_POINTER_ID_BIT: u64 = 1u64 << 63;

/// Maximum bounded shared-surface import fallback attempts before surfacing a terminal host error.
const MAX_SURFACE_IMPORT_RETRIES: u32 = 3;

/// Host-side presented GPU frame tracking confirming which `project_epoch`, `frame_seq`, and
/// applied `control_request_id` are currently bound (and SHM-uploaded if applicable) onto
/// [`HirakuCanvas`] for viewport rendering.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EnginePresentedFrameStatus {
    pub presented_project_epoch: u64,
    pub presented_frame_seq: u64,
    pub presented_request_id: u64,
    pub surface_generation: u64,
}

/// Dynamic project asset root for the Editor host's own Bevy `AssetServer` (used by 3D glTF
/// character previews, video previews, and UASTC asset previews when switching projects from Hub).
#[derive(Resource, Clone)]
pub struct EditorDynamicAssetRoot {
    root: Arc<arc_swap::ArcSwap<PathBuf>>,
}

impl EditorDynamicAssetRoot {
    pub fn set(&self, root: PathBuf) {
        self.root.store(Arc::new(root));
    }

    pub fn current(&self) -> PathBuf {
        (*self.root.load_full()).clone()
    }
}

struct EditorDirectoryAssetReader {
    root: Arc<arc_swap::ArcSwap<PathBuf>>,
}

impl EditorDirectoryAssetReader {
    fn full_path(&self, path: &Path) -> PathBuf {
        let root = self.root.load_full();
        root.join(path)
    }
}

fn map_asset_io_error(error: std::io::Error, path: &Path) -> AssetReaderError {
    if error.kind() == std::io::ErrorKind::NotFound {
        AssetReaderError::NotFound(path.to_path_buf())
    } else {
        error.into()
    }
}

impl AssetReader for EditorDirectoryAssetReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<VecReader, AssetReaderError> {
        let full = self.full_path(path);
        let bytes = std::fs::read(&full).map_err(|err| map_asset_io_error(err, path))?;
        Ok(VecReader::new(bytes))
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<VecReader, AssetReaderError> {
        let mut meta_os = self.full_path(path).into_os_string();
        meta_os.push(".meta");
        let meta_full = PathBuf::from(meta_os);
        let bytes = std::fs::read(&meta_full).map_err(|err| map_asset_io_error(err, path))?;
        Ok(VecReader::new(bytes))
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        let full = self.full_path(path);
        let read_dir = std::fs::read_dir(&full).map_err(|err| map_asset_io_error(err, path))?;
        let mut entries = Vec::new();
        for entry in read_dir.flatten() {
            entries.push(path.join(entry.file_name()));
        }
        entries.sort();
        Ok(Box::new(stream::iter(entries)))
    }

    async fn is_directory<'a>(&'a self, path: &'a Path) -> Result<bool, AssetReaderError> {
        let full = self.full_path(path);
        Ok(full.is_dir())
    }
}

/// Initializes Bevy's worker task pools with 8 MiB stacks (matching `hiraku_engine`) so large HKS
/// compilations and BSN UI trees never overflow small OS thread stacks, and registers a dynamic
/// default `AssetSource` so Editor-side previews (glTF, video, UASTC) track project switches.
///
/// Must be called **before** `DefaultPlugins` is added to `app`.
pub fn configure_host_app(app: &mut App, initial_asset_root: PathBuf) {
    init_editor_task_pools();
    let shared_root = Arc::new(arc_swap::ArcSwap::from_pointee(initial_asset_root));
    app.insert_resource(EditorDynamicAssetRoot {
        root: Arc::clone(&shared_root),
    });
    app.register_asset_source(
        AssetSourceId::Default,
        AssetSourceBuilder::new(move || {
            Box::new(EditorDirectoryAssetReader {
                root: Arc::clone(&shared_root),
            })
        }),
    );
}

fn init_editor_task_pools() {
    const WORKER_STACK_SIZE: usize = 8 * 1024 * 1024;
    let total = available_parallelism().max(1);
    let quarter = ((total as f32 * 0.25) + 0.5) as usize;
    let io_threads = quarter.min(total).clamp(1, 4);
    let rem_after_io = total.saturating_sub(io_threads);
    let async_threads = quarter.min(rem_after_io).clamp(1, 4);
    let compute_threads = rem_after_io.saturating_sub(async_threads).max(1);

    IoTaskPool::get_or_init(|| {
        TaskPoolBuilder::default()
            .num_threads(io_threads)
            .stack_size(WORKER_STACK_SIZE)
            .thread_name("IO Task Pool".to_string())
            .build()
    });
    AsyncComputeTaskPool::get_or_init(|| {
        TaskPoolBuilder::default()
            .num_threads(async_threads)
            .stack_size(WORKER_STACK_SIZE)
            .thread_name("Async Compute Task Pool".to_string())
            .build()
    });
    ComputeTaskPool::get_or_init(|| {
        TaskPoolBuilder::default()
            .num_threads(compute_threads)
            .stack_size(WORKER_STACK_SIZE)
            .thread_name("Compute Task Pool".to_string())
            .build()
    });
}

/// Lifecycle state of the isolated headless Engine runner process.
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq)]
pub enum EngineProcessState {
    #[default]
    Starting,
    Running {
        pid: u32,
        backend: SharedSurfaceBackend,
    },
    Crashed {
        exit_code: Option<i32>,
        message: String,
        stderr_tail: Vec<String>,
    },
}

/// Request message to respawn the headless Engine runner process (e.g. from the Crash Recovery
/// Banner "Restart Engine" button).
#[derive(Message, Clone, Copy, Debug, Default)]
pub struct EngineRestartRequest;

/// Request message to advance the paused Engine runner by a single frame (`HostToRunner::StepFrame`).
#[derive(Message, Clone, Copy, Debug, Default)]
pub struct EngineStepFrameRequest;

/// Configuration for [`EngineIpcHostPlugin`].
#[derive(Clone, Debug)]
pub struct EngineIpcHostConfig {
    pub project_root: PathBuf,
    pub storage_dir: Option<PathBuf>,
    pub initial_paused: bool,
    /// Optional explicit path to the engine runner binary (defaults to `std::env::current_exe()`).
    pub runner_binary: Option<PathBuf>,
    /// Whether to spawn the engine runner automatically on startup (defaults to `true`).
    pub auto_spawn: bool,
}

impl EngineIpcHostConfig {
    pub fn new(
        project_root: PathBuf,
        storage_dir: Option<PathBuf>,
        initial_paused: bool,
    ) -> Self {
        Self {
            project_root,
            storage_dir,
            initial_paused,
            runner_binary: None,
            auto_spawn: true,
        }
    }

    pub fn with_runner_binary(mut self, path: impl Into<PathBuf>) -> Self {
        self.runner_binary = Some(path.into());
        self
    }
}

/// Host-side plugin bridging the native Editor UI with an isolated Engine runner process over IPC.
pub struct EngineIpcHostPlugin {
    config: EngineIpcHostConfig,
}

impl EngineIpcHostPlugin {
    pub fn new(
        project_root: PathBuf,
        storage_dir: Option<PathBuf>,
        initial_paused: bool,
    ) -> Self {
        Self {
            config: EngineIpcHostConfig::new(project_root, storage_dir, initial_paused),
        }
    }

    pub fn with_config(config: EngineIpcHostConfig) -> Self {
        Self { config }
    }

    pub fn with_runner_binary(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.runner_binary = Some(path.into());
        self
    }
}

impl Plugin for EngineIpcHostPlugin {
    fn build(&self, app: &mut App) {
        let initial_canvas_image = {
            let mut images = app.world_mut().resource_mut::<Assets<Image>>();
            images.add(make_placeholder_canvas_image())
        };

        let (completions_tx, completions_rx) =
            crossbeam_channel::unbounded::<HostRenderCompletion>();
        let in_flight_gpu_acks = Arc::new(AtomicUsize::new(0));
        let gpu_poller = HostGpuFencePoller::new(Arc::clone(&in_flight_gpu_acks));
        let waker: WinitWaker = Arc::new(OnceLock::new());
        let has_render_app = app.get_sub_app_mut(RenderApp).is_some();

        let (initial_blend_space, initial_rendering_settings) =
            load_host_visual_settings(&self.config.project_root);

        app.insert_resource(HirakuCanvas::new(
            initial_canvas_image.clone(),
            UVec2::new(1920, 1080),
        ))
        .init_resource::<RuntimeControlStatus>()
        .init_resource::<EnginePresentedFrameStatus>()
        .init_resource::<Time<SceneClock>>()
        .init_resource::<RuntimeRedrawDeadline>()
        .init_resource::<RuntimeExitPolicy>()
        .insert_resource(initial_blend_space)
        .insert_resource(initial_rendering_settings)
        .init_resource::<EngineProcessState>()
        .init_resource::<StageInspectSnapshot>()
        .init_resource::<HostPauseState>()
        .init_resource::<StageEditOverlayFlags>()
        .add_message::<RuntimeControl>()
        .add_message::<HirakuPointerInput>()
        .add_message::<HirakuScrollInput>()
        .add_message::<HirakuActionInput>()
        .add_message::<RuntimeExitRequested>()
        .add_message::<EngineRestartRequest>()
        .add_message::<EngineStepFrameRequest>()
        .add_message::<StageEditCommand>()
        .add_message::<StagePickResult>()
        .insert_resource(EngineIpcHostState::new(
            self.config.clone(),
            initial_canvas_image,
            completions_rx,
            Arc::clone(&in_flight_gpu_acks),
            gpu_poller.clone(),
            Arc::clone(&waker),
            has_render_app,
        ))
        .add_systems(Startup, spawn_initial_engine_runner)
        .add_systems(
            Update,
            (
                (
                    sync_winit_event_loop_proxy,
                    handle_engine_restart_requests,
                    poll_engine_process_and_ipc,
                    apply_pending_presented_frame,
                )
                    .chain()
                    .before(ViewportSyncSet),
                forward_host_inputs_and_controls.after(ViewportSyncSet),
            ),
        )
        .add_systems(Last, shutdown_engine_on_app_exit);

        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app
                .insert_resource(HostRenderSharedHandles {
                    completions_tx,
                    in_flight_gpu_acks,
                    gpu_poller,
                    waker,
                })
                .init_resource::<ExtractedHostRenderWork>()
                .init_resource::<RenderImportedSurfaces>()
                .add_systems(ExtractSchedule, extract_host_render_work)
                .add_systems(
                    Render,
                    (
                        import_and_sync_shared_surfaces
                            .in_set(RenderSystems::PrepareAssets)
                            .after(prepare_assets::<GpuImage>),
                        flush_deferred_gpu_acks.in_set(RenderSystems::Cleanup),
                    ),
                );
        }
    }
}

fn load_host_visual_settings(project_root: &Path) -> (BlendSpace, RenderingSettings) {
    crate::model::settings_doc::ProjectSettingsDocument::load(&project_root.join("settings.hson"))
        .map(|doc| (doc.blend_space, doc.rendering))
        .unwrap_or_default()
}

fn make_placeholder_canvas_image() -> Image {
    Image::new_fill(
        Extent3d {
            width: 16,
            height: 16,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[8, 9, 11, 255],
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    )
}

fn make_imported_slot_placeholder(width: u32, height: u32, format: SharedPixelFormat) -> Image {
    let mut image = Image::new_uninit(
        Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        format.texture_format(),
        RenderAssetUsages::MAIN_WORLD,
    );
    image.texture_view_descriptor = Some(TextureViewDescriptor {
        label: Some("hiraku_ipc_shared_surface_view"),
        format: Some(format.view_format()),
        ..default()
    });
    image
}

// ---------------------------------------------------------------------------
// Main World <-> RenderApp Shared Surface Bridge
// ---------------------------------------------------------------------------

struct PendingSurfaceImport {
    generation: u64,
    width: u32,
    height: u32,
    format: SharedPixelFormat,
    slots: [SharedSurfaceHandle; SHARED_SURFACE_SLOTS],
    fds: ImportedFds,
    slot_ids: [AssetId<Image>; SHARED_SURFACE_SLOTS],
    imported_ready: Arc<AtomicBool>,
    import_error: Arc<OnceLock<String>>,
}

type DeferredAckSink = Arc<arc_swap::ArcSwapOption<crossbeam_channel::Sender<HostToRunner>>>;

struct DeferredGpuAck {
    ack: HostToRunner,
    sink: DeferredAckSink,
}

impl DeferredGpuAck {
    fn deliver(self) {
        if let Some(tx) = self.sink.load().as_ref() {
            let _ = tx.send(self.ack);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingShmUpload {
    session_id: u64,
    generation: u64,
    slot: u8,
    width: u32,
    height: u32,
    frame_seq: u64,
    project_epoch: u64,
    applied_request_id: u64,
}

/// Lightweight background poller that parks on a `Condvar` at 0% CPU when idle and non-blockingly
/// polls `wgpu::Device::poll(PollType::Poll)` while deferred displayed-slot `AckFrame` fences are
/// in flight so `wgpu_core` fires `on_submitted_work_done` within sub-millisecond latency without
/// forcing redundant full-Editor `RequestRedraw` frames.
struct HostGpuFencePollerInner {
    device: Mutex<Option<wgpu::Device>>,
    cvar: Condvar,
    in_flight: Arc<AtomicUsize>,
    shutdown: AtomicBool,
}

#[derive(Clone)]
struct HostGpuFencePoller {
    inner: Arc<HostGpuFencePollerInner>,
}

impl HostGpuFencePoller {
    fn new(in_flight: Arc<AtomicUsize>) -> Self {
        Self {
            inner: Arc::new(HostGpuFencePollerInner {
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
                .name("hiraku-ipc-host-gpu-poll".into())
                .spawn(move || run_host_gpu_fence_poller(inner));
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

fn run_host_gpu_fence_poller(inner: Arc<HostGpuFencePollerInner>) {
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

struct HostInFlightAckGuard {
    in_flight: Arc<AtomicUsize>,
    count: usize,
}

impl Drop for HostInFlightAckGuard {
    fn drop(&mut self) {
        self.in_flight.fetch_sub(self.count, Ordering::AcqRel);
    }
}

enum HostRenderCompletion {
    ShmPresented(PendingShmUpload),
    ShmSyncError { session_id: u64, message: String },
}

#[derive(Resource, Default)]
struct ExtractedHostRenderWork {
    clear_imported_surfaces: bool,
    pending_imports: Vec<PendingSurfaceImport>,
    pending_shm_syncs: Vec<PendingShmUpload>,
    pending_gpu_acks: Vec<DeferredGpuAck>,
    retired_generations: Vec<u64>,
}

#[derive(Resource, Clone)]
struct HostRenderSharedHandles {
    completions_tx: crossbeam_channel::Sender<HostRenderCompletion>,
    in_flight_gpu_acks: Arc<AtomicUsize>,
    gpu_poller: HostGpuFencePoller,
    waker: WinitWaker,
}

#[derive(Resource, Default)]
struct RenderImportedSurfaces {
    generations: HashMap<u64, [ImportedSharedSurface; SHARED_SURFACE_SLOTS]>,
}

fn extract_host_render_work(
    mut main_world: ResMut<MainWorld>,
    mut work: ResMut<ExtractedHostRenderWork>,
) {
    let Some(mut host_res) = main_world.get_resource_mut::<EngineIpcHostState>() else {
        return;
    };
    let host = host_res.bypass_change_detection();
    if host.clear_all_render_surfaces {
        host.clear_all_render_surfaces = false;
        work.clear_imported_surfaces = true;
        work.pending_imports.clear();
        work.pending_shm_syncs.clear();
        work.pending_gpu_acks.clear();
        work.retired_generations.clear();
    }
    work.pending_imports.append(&mut host.pending_imports);
    work.pending_shm_syncs.append(&mut host.pending_shm_syncs);
    work.pending_gpu_acks.append(&mut host.pending_gpu_acks);
    work.retired_generations
        .append(&mut host.retired_generations);
}

fn import_and_sync_shared_surfaces(
    mut work: ResMut<ExtractedHostRenderWork>,
    shared: Res<HostRenderSharedHandles>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    mut gpu_images: ResMut<RenderAssets<GpuImage>>,
    mut imported: ResMut<RenderImportedSurfaces>,
) {
    if std::mem::take(&mut work.clear_imported_surfaces) {
        imported.generations.clear();
    }
    let pending_imports = std::mem::take(&mut work.pending_imports);
    let pending_shm_syncs = std::mem::take(&mut work.pending_shm_syncs);
    let retired_generations = std::mem::take(&mut work.retired_generations);

    for retired in retired_generations {
        imported.generations.remove(&retired);
    }

    let mut finished_any_import = false;
    for req in pending_imports {
        let device = render_device.wgpu_device();
        let mut opened = Vec::with_capacity(SHARED_SURFACE_SLOTS);
        let mut open_err = None;
        for handle in &req.slots {
            match ImportedSharedSurface::open_with_imported_fds(
                device,
                req.width,
                req.height,
                req.format,
                handle,
                &req.fds,
            ) {
                Ok(surface) => opened.push(surface),
                Err(err) => {
                    open_err = Some(err);
                    break;
                }
            }
        }

        match (
            open_err,
            <[ImportedSharedSurface; SHARED_SURFACE_SLOTS]>::try_from(opened),
        ) {
            (None, Ok(surfaces)) => {
                let sampler =
                    render_device.create_sampler(&ImageSamplerDescriptor::linear().as_wgpu());
                let view_desc = TextureViewDescriptor {
                    label: Some("hiraku_ipc_shared_surface_view"),
                    format: Some(req.format.view_format()),
                    ..default()
                };
                let tex_desc = shared_texture_descriptor(
                    Some("hiraku_ipc_shared_surface"),
                    req.width,
                    req.height,
                    req.format,
                );

                for (slot_id, surface) in req.slot_ids.into_iter().zip(surfaces.iter()) {
                    let bevy_tex = BevyTexture::from(surface.texture().clone());
                    let texture_view = bevy_tex.create_view(&view_desc);
                    gpu_images.insert(
                        slot_id,
                        GpuImage {
                            texture: bevy_tex,
                            texture_view,
                            sampler: sampler.clone(),
                            texture_descriptor: tex_desc.clone(),
                            texture_view_descriptor: Some(view_desc.clone()),
                            had_data: false,
                        },
                    );
                }

                imported.generations.insert(req.generation, surfaces);
                req.imported_ready.store(true, Ordering::Release);
                finished_any_import = true;
            }
            (Some(err), _) => {
                let msg = format!(
                    "Failed to import shared GPU surface generation {}: {err}",
                    req.generation
                );
                bevy::log::error!("{msg}");
                let _ = req.import_error.set(msg);
                finished_any_import = true;
            }
            (None, Err(_)) => unreachable!("opened exactly SHARED_SURFACE_SLOTS surfaces"),
        }
    }
    if finished_any_import {
        // Wake Winit's reactive desktop event loop (`WinitSettings::desktop_app`) immediately
        // once `RenderApp` finishes importing a new shared GPU surface generation so
        // `apply_pending_presented_frame` runs on the next `MainWorld` frame without waiting
        // for an OS mouse/keyboard event.
        poke_winit_loop(&shared.waker);
    }

    let mut sent_any_completion = false;
    for upload in pending_shm_syncs {
        let Some(pair) = imported.generations.get(&upload.generation) else {
            continue;
        };
        let Some(surface) = pair.get(upload.slot as usize) else {
            continue;
        };
        if !surface.backend().is_zero_copy() {
            match surface.sync_from_shared_memory(&render_queue) {
                Ok(()) => {
                    let _ = shared
                        .completions_tx
                        .send(HostRenderCompletion::ShmPresented(upload));
                    sent_any_completion = true;
                }
                Err(err) => {
                    let msg = format!(
                        "SHM shared surface upload failed (gen={}, slot={}): {err}",
                        upload.generation, upload.slot
                    );
                    bevy::log::warn!("{msg}");
                    let _ = shared
                        .completions_tx
                        .send(HostRenderCompletion::ShmSyncError {
                            session_id: upload.session_id,
                            message: msg,
                        });
                    sent_any_completion = true;
                }
            }
        } else {
            let _ = shared
                .completions_tx
                .send(HostRenderCompletion::ShmPresented(upload));
            sent_any_completion = true;
        }
    }
    if sent_any_completion {
        poke_winit_loop(&shared.waker);
    }
}

fn flush_deferred_gpu_acks_with<F>(
    pending_gpu_acks: &mut Vec<DeferredGpuAck>,
    in_flight_gpu_acks: &Arc<AtomicUsize>,
    waker: WinitWaker,
    register_gpu_fence: F,
) where
    F: FnOnce(Box<dyn FnOnce() + Send + 'static>),
{
    let batch = std::mem::take(pending_gpu_acks);
    if batch.is_empty() {
        return;
    }
    let in_flight = Arc::clone(in_flight_gpu_acks);
    let count = batch.len();
    in_flight.fetch_add(count, Ordering::AcqRel);
    let guard = HostInFlightAckGuard { in_flight, count };
    register_gpu_fence(Box::new(move || {
        let _guard = guard;
        for deferred in batch {
            deferred.deliver();
        }
        drop(_guard);
        poke_winit_loop(&waker);
    }));
}

fn flush_deferred_gpu_acks(
    mut work: ResMut<ExtractedHostRenderWork>,
    shared: Res<HostRenderSharedHandles>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
) {
    // Non-blocking poll so completed GPU fences fire promptly.
    let _ = render_device.poll(PollType::Poll);

    flush_deferred_gpu_acks_with(
        &mut work.pending_gpu_acks,
        &shared.in_flight_gpu_acks,
        Arc::clone(&shared.waker),
        |cb| {
            render_queue.on_submitted_work_done(cb);
        },
    );
    if shared.in_flight_gpu_acks.load(Ordering::Acquire) > 0 {
        shared
            .gpu_poller
            .notify_submitted(render_device.wgpu_device());
    }
}

// ---------------------------------------------------------------------------
// Child Process & Framed IPC Session Management
// ---------------------------------------------------------------------------

enum IncomingIpcEvent {
    Connected,
    Message(RunnerToHost, ImportedFds),
    Disconnected(String),
}

type WinitWaker = Arc<OnceLock<bevy::winit::EventLoopProxy<WinitUserEvent>>>;

fn poke_winit_loop(waker: &WinitWaker) {
    if let Some(proxy) = waker.get() {
        let _ = proxy.send_event(WinitUserEvent::WakeUp);
    }
}

struct ActiveRunnerSession {
    child: Child,
    outbound_tx: DeferredAckSink,
    inbound_rx: crossbeam_channel::Receiver<IncomingIpcEvent>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    shutdown_flag: Arc<AtomicBool>,
    io_thread: Option<JoinHandle<()>>,
    stdout_thread: Option<JoinHandle<()>>,
    stderr_thread: Option<JoinHandle<()>>,
    shutdown_initiated: bool,
    connected: bool,
    ipc_disconnected: Option<String>,
    disconnect_observed_at: Option<Instant>,
}

fn write_engine_log_line<W: Write>(writer: &mut W, line: &str) {
    let _ = writeln!(writer, "[engine] {line}");
    let _ = writer.flush();
}

fn emit_engine_log_line(line: &str) {
    let stdout = std::io::stdout();
    let mut handle = stdout.lock();
    write_engine_log_line(&mut handle, line);
}

fn format_ipc_log_line(level: IpcLogLevel, target: &str, message: &str) -> String {
    let level_tag = match level {
        IpcLogLevel::Trace => "TRACE",
        IpcLogLevel::Debug => "DEBUG",
        IpcLogLevel::Info => "INFO",
        IpcLogLevel::Warn => "WARN",
        IpcLogLevel::Error => "ERROR",
    };
    if target.is_empty() {
        format!("{level_tag} {message}")
    } else {
        format!("{level_tag} {target}: {message}")
    }
}

fn drain_child_output_lines<R: Read, F: FnMut(&str)>(
    reader: R,
    stderr_tail: Option<&Arc<Mutex<VecDeque<String>>>>,
    mut emit: F,
) {
    let mut buf_reader = BufReader::new(reader);
    let mut raw = Vec::new();
    loop {
        raw.clear();
        match buf_reader.read_until(b'\n', &mut raw) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&raw);
                let trimmed = text.trim_end_matches(['\r', '\n']).trim_end();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(tail_buf) = stderr_tail
                    && let Ok(mut buf) = tail_buf.lock()
                {
                    if buf.len() >= MAX_STDERR_TAIL_LINES {
                        buf.pop_front();
                    }
                    buf.push_back(trimmed.to_string());
                }
                emit(trimmed);
            }
        }
    }
}

impl ActiveRunnerSession {
    fn spawn(
        runner_binary: &Path,
        project_root: &Path,
        storage_dir: Option<&Path>,
        start_paused: bool,
        waker: WinitWaker,
    ) -> Result<Self, String> {
        let server = IpcServer::bind_local()
            .map_err(|err| format!("Failed to bind local IPC server: {err}"))?;
        server
            .set_nonblocking(true)
            .map_err(|err| format!("Failed to configure IPC server: {err}"))?;
        let endpoint_arg = server.endpoint().to_cli_arg();
        let token = generate_auth_token();

        let mut cmd = Command::new(runner_binary);
        cmd.arg("--engine-ipc")
            .arg(&endpoint_arg)
            .arg("--ipc-token")
            .arg(&token)
            .arg("--project-dir")
            .arg(project_root);
        if let Some(storage) = storage_dir {
            cmd.arg("--storage-dir").arg(storage);
        }
        if start_paused {
            cmd.arg("--start-paused");
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|err| {
            format!(
                "Failed to spawn engine runner `{}`: {err}",
                runner_binary.display()
            )
        })?;

        let stdout_thread = child.stdout.take().and_then(|stdout| {
            std::thread::Builder::new()
                .name("hiraku-ipc-stdout".into())
                .spawn(move || {
                    drain_child_output_lines(stdout, None, emit_engine_log_line);
                })
                .ok()
        });

        let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_STDERR_TAIL_LINES)));
        let stderr_thread = child.stderr.take().and_then(|stderr| {
            let tail_buf = Arc::clone(&stderr_tail);
            std::thread::Builder::new()
                .name("hiraku-ipc-stderr".into())
                .spawn(move || {
                    drain_child_output_lines(stderr, Some(&tail_buf), emit_engine_log_line);
                })
                .ok()
        });

        let (outbound_tx, outbound_rx) = crossbeam_channel::unbounded::<HostToRunner>();
        let (inbound_tx, inbound_rx) = crossbeam_channel::unbounded::<IncomingIpcEvent>();
        let shutdown_flag = Arc::new(AtomicBool::new(false));
        let bg_shutdown = Arc::clone(&shutdown_flag);

        let io_thread = std::thread::Builder::new()
            .name("hiraku-ipc-host-io".into())
            .spawn(move || {
                run_host_ipc_io_thread(server, token, outbound_rx, inbound_tx, bg_shutdown, waker);
            })
            .map_err(|err| format!("Failed to spawn IPC I/O thread: {err}"))?;

        Ok(Self {
            child,
            outbound_tx: Arc::new(arc_swap::ArcSwapOption::from_pointee(outbound_tx)),
            inbound_rx,
            stderr_tail,
            shutdown_flag,
            io_thread: Some(io_thread),
            stdout_thread,
            stderr_thread,
            shutdown_initiated: false,
            connected: false,
            ipc_disconnected: None,
            disconnect_observed_at: None,
        })
    }

    fn try_send(&self, msg: HostToRunner) -> Result<(), String> {
        let guard = self.outbound_tx.load();
        let Some(tx) = guard.as_ref() else {
            return Err("Engine IPC outbound channel is closed".to_string());
        };
        tx.send(msg)
            .map_err(|_| "Engine IPC writer thread disconnected".to_string())
    }

    fn ack_sink(&self) -> DeferredAckSink {
        Arc::clone(&self.outbound_tx)
    }

    fn stderr_lines(&self) -> Vec<String> {
        self.stderr_tail
            .lock()
            .map(|buf| buf.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn drain_stderr_lines(&mut self) -> Vec<String> {
        if let Some(handle) = self.stdout_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_thread.take() {
            let _ = handle.join();
        }
        self.stderr_lines()
    }

    fn shutdown_and_reap(&mut self) {
        if !self.shutdown_initiated {
            self.shutdown_initiated = true;
            self.shutdown_flag.store(true, Ordering::Release);
            if let Some(tx) = self.outbound_tx.swap(None) {
                let _ = tx.send(HostToRunner::Shutdown);
            }
        }

        let deadline = Instant::now() + CHILD_SHUTDOWN_GRACE;
        let mut exited = false;
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(_)) | Err(_) => {
                    exited = true;
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        if !exited {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }

        if let Some(handle) = self.io_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stdout_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ActiveRunnerSession {
    fn drop(&mut self) {
        self.shutdown_and_reap();
    }
}

fn run_host_ipc_io_thread(
    server: IpcServer,
    token: String,
    outbound_rx: crossbeam_channel::Receiver<HostToRunner>,
    inbound_tx: crossbeam_channel::Sender<IncomingIpcEvent>,
    shutdown_flag: Arc<AtomicBool>,
    waker: WinitWaker,
) {
    let mut conn = loop {
        if shutdown_flag.load(Ordering::Acquire) {
            return;
        }
        match server.try_accept() {
            Ok(Some(conn)) => break conn,
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(err) => {
                let _ = inbound_tx.send(IncomingIpcEvent::Disconnected(format!(
                    "IPC accept error: {err}"
                )));
                poke_winit_loop(&waker);
                return;
            }
        }
    };

    // Keep blocking mode on the accepted stream so the reader thread sleeps with zero CPU usage.
    let _ = conn.set_nonblocking(false);

    if let Err(err) = conn.send_message(&HostToRunner::Hello {
        protocol_version: IPC_PROTOCOL_VERSION,
        token,
    }) {
        let _ = inbound_tx.send(IncomingIpcEvent::Disconnected(format!(
            "IPC Hello handshake send failed: {err}"
        )));
        poke_winit_loop(&waker);
        return;
    }

    let mut writer_conn = match conn.try_clone() {
        Ok(cloned) => cloned,
        Err(err) => {
            let _ = inbound_tx.send(IncomingIpcEvent::Disconnected(format!(
                "IPC stream clone failed: {err}"
            )));
            poke_winit_loop(&waker);
            return;
        }
    };

    let writer_shutdown = Arc::clone(&shutdown_flag);
    let writer_inbound_tx = inbound_tx.clone();
    let writer_waker = Arc::clone(&waker);
    let writer_thread = std::thread::Builder::new()
        .name("hiraku-ipc-host-tx".into())
        .spawn(move || {
            while let Ok(msg) = outbound_rx.recv() {
                let is_shutdown = matches!(msg, HostToRunner::Shutdown);
                if let Err(err) = writer_conn.send_message(&msg) {
                    if !is_shutdown && !writer_shutdown.load(Ordering::Acquire) {
                        let _ = writer_inbound_tx.send(IncomingIpcEvent::Disconnected(format!(
                            "IPC send failed: {err}"
                        )));
                        poke_winit_loop(&writer_waker);
                    }
                    break;
                }
                if is_shutdown || writer_shutdown.load(Ordering::Acquire) {
                    break;
                }
            }
        })
        .ok();

    let _ = inbound_tx.send(IncomingIpcEvent::Connected);
    poke_winit_loop(&waker);

    loop {
        if shutdown_flag.load(Ordering::Acquire) {
            break;
        }
        match conn.recv_message_and_fds::<RunnerToHost>() {
            Ok((msg, fds)) => {
                if inbound_tx.send(IncomingIpcEvent::Message(msg, fds)).is_err() {
                    break;
                }
                poke_winit_loop(&waker);
            }
            Err(err) => {
                if !shutdown_flag.load(Ordering::Acquire) {
                    let _ = inbound_tx.send(IncomingIpcEvent::Disconnected(err.to_string()));
                    poke_winit_loop(&waker);
                }
                break;
            }
        }
    }

    if let Some(handle) = writer_thread {
        let _ = handle.join();
    }
}

// ---------------------------------------------------------------------------
// Main-World Surface Bookkeeping & Host Resource
// ---------------------------------------------------------------------------

struct SurfaceGenerationEntry {
    backend: SharedSurfaceBackend,
    width: u32,
    height: u32,
    handles: [Handle<Image>; SHARED_SURFACE_SLOTS],
    imported_ready: Arc<AtomicBool>,
    import_error: Arc<OnceLock<String>>,
    import_failure_reported: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SlotLease {
    generation: u64,
    slot: u8,
    frame_seq: u64,
}

impl SlotLease {
    fn ack_message(self) -> HostToRunner {
        HostToRunner::AckFrame {
            surface_generation: self.generation,
            slot: self.slot,
            frame_seq: self.frame_seq,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct CanvasSurfaceMeta {
    logical_size: UVec2,
    render_size: UVec2,
    render_scale: f32,
}

impl CanvasSurfaceMeta {
    fn resolve(physical_w: u32, physical_h: u32, logical: [u32; 2], scale: f32) -> Self {
        let render_size = UVec2::new(physical_w.max(1), physical_h.max(1));
        let logical_size = if logical[0] > 0 && logical[1] > 0 {
            UVec2::new(logical[0], logical[1])
        } else {
            render_size
        };
        let render_scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        Self {
            logical_size,
            render_size,
            render_scale,
        }
    }

    fn apply_to(self, canvas: &mut HirakuCanvas) {
        canvas.size = self.logical_size.max(UVec2::ONE);
        canvas.render_size = self.render_size.max(UVec2::ONE);
        canvas.render_scale = if self.render_scale.is_finite() && self.render_scale > 0.0 {
            self.render_scale
        } else {
            1.0
        };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingFrame {
    generation: u64,
    slot: u8,
    width: u32,
    height: u32,
    logical_size: [u32; 2],
    render_scale_bits: u32,
    frame_seq: u64,
    project_epoch: u64,
    applied_request_id: u64,
}

impl PendingFrame {
    fn lease(self) -> SlotLease {
        SlotLease {
            generation: self.generation,
            slot: self.slot,
            frame_seq: self.frame_seq,
        }
    }

    fn canvas_meta(self, fallback: Option<CanvasSurfaceMeta>) -> CanvasSurfaceMeta {
        let scale = f32::from_bits(self.render_scale_bits);
        let logical = if self.logical_size[0] > 0 && self.logical_size[1] > 0 {
            self.logical_size
        } else if let Some(fb) = fallback {
            [fb.logical_size.x, fb.logical_size.y]
        } else {
            [self.width.max(1), self.height.max(1)]
        };
        let effective_scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else if let Some(fb) = fallback {
            fb.render_scale
        } else {
            1.0
        };
        CanvasSurfaceMeta::resolve(self.width, self.height, logical, effective_scale)
    }
}

/// Pure host-side frame slot lease tracker.
///
/// Ensures every [`RunnerToHost::FrameReady`] lease received from a strict-ownership runner is
/// eventually released with a matching [`HostToRunner::AckFrame`] (carrying `(generation, slot,
/// frame_seq)`), including when:
/// - a newer `FrameReady` overwrites an unpresented `pending` frame,
/// - a `pending` frame is discarded due to missing generation or GPU surface import failure,
/// - intermediate seek frames arrive while the viewport is frozen on a pinned slot,
/// - a newly presented frame replaces the previously displayed slot, or
/// - a seek freeze ends and unpins the previously held freeze slot.
#[derive(Default, Debug)]
struct HostFrameAckTracker {
    displayed: Option<SlotLease>,
    pinned_freeze: Option<SlotLease>,
    pending: Option<PendingFrame>,
}

#[derive(Default, Debug, PartialEq)]
struct SyncFreezeAcks {
    /// Never-presented frames discarded immediately without GPU sampling.
    immediate_acks: Vec<HostToRunner>,
    /// Previously displayed/pinned frames whose ACKs must wait for host GPU completion.
    deferred_displayed_acks: Vec<HostToRunner>,
    /// When a rapid re-seek releases a non-pinned `displayed` slot, restores `canvas.image` to the
    /// still-owned pinned freeze slot.
    restored_canvas: Option<SlotLease>,
}

impl HostFrameAckTracker {
    fn clear(&mut self) {
        self.displayed = None;
        self.pinned_freeze = None;
        self.pending = None;
    }

    fn pending_frame(&self) -> Option<PendingFrame> {
        self.pending
    }

    fn is_held(&self, lease: SlotLease) -> bool {
        self.displayed == Some(lease) || self.pinned_freeze == Some(lease)
    }

    /// Reconciles `pinned_freeze` against the actual `(generation, slot)` currently held by
    /// `ViewportSeekFreezeState::frozen_frame` (falling back to `displayed` if unresolved).
    ///
    /// If the viewport unfroze and immediately re-captured a new `frozen_frame` before the host
    /// observed `!is_frozen`, this updates `pinned_freeze` to the newly captured slot and returns
    /// a deferred displayed-slot ACK for the stale previously pinned slot.
    fn reconcile_pinned_freeze(&mut self, frozen_slot: Option<(u64, u8)>) -> Option<HostToRunner> {
        let target_pinned = if let Some((fg, fs)) = frozen_slot {
            if let Some(p) = self.pinned_freeze
                && (p.generation, p.slot) == (fg, fs)
            {
                Some(p)
            } else if let Some(d) = self.displayed
                && (d.generation, d.slot) == (fg, fs)
            {
                Some(d)
            } else if let Some(pend) = self.pending
                && (pend.generation, pend.slot) == (fg, fs)
            {
                Some(pend.lease())
            } else {
                self.pinned_freeze.or(self.displayed)
            }
        } else {
            self.pinned_freeze.or(self.displayed)
        };

        if target_pinned == self.pinned_freeze {
            return None;
        }
        let old_pinned = self.pinned_freeze;
        self.pinned_freeze = target_pinned;
        old_pinned
            .filter(|&old| self.displayed != Some(old) && self.pinned_freeze != Some(old))
            .map(SlotLease::ack_message)
    }

    /// Synchronizes freeze pinning and active-seek slot protection with
    /// [`ViewportSeekFreezeState`].
    ///
    /// - When unfreezing (`!is_frozen`), defers ACKing the unpinned freeze slot (if no longer
    ///   displayed) until host GPU completion.
    /// - When frozen, reconciles `pinned_freeze` against `frozen_slot` (the actual handle held by
    ///   `ViewportSeekFreezeState::frozen_frame`), defer-ACKing any superseded stale freeze slot.
    /// - When frozen and awaiting seek completion (`awaiting_seek`), immediately drops & ACKs any
    ///   queued never-presented `pending` frame AND releases any non-pinned `displayed` slot
    ///   (deferring its ACK through the GPU fence and reverting `displayed` / `canvas.image` +
    ///   `canvas.size` back to `pinned_freeze`).
    fn sync_freeze_and_seek(
        &mut self,
        is_frozen: bool,
        awaiting_seek: bool,
        frozen_slot: Option<(u64, u8)>,
    ) -> SyncFreezeAcks {
        let mut out = SyncFreezeAcks::default();
        if is_frozen {
            if let Some(stale_pinned_ack) = self.reconcile_pinned_freeze(frozen_slot) {
                out.deferred_displayed_acks.push(stale_pinned_ack);
            }
            if awaiting_seek && let Some(pinned) = self.pinned_freeze {
                if let Some(pending_ack) = self.drop_pending_frame() {
                    out.immediate_acks.push(pending_ack);
                }
                if let Some(disp) = self.displayed
                    && disp != pinned
                {
                    self.displayed = Some(pinned);
                    out.deferred_displayed_acks.push(disp.ack_message());
                    out.restored_canvas = Some(pinned);
                }
            }
        } else if let Some(pinned) = self.pinned_freeze.take()
            && self.displayed != Some(pinned)
        {
            out.deferred_displayed_acks.push(pinned.ack_message());
        }
        out
    }

    /// Records a newly received [`RunnerToHost::FrameReady`] and returns any immediate ACKs for
    /// frames superseded or discarded without presentation.
    fn on_frame_ready(
        &mut self,
        frame: PendingFrame,
        discard_during_active_seek: bool,
    ) -> Vec<HostToRunner> {
        let mut acks = Vec::new();
        let incoming = frame.lease();
        if discard_during_active_seek && self.pinned_freeze.is_some() {
            if let Some(prev) = self.pending.take() {
                let prev_lease = prev.lease();
                if prev_lease != incoming && !self.is_held(prev_lease) {
                    acks.push(prev_lease.ack_message());
                }
            }
            if !self.is_held(incoming) {
                acks.push(incoming.ack_message());
            }
            return acks;
        }

        if let Some(prev) = self.pending.replace(frame) {
            let prev_lease = prev.lease();
            if prev_lease != incoming && !self.is_held(prev_lease) {
                acks.push(prev_lease.ack_message());
            }
        }
        acks
    }

    /// Drops the current unpresented `pending` frame (e.g. missing generation, import failure, or
    /// active seek discard) and returns its ACK unless that exact lease is currently held.
    fn drop_pending_frame(&mut self) -> Option<HostToRunner> {
        let frame = self.pending.take()?;
        let lease = frame.lease();
        (!self.is_held(lease)).then(|| lease.ack_message())
    }

    /// Promotes `pending` to `displayed`, returning the presented frame and an ACK for the
    /// previously displayed slot when it is no longer pinned or displayed.
    fn present_pending_frame(&mut self) -> Option<(PendingFrame, Option<HostToRunner>)> {
        let frame = self.pending.take()?;
        let new_lease = frame.lease();
        let prev_displayed = self.displayed.replace(new_lease);
        let ack = prev_displayed
            .filter(|&prev| prev != new_lease && self.pinned_freeze != Some(prev))
            .map(SlotLease::ack_message);
        Some((frame, ack))
    }

    fn retireable_generations(&self, existing: impl Iterator<Item = u64>) -> Vec<u64> {
        let Some(current_gen) = self.displayed.map(|d| d.generation) else {
            return Vec::new();
        };
        let pinned_gen = self.pinned_freeze.map(|p| p.generation);
        let pending_gen = self.pending.map(|p| p.generation);
        existing
            .filter(|&g| g < current_gen && pinned_gen != Some(g) && pending_gen != Some(g))
            .collect()
    }
}

fn status_is_actively_seeking(status: &RuntimeControlStatus) -> bool {
    status.seeking
        || status.settling
        || matches!(status.restart, RestartState::Compiling | RestartState::Applying)
}

/// Returns `true` while the viewport is frozen and the target seek has not yet completed —
/// including pre-activation (right after `begin_seek`, before the runner's first
/// `Compiling`/`seeking` status arrives) and active seeking.
///
/// Once active seeking has been observed (either via `ViewportSeekFreezeState::observed_seek_active`
/// or earlier in the same IPC poll batch) and `status` transitions to `!seeking` with `ready` or
/// `RestartState::Restarted` (or `RestartState::Failed`), this immediately returns `false` even
/// before `tick_seek_freeze_state` clears `awaiting_seek_finish`, so a destination `FrameReady`
/// arriving right behind `StatusUpdate` is never discarded.
fn freeze_is_awaiting_seek(
    freeze: Option<&ViewportSeekFreezeState>,
    status: &RuntimeControlStatus,
    observed_seek_active_during_freeze: bool,
) -> bool {
    let Some(f) = freeze else {
        return false;
    };
    if !f.is_frozen() || status.restart == RestartState::Failed {
        return false;
    }
    if status_is_actively_seeking(status) {
        return true;
    }
    if f.pending_launch.is_some() {
        return true;
    }
    if f.awaiting_seek_finish {
        let observed_active = f.observed_seek_active || observed_seek_active_during_freeze;
        let seek_completed =
            observed_active && (status.ready || status.restart == RestartState::Restarted);
        return !seek_completed;
    }
    false
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum HostProjectSwitchState {
    Active {
        project_epoch: u64,
        root: PathBuf,
        storage_dir: Option<PathBuf>,
    },
    Switching {
        from_epoch: u64,
        from_root: PathBuf,
        from_storage_dir: Option<PathBuf>,
        target_epoch: u64,
        target_root: PathBuf,
        target_storage_dir: Option<PathBuf>,
        request_id: u64,
    },
    Failed {
        active_epoch: u64,
        active_root: PathBuf,
        active_storage_dir: Option<PathBuf>,
        failed_epoch: u64,
        failed_root: PathBuf,
        failed_storage_dir: Option<PathBuf>,
        request_id: u64,
        error: String,
    },
}

#[derive(Resource)]
pub(crate) struct EngineIpcHostState {
    config: EngineIpcHostConfig,
    current_project_root: PathBuf,
    current_storage_dir: Option<PathBuf>,
    active_project_epoch: u64,
    expected_project_epoch: u64,
    next_project_epoch: u64,
    next_control_request_id: u64,
    last_logged_presented_epoch: u64,
    switch_state: HostProjectSwitchState,
    surface_import_failures: u32,
    persistent_surface_error: Option<String>,
    fallback_canvas_image: Handle<Image>,
    runner_session_id: u64,
    clear_all_render_surfaces: bool,
    pending_imports: Vec<PendingSurfaceImport>,
    pending_shm_syncs: Vec<PendingShmUpload>,
    pending_gpu_acks: Vec<DeferredGpuAck>,
    retired_generations: Vec<u64>,
    render_completions_rx: crossbeam_channel::Receiver<HostRenderCompletion>,
    #[allow(dead_code)]
    in_flight_gpu_acks: Arc<AtomicUsize>,
    gpu_poller: HostGpuFencePoller,
    waker: WinitWaker,
    has_render_app: bool,
    session: Option<ActiveRunnerSession>,
    generations: HashMap<u64, SurfaceGenerationEntry>,
    generation_meta: HashMap<u64, [CanvasSurfaceMeta; SHARED_SURFACE_SLOTS]>,
    pending_status_canvas_meta: Option<CanvasSurfaceMeta>,
    frame_acks: HostFrameAckTracker,
    observed_seek_active_during_freeze: bool,
    prev_awaiting_seek_finish: bool,
    last_sent_paused: bool,
    last_runner_error: Option<String>,
}

impl EngineIpcHostState {
    fn new(
        config: EngineIpcHostConfig,
        fallback_canvas_image: Handle<Image>,
        render_completions_rx: crossbeam_channel::Receiver<HostRenderCompletion>,
        in_flight_gpu_acks: Arc<AtomicUsize>,
        gpu_poller: HostGpuFencePoller,
        waker: WinitWaker,
        has_render_app: bool,
    ) -> Self {
        let current_project_root = config.project_root.clone();
        let current_storage_dir = config.storage_dir.clone();
        let initial_paused = config.initial_paused;
        let switch_state = HostProjectSwitchState::Active {
            project_epoch: 1,
            root: current_project_root.clone(),
            storage_dir: current_storage_dir.clone(),
        };
        Self {
            config,
            current_project_root,
            current_storage_dir,
            active_project_epoch: 1,
            expected_project_epoch: 1,
            next_project_epoch: 1,
            next_control_request_id: 0,
            last_logged_presented_epoch: 0,
            switch_state,
            surface_import_failures: 0,
            persistent_surface_error: None,
            fallback_canvas_image,
            runner_session_id: 1,
            clear_all_render_surfaces: false,
            pending_imports: Vec::new(),
            pending_shm_syncs: Vec::new(),
            pending_gpu_acks: Vec::new(),
            retired_generations: Vec::new(),
            render_completions_rx,
            in_flight_gpu_acks,
            gpu_poller,
            waker,
            has_render_app,
            session: None,
            generations: HashMap::new(),
            generation_meta: HashMap::new(),
            pending_status_canvas_meta: None,
            frame_acks: HostFrameAckTracker::default(),
            observed_seek_active_during_freeze: false,
            prev_awaiting_seek_finish: false,
            last_sent_paused: initial_paused,
            last_runner_error: None,
        }
    }

    pub(crate) fn current_project_root(&self) -> &Path {
        &self.current_project_root
    }

    fn is_switch_quarantined(&self) -> bool {
        matches!(
            self.switch_state,
            HostProjectSwitchState::Switching { .. } | HostProjectSwitchState::Failed { .. }
        ) || self.expected_project_epoch != self.active_project_epoch
    }

    fn allows_inbound_epoch(&self, msg_epoch: u64) -> bool {
        if self.is_switch_quarantined() {
            msg_epoch == self.expected_project_epoch
        } else {
            msg_epoch == 0 || msg_epoch == self.expected_project_epoch
        }
    }

    pub(crate) fn surface_import_status(&self) -> &'static str {
        if self.persistent_surface_error.is_some() {
            "failed"
        } else if self.generations.values().any(|g| {
            !g.imported_ready.load(Ordering::Acquire) && !g.import_failure_reported
        }) {
            "pending"
        } else if let Some(entry) = self
            .frame_acks
            .displayed
            .and_then(|d| self.generations.get(&d.generation))
        {
            if entry.backend.is_zero_copy() {
                "ready_zero_copy"
            } else {
                "ready_shm_fallback"
            }
        } else if self
            .generations
            .values()
            .any(|g| g.imported_ready.load(Ordering::Acquire))
        {
            "ready"
        } else {
            "uninitialized"
        }
    }

    fn alloc_request_id(&mut self) -> u64 {
        self.next_control_request_id = self.next_control_request_id.saturating_add(1);
        self.next_control_request_id
    }

    fn alloc_project_epoch(&mut self) -> u64 {
        self.next_project_epoch = self.next_project_epoch.saturating_add(1);
        self.next_project_epoch
    }

    fn committed_origin(&self) -> (u64, PathBuf, Option<PathBuf>) {
        match &self.switch_state {
            HostProjectSwitchState::Active {
                project_epoch,
                root,
                storage_dir,
            } => (*project_epoch, root.clone(), storage_dir.clone()),
            HostProjectSwitchState::Switching {
                from_epoch,
                from_root,
                from_storage_dir,
                ..
            } => (*from_epoch, from_root.clone(), from_storage_dir.clone()),
            HostProjectSwitchState::Failed {
                active_epoch,
                active_root,
                active_storage_dir,
                ..
            } => (
                *active_epoch,
                active_root.clone(),
                active_storage_dir.clone(),
            ),
        }
    }

    fn resolve_runner_binary(&self) -> Result<PathBuf, String> {
        if let Some(explicit) = &self.config.runner_binary {
            return Ok(explicit.clone());
        }
        std::env::current_exe()
            .map_err(|err| format!("Failed to locate current editor executable: {err}"))
    }

    fn clear_surface_state(&mut self) {
        let retired: Vec<u64> = self.generations.keys().copied().collect();
        self.generations.clear();
        self.generation_meta.clear();
        self.frame_acks.clear();
        self.observed_seek_active_during_freeze = false;
        self.prev_awaiting_seek_finish = false;
        self.runner_session_id = self.runner_session_id.wrapping_add(1).max(1);
        self.pending_imports.clear();
        self.pending_shm_syncs.clear();
        self.pending_gpu_acks.clear();
        if self.has_render_app {
            self.clear_all_render_surfaces = true;
            if !retired.is_empty() {
                self.retired_generations.extend(retired);
            }
        }
        while self.render_completions_rx.try_recv().is_ok() {}
    }

    fn sync_seek_observation(&mut self, freeze: Option<&ViewportSeekFreezeState>, status: &RuntimeControlStatus) {
        let is_frozen = freeze.is_some_and(ViewportSeekFreezeState::is_frozen);
        let awaiting_flag = freeze.is_some_and(|f| f.awaiting_seek_finish);
        if !is_frozen || (!self.prev_awaiting_seek_finish && awaiting_flag) {
            self.observed_seek_active_during_freeze = false;
        }
        self.prev_awaiting_seek_finish = awaiting_flag;
        if is_frozen
            && (freeze.is_some_and(|f| f.observed_seek_active) || status_is_actively_seeking(status))
        {
            self.observed_seek_active_during_freeze = true;
        }
    }

    fn resolve_frozen_slot(&self, freeze: Option<&ViewportSeekFreezeState>) -> Option<(u64, u8)> {
        let frozen_id = freeze?.frozen_frame.as_ref()?.id();
        self.generations.iter().find_map(|(&gen_id, entry)| {
            entry
                .handles
                .iter()
                .position(|h| h.id() == frozen_id)
                .map(|idx| (gen_id, idx as u8))
        })
    }

    /// Returns `true` only when there are deferred displayed-slot ACKs waiting in `MainWorld` that
    /// have not yet been extracted into `RenderApp` (`extract_host_render_work`). Once extracted
    /// and flushed into `in_flight_gpu_acks`, `HostGpuFencePoller` and `on_submitted_work_done`
    /// complete them asynchronously without spinning full-Editor `RequestRedraw` frames.
    fn has_pending_gpu_acks(&self) -> bool {
        !self.pending_gpu_acks.is_empty()
    }

    fn defer_displayed_ack(&mut self, ack: HostToRunner) {
        if !self.has_render_app {
            self.send(ack);
            return;
        }
        let Some(sink) = self.session.as_ref().map(ActiveRunnerSession::ack_sink) else {
            return;
        };
        self.pending_gpu_acks.push(DeferredGpuAck { ack, sink });
    }

    fn retire_superseded_generations(&mut self) {
        let retired = self
            .frame_acks
            .retireable_generations(self.generations.keys().copied());
        if !retired.is_empty() {
            for g in &retired {
                self.generations.remove(g);
                self.generation_meta.remove(g);
            }
            if self.has_render_app {
                self.retired_generations.extend(retired);
            }
        }
    }

    fn spawn_runner(
        &mut self,
        start_paused: bool,
        process_state: &mut EngineProcessState,
        status: &mut RuntimeControlStatus,
        canvas: &mut HirakuCanvas,
    ) {
        self.shutdown_runner();
        self.clear_surface_state();
        self.surface_import_failures = 0;
        self.persistent_surface_error = None;
        self.last_runner_error = None;
        self.last_sent_paused = start_paused;
        // Fresh child runner always boots at its own initial `committed_project_epoch = 1`
        // rooted at `self.current_project_root`.
        self.active_project_epoch = 1;
        self.expected_project_epoch = 1;
        self.next_project_epoch = 1;
        self.next_control_request_id = 0;
        self.last_logged_presented_epoch = 0;
        self.switch_state = HostProjectSwitchState::Active {
            project_epoch: 1,
            root: self.current_project_root.clone(),
            storage_dir: self.current_storage_dir.clone(),
        };
        canvas.image = self.fallback_canvas_image.clone();

        *process_state = EngineProcessState::Starting;
        status.project_epoch = 1;
        status.expected_project_epoch = 1;
        status.control_request_id = 0;
        status.dispatched_control_request_id = 0;
        status.presented_project_epoch = 0;
        status.presented_frame_seq = 0;
        status.presented_request_id = 0;
        status.switch_pending = false;
        status.switch_failed = false;
        status.ready = false;
        status.restart = RestartState::Idle;
        status.seeking = false;
        status.seek_outcome = None;
        status.settling = true;
        status.settle_wait_reason = Some("starting_runner".to_string());
        status.last_error = None;
        status.diagnostics.clear();

        let binary = match self.resolve_runner_binary() {
            Ok(b) => b,
            Err(err) => {
                *process_state = EngineProcessState::Crashed {
                    exit_code: None,
                    message: err.clone(),
                    stderr_tail: Vec::new(),
                };
                status.last_error = Some(err);
                return;
            }
        };

        match ActiveRunnerSession::spawn(
            &binary,
            &self.current_project_root,
            self.current_storage_dir.as_deref(),
            start_paused,
            Arc::clone(&self.waker),
        ) {
            Ok(session) => {
                self.session = Some(session);
            }
            Err(err) => {
                bevy::log::error!("{err}");
                *process_state = EngineProcessState::Crashed {
                    exit_code: None,
                    message: err.clone(),
                    stderr_tail: Vec::new(),
                };
                status.last_error = Some(err);
            }
        }
    }

    fn shutdown_runner(&mut self) {
        if let Some(mut session) = self.session.take() {
            session.shutdown_and_reap();
        }
    }

    fn try_send(&self, msg: HostToRunner) -> Result<(), String> {
        let Some(session) = self.session.as_ref() else {
            return Err("Engine IPC runner process is not running".to_string());
        };
        session.try_send(msg)
    }

    fn send(&self, msg: HostToRunner) {
        let _ = self.try_send(msg);
    }
}

impl Drop for EngineIpcHostState {
    fn drop(&mut self) {
        self.gpu_poller.shutdown();
        self.shutdown_runner();
    }
}

// ---------------------------------------------------------------------------
// Host Bevy Systems
// ---------------------------------------------------------------------------

fn spawn_initial_engine_runner(
    mut host: ResMut<EngineIpcHostState>,
    mut process_state: ResMut<EngineProcessState>,
    mut status: ResMut<RuntimeControlStatus>,
    mut canvas: ResMut<HirakuCanvas>,
    playback: Option<Res<ViewportPlaybackState>>,
) {
    if !host.config.auto_spawn {
        return;
    }
    let start_paused = playback
        .as_deref()
        .map_or(host.config.initial_paused, |p| p.paused);
    host.spawn_runner(start_paused, &mut process_state, &mut status, &mut canvas);
}

fn sync_winit_event_loop_proxy(
    host: Res<EngineIpcHostState>,
    proxy: Option<Res<EventLoopProxyWrapper>>,
    mut synced: Local<bool>,
) {
    if *synced {
        return;
    }
    let Some(proxy) = proxy else {
        return;
    };
    let _ = host.waker.set((**proxy).clone());
    *synced = true;
}

#[allow(clippy::too_many_arguments)]
fn handle_engine_restart_requests(
    mut restarts: MessageReader<EngineRestartRequest>,
    mut host: ResMut<EngineIpcHostState>,
    mut process_state: ResMut<EngineProcessState>,
    mut status: ResMut<RuntimeControlStatus>,
    mut canvas: ResMut<HirakuCanvas>,
    mut stage_inspect: ResMut<StageInspectSnapshot>,
    playback: Option<Res<ViewportPlaybackState>>,
    mut project: Option<ResMut<EditorProject>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if restarts.read().count() == 0 {
        return;
    }
    if let Some(proj) = project.as_deref_mut() {
        host.current_project_root = proj.root.clone();
        host.current_storage_dir = Some(proj.structure.temp_dir.clone());
        proj.log_info("Restarting isolated Engine process...");
    }
    let start_paused = playback
        .as_deref()
        .map_or(host.config.initial_paused, |p| p.paused);
    stage_inspect.elements.clear();
    stage_inspect.camera_3d = None;
    stage_inspect.active_modal_ui = false;
    stage_inspect.has_interactive_screen = false;
    stage_inspect.has_editable_stage_elements = false;
    stage_inspect.revision = stage_inspect.revision.wrapping_add(1).max(1);
    host.spawn_runner(start_paused, &mut process_state, &mut status, &mut canvas);
    redraw.write(RequestRedraw);
}

#[allow(clippy::too_many_arguments)]
fn poll_engine_process_and_ipc(
    mut host: ResMut<EngineIpcHostState>,
    mut process_state: ResMut<EngineProcessState>,
    mut status: ResMut<RuntimeControlStatus>,
    mut canvas: ResMut<HirakuCanvas>,
    (mut host_blend_space, mut host_rendering): (
        Option<ResMut<BlendSpace>>,
        Option<ResMut<RenderingSettings>>,
    ),
    dynamic_assets: Option<Res<EditorDynamicAssetRoot>>,
    mut stage_inspect: ResMut<StageInspectSnapshot>,
    overlay_flags: Option<Res<StageEditOverlayFlags>>,
    mut pick_results: MessageWriter<StagePickResult>,
    freeze: Option<Res<ViewportSeekFreezeState>>,
    mut images: ResMut<Assets<Image>>,
    mut exit_requests: MessageWriter<RuntimeExitRequested>,
    mut project: Option<ResMut<EditorProject>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let mut drained_events: Vec<IncomingIpcEvent> = Vec::new();
    let mut crash_report: Option<(Option<i32>, String, Vec<String>)> = None;

    {
        let host_inner = &mut *host;
        if let Some(session) = host_inner.session.as_mut() {
            while let Ok(ev) = session.inbound_rx.try_recv() {
                match ev {
                    IncomingIpcEvent::Connected => {
                        session.connected = true;
                    }
                    IncomingIpcEvent::Disconnected(reason) => {
                        if session.ipc_disconnected.is_none() {
                            session.ipc_disconnected = Some(reason);
                            session.disconnect_observed_at = Some(Instant::now());
                        }
                    }
                    IncomingIpcEvent::Message(msg, fds) => {
                        drained_events.push(IncomingIpcEvent::Message(msg, fds));
                    }
                }
            }

            if !session.shutdown_initiated {
                match session.child.try_wait() {
                    Ok(Some(exit_status)) => {
                        let tail = session.drain_stderr_lines();
                        let code = exit_status.code();
                        let msg = format_crash_message(
                            host_inner.last_runner_error.as_deref(),
                            session.ipc_disconnected.as_deref(),
                            &tail,
                            code,
                        );
                        crash_report = Some((code, msg, tail));
                    }
                    Ok(None) => {
                        // If the IPC socket dropped unexpectedly and the child hasn't exited after a
                        // brief grace period, treat it as a crash and reap the wedged child.
                        if let Some(reason) = session.ipc_disconnected.clone()
                            && session
                                .disconnect_observed_at
                                .is_some_and(|t| t.elapsed() >= Duration::from_millis(250))
                        {
                            let tail = session.stderr_lines();
                            let msg = format_crash_message(
                                host_inner.last_runner_error.as_deref(),
                                Some(&reason),
                                &tail,
                                None,
                            );
                            crash_report = Some((None, msg, tail));
                        }
                    }
                    Err(err) => {
                        let tail = session.stderr_lines();
                        crash_report =
                            Some((None, format!("Engine process wait error: {err}"), tail));
                    }
                }
            }
        }
    }

    if status.project_epoch == 0 {
        status.project_epoch = host.active_project_epoch;
    }
    if status.expected_project_epoch == 0 {
        status.expected_project_epoch = host.expected_project_epoch;
    }

    host.sync_seek_observation(freeze.as_deref(), &status);

    for ev in drained_events {
        let IncomingIpcEvent::Message(msg, fds) = ev else {
            continue;
        };
        match msg {
            RunnerToHost::Ready { pid, backend } => {
                bevy::log::info!(
                    "Engine IPC runner ready (pid={pid}, backend={})",
                    backend.display_label()
                );
                *process_state = EngineProcessState::Running { pid, backend };
                if !host.is_switch_quarantined()
                    && let Some(flags) = overlay_flags.as_deref()
                    && (flags.show_3d_grid || flags.show_3d_anchors)
                {
                    host.send(HostToRunner::StageEdit {
                        project_epoch: host.expected_project_epoch,
                        command: IpcStageEditCommand::SetEditOverlayFlags {
                            show_3d_grid: flags.show_3d_grid,
                            show_3d_anchors: flags.show_3d_anchors,
                        },
                    });
                }
                redraw.write(RequestRedraw);
            }
            RunnerToHost::ProjectApplied {
                request_id,
                project_epoch,
                active_root,
                storage_root,
                entry_script,
                canvas_size,
            } => {
                if project_epoch < host.expected_project_epoch {
                    continue;
                }
                bevy::log::info!(
                    "Engine IPC project switch applied: control_request_id={request_id}, project_epoch={project_epoch}, applied_root={}, storage_root={:?}, entry_script={entry_script}, canvas_size={}x{}",
                    active_root.display(),
                    storage_root,
                    canvas_size[0],
                    canvas_size[1]
                );
                host.active_project_epoch = project_epoch;
                host.expected_project_epoch = project_epoch;
                host.current_project_root = active_root.clone();
                host.current_storage_dir = storage_root.clone();
                host.switch_state = HostProjectSwitchState::Active {
                    project_epoch,
                    root: active_root.clone(),
                    storage_dir: storage_root,
                };
                let (applied_blend, applied_rendering) = load_host_visual_settings(&active_root);
                if let Some(bs) = host_blend_space.as_mut() {
                    bs.set_if_neq(applied_blend);
                }
                if let Some(rs) = host_rendering.as_mut() {
                    rs.set_if_neq(applied_rendering);
                }
                if let Some(dyn_root) = dynamic_assets.as_deref() {
                    dyn_root.set(active_root);
                }
                if let Some(flags) = overlay_flags.as_deref()
                    && (flags.show_3d_grid || flags.show_3d_anchors)
                {
                    host.send(HostToRunner::StageEdit {
                        project_epoch,
                        command: IpcStageEditCommand::SetEditOverlayFlags {
                            show_3d_grid: flags.show_3d_grid,
                            show_3d_anchors: flags.show_3d_anchors,
                        },
                    });
                }
                status.project_epoch = project_epoch;
                status.expected_project_epoch = project_epoch;
                status.control_request_id = request_id;
                status.switch_pending = false;
                status.switch_failed = false;
                if status.current_script.is_none() {
                    status.current_script = Some(entry_script);
                }
                if canvas_size[0] > 0 && canvas_size[1] > 0 {
                    host.pending_status_canvas_meta = Some(CanvasSurfaceMeta::resolve(
                        canvas_size[0],
                        canvas_size[1],
                        canvas_size,
                        1.0,
                    ));
                }
                redraw.write(RequestRedraw);
            }
            RunnerToHost::ProjectSwitchFailed {
                request_id,
                failed_project_epoch,
                active_project_epoch,
                active_root,
                active_storage_root,
                error,
                diagnostics,
            } => {
                if failed_project_epoch < host.expected_project_epoch {
                    continue;
                }
                bevy::log::warn!(
                    "Engine IPC project switch failed: control_request_id={request_id}, failed_project_epoch={failed_project_epoch}, active_project_epoch={active_project_epoch}, error={error}"
                );
                let (failed_root, failed_storage_dir) = match &host.switch_state {
                    HostProjectSwitchState::Switching {
                        target_root,
                        target_storage_dir,
                        ..
                    } => (target_root.clone(), target_storage_dir.clone()),
                    HostProjectSwitchState::Failed {
                        failed_root,
                        failed_storage_dir,
                        ..
                    } => (failed_root.clone(), failed_storage_dir.clone()),
                    HostProjectSwitchState::Active {
                        root, storage_dir, ..
                    } => (root.clone(), storage_dir.clone()),
                };
                if let Some(ack) = host.frame_acks.drop_pending_frame() {
                    host.send(ack);
                }
                host.active_project_epoch = active_project_epoch.max(1);
                // Keep `expected_project_epoch` pinned to the Editor's target `failed_project_epoch`
                // (NEVER restoring old Project A's `active_project_epoch`!) so old Project A's frames,
                // status, diagnostics, and stage snapshots remain strictly quarantined from Project B!
                host.expected_project_epoch = failed_project_epoch.max(host.expected_project_epoch);
                host.current_project_root = active_root.clone();
                host.current_storage_dir = active_storage_root.clone();
                host.switch_state = HostProjectSwitchState::Failed {
                    active_epoch: host.active_project_epoch,
                    active_root,
                    active_storage_dir: active_storage_root,
                    failed_epoch: host.expected_project_epoch,
                    failed_root,
                    failed_storage_dir,
                    request_id,
                    error: error.clone(),
                };
                // Keep Runner paused on old Project A while `HostProjectSwitchState::Failed`
                // so old Project A cannot run or emit unpaused gameplay behind Project B's UI.
                if !host.last_sent_paused {
                    host.last_sent_paused = true;
                    host.send(HostToRunner::SetPaused(true));
                }
                canvas.image = host.fallback_canvas_image.clone();
                stage_inspect.elements.clear();
                stage_inspect.camera_3d = None;
                stage_inspect.active_modal_ui = false;
                stage_inspect.has_interactive_screen = false;
                stage_inspect.has_editable_stage_elements = false;
                stage_inspect.revision = 0;

                status.project_epoch = host.active_project_epoch;
                status.expected_project_epoch = host.expected_project_epoch;
                status.control_request_id = request_id;
                status.switch_pending = false;
                status.switch_failed = true;
                status.current_script = None;
                status.current_line = None;
                status.restart = RestartState::Failed;
                status.seeking = false;
                status.settling = false;
                status.settle_wait_reason = None;
                status.last_error = Some(error.clone());
                status.diagnostics = diagnostics
                    .into_iter()
                    .map(convert_ipc_diagnostic)
                    .collect();
                if let Some(proj) = project.as_deref_mut() {
                    proj.log_error(format!("Project switch failed: {error}"));
                }
                redraw.write(RequestRedraw);
            }
            RunnerToHost::SurfaceSet {
                generation,
                width,
                height,
                logical_size,
                render_scale,
                format,
                slots,
            } => {
                let backend = slots[0].backend();
                if let EngineProcessState::Running {
                    pid,
                    backend: ref mut cur_backend,
                } = *process_state
                    && *cur_backend != backend
                {
                    bevy::log::info!(
                        "Engine IPC runner surface backend updated (pid={pid}, backend={})",
                        backend.display_label()
                    );
                    *cur_backend = backend;
                }
                let handles: [Handle<Image>; SHARED_SURFACE_SLOTS] = std::array::from_fn(|_| {
                    images.add(make_imported_slot_placeholder(width, height, format))
                });
                let slot_ids = std::array::from_fn(|i| handles[i].id());
                let imported_ready = Arc::new(AtomicBool::new(false));
                let import_error = Arc::new(OnceLock::new());
                let default_meta =
                    CanvasSurfaceMeta::resolve(width, height, logical_size, render_scale);

                host.generations.insert(
                    generation,
                    SurfaceGenerationEntry {
                        backend,
                        width,
                        height,
                        handles,
                        imported_ready: Arc::clone(&imported_ready),
                        import_error: Arc::clone(&import_error),
                        import_failure_reported: false,
                    },
                );
                host.generation_meta
                    .insert(generation, [default_meta; SHARED_SURFACE_SLOTS]);

                if host.has_render_app {
                    host.pending_imports.push(PendingSurfaceImport {
                        generation,
                        width,
                        height,
                        format,
                        slots,
                        fds,
                        slot_ids,
                        imported_ready,
                        import_error,
                    });
                }
                redraw.write(RequestRedraw);
            }
            RunnerToHost::FrameReady {
                generation,
                slot,
                width,
                height,
                logical_size,
                render_scale,
                frame_seq,
                project_epoch,
                applied_request_id,
            } => {
                if usize::from(slot) >= SHARED_SURFACE_SLOTS {
                    bevy::log::warn!("Ignoring FrameReady with invalid slot index {slot}");
                    continue;
                }
                // Reject frames rendered for an outdated or quarantined `project_epoch` (e.g.
                // two 1920x1080 projects sharing surface generation, or old Project A while a
                // switch to Project B is pending or failed!), while immediately ACKing the slot
                // so the runner's 2-slot double-buffer never stalls!
                if !host.allows_inbound_epoch(project_epoch) {
                    let stale_lease = SlotLease {
                        generation,
                        slot,
                        frame_seq,
                    };
                    if !host.frame_acks.is_held(stale_lease) {
                        host.send(stale_lease.ack_message());
                    }
                    continue;
                }
                let is_frozen = freeze
                    .as_deref()
                    .is_some_and(ViewportSeekFreezeState::is_frozen);
                if is_frozen {
                    let frozen_slot = host.resolve_frozen_slot(freeze.as_deref());
                    if let Some(stale_pinned_ack) =
                        host.frame_acks.reconcile_pinned_freeze(frozen_slot)
                    {
                        host.defer_displayed_ack(stale_pinned_ack);
                        host.retire_superseded_generations();
                    }
                }
                let discard_during_seek = freeze_is_awaiting_seek(
                    freeze.as_deref(),
                    &status,
                    host.observed_seek_active_during_freeze,
                );
                let effective_epoch = if project_epoch == 0 {
                    host.expected_project_epoch
                } else {
                    project_epoch
                };
                let acks = host.frame_acks.on_frame_ready(
                    PendingFrame {
                        generation,
                        slot,
                        width,
                        height,
                        logical_size,
                        render_scale_bits: render_scale.to_bits(),
                        frame_seq,
                        project_epoch: effective_epoch,
                        applied_request_id,
                    },
                    discard_during_seek,
                );
                for ack in acks {
                    host.send(ack);
                }
                if !discard_during_seek {
                    redraw.write(RequestRedraw);
                }
            }
            RunnerToHost::StatusUpdate(mut ipc_status) => {
                if !host.allows_inbound_epoch(ipc_status.project_epoch) {
                    continue;
                }
                if ipc_status.last_error.is_none()
                    && let Some(ref surf_err) = host.persistent_surface_error
                {
                    ipc_status.last_error = Some(surf_err.clone());
                }
                // Record incoming status canvas metadata separately without overwriting the
                // currently displayed/pinned `HirakuCanvas` geometry. `(image, logical_size,
                // render_size, render_scale)` are committed atomically ONLY on frame presentation
                // or pinned-frame restoration so two different `(logical_size, render_scale)`
                // pairs sharing physical dimensions (e.g. 1920x1080@2x vs 1280x720@3x) never
                // corrupt a displayed or frozen frame.
                if ipc_status.canvas_size[0] > 0 && ipc_status.canvas_size[1] > 0 {
                    let render_w = if ipc_status.render_size[0] > 0 {
                        ipc_status.render_size[0]
                    } else {
                        ipc_status.canvas_size[0]
                    };
                    let render_h = if ipc_status.render_size[1] > 0 {
                        ipc_status.render_size[1]
                    } else {
                        ipc_status.canvas_size[1]
                    };
                    host.pending_status_canvas_meta = Some(CanvasSurfaceMeta::resolve(
                        render_w,
                        render_h,
                        ipc_status.canvas_size,
                        ipc_status.render_scale,
                    ));
                }
                if ipc_status_differs(&status, &ipc_status) {
                    apply_ipc_status_update(&mut status, ipc_status);
                    status.expected_project_epoch = host.expected_project_epoch;
                    redraw.write(RequestRedraw);
                }
                host.sync_seek_observation(freeze.as_deref(), &status);
            }
            RunnerToHost::StageInspect(ipc_snapshot) => {
                if !host.allows_inbound_epoch(ipc_snapshot.project_epoch) {
                    continue;
                }
                *stage_inspect = convert_ipc_stage_inspect_snapshot(ipc_snapshot);
                redraw.write(RequestRedraw);
            }
            RunnerToHost::StagePickResult(ipc_pick) => {
                if !host.allows_inbound_epoch(ipc_pick.project_epoch) {
                    continue;
                }
                pick_results.write(convert_ipc_stage_pick_result(ipc_pick));
                redraw.write(RequestRedraw);
            }
            RunnerToHost::LogLine {
                level,
                target,
                message,
            } => {
                let formatted = format_ipc_log_line(level, &target, &message);
                emit_engine_log_line(&formatted);
            }
            RunnerToHost::ExitRequested => {
                if !host.is_switch_quarantined() {
                    exit_requests.write(RuntimeExitRequested);
                    redraw.write(RequestRedraw);
                }
            }
            RunnerToHost::Error(err_msg) => {
                bevy::log::error!("Engine runner reported error: {err_msg}");
                host.last_runner_error = Some(err_msg.clone());
                host.persistent_surface_error = Some(err_msg.clone());
                status.last_error = Some(err_msg);
                redraw.write(RequestRedraw);
            }
        }
    }

    if let Some((exit_code, message, stderr_tail)) = crash_report {
        host.shutdown_runner();
        bevy::log::error!("Engine runner crashed (exit_code={exit_code:?}): {message}");
        *process_state = EngineProcessState::Crashed {
            exit_code,
            message: message.clone(),
            stderr_tail,
        };
        status.ready = false;
        status.seeking = false;
        status.settling = false;
        status.last_error = Some(message.clone());
        stage_inspect.elements.clear();
        stage_inspect.camera_3d = None;
        stage_inspect.active_modal_ui = false;
        stage_inspect.has_interactive_screen = false;
        stage_inspect.has_editable_stage_elements = false;
        stage_inspect.revision = stage_inspect.revision.wrapping_add(1).max(1);
        if let Some(proj) = project.as_deref_mut() {
            proj.log_error(format!("Engine process crashed: {message}"));
        }
        redraw.write(RequestRedraw);
    }
}

fn check_and_recover_surface_import_failures(
    host: &mut EngineIpcHostState,
    status: &mut RuntimeControlStatus,
    redraw: &mut MessageWriter<RequestRedraw>,
) {
    let mut newly_failed: Vec<(u64, SharedSurfaceBackend, String)> = Vec::new();
    for (&gen_id, entry) in &mut host.generations {
        if entry.import_failure_reported || entry.imported_ready.load(Ordering::Acquire) {
            continue;
        }
        if let Some(reason) = entry.import_error.get().cloned() {
            entry.import_failure_reported = true;
            newly_failed.push((gen_id, entry.backend, reason));
        }
    }

    for (gen_id, backend, reason) in newly_failed {
        host.surface_import_failures = host.surface_import_failures.saturating_add(1);
        if host
            .frame_acks
            .pending_frame()
            .is_some_and(|f| f.generation == gen_id)
            && let Some(ack) = host.frame_acks.drop_pending_frame()
        {
            host.send(ack);
        }
        if host.surface_import_failures <= MAX_SURFACE_IMPORT_RETRIES
            && backend != SharedSurfaceBackend::ShmFallback
        {
            bevy::log::warn!(
                "Notifying runner of surface import failure on generation {gen_id} (attempt {}): {reason}",
                host.surface_import_failures
            );
            if let Err(send_err) = host.try_send(HostToRunner::SurfaceImportFailed {
                generation: gen_id,
                reason: reason.clone(),
            }) {
                let msg = format!(
                    "Shared viewport surface import failed ({reason}) and recovery notification failed: {send_err}"
                );
                host.persistent_surface_error = Some(msg.clone());
                status.last_error = Some(msg);
            }
        } else {
            let msg = format!(
                "Shared viewport surface import failed after {} attempt(s): {reason}",
                host.surface_import_failures
            );
            host.persistent_surface_error = Some(msg.clone());
            status.last_error = Some(msg);
        }
        redraw.write(RequestRedraw);
    }
}

#[allow(clippy::too_many_arguments)]
fn record_presented_frame_telemetry(
    host: &mut EngineIpcHostState,
    status: &mut RuntimeControlStatus,
    presented_status: Option<&mut EnginePresentedFrameStatus>,
    generation: u64,
    width: u32,
    height: u32,
    frame_seq: u64,
    project_epoch: u64,
    applied_request_id: u64,
) {
    let presented_epoch = if project_epoch == 0 {
        host.expected_project_epoch
    } else {
        project_epoch
    };
    if host.last_logged_presented_epoch != presented_epoch {
        host.last_logged_presented_epoch = presented_epoch;
        bevy::log::info!(
            "Engine IPC presented first frame of epoch: project_epoch={presented_epoch}, surface_generation={generation}, presented_frame_seq={frame_seq}, presented_request_id={applied_request_id}, canvas_size={}x{}",
            width.max(1),
            height.max(1)
        );
    }
    if status.presented_project_epoch != presented_epoch {
        status.presented_project_epoch = presented_epoch;
    }
    if status.presented_frame_seq != frame_seq {
        status.presented_frame_seq = frame_seq;
    }
    if status.presented_request_id != applied_request_id {
        status.presented_request_id = applied_request_id;
    }
    if let Some(p_status) = presented_status {
        p_status.presented_project_epoch = presented_epoch;
        p_status.presented_frame_seq = frame_seq;
        p_status.presented_request_id = applied_request_id;
        p_status.surface_generation = generation;
    }
}

fn apply_pending_presented_frame(
    mut host: ResMut<EngineIpcHostState>,
    mut canvas: ResMut<HirakuCanvas>,
    mut status: ResMut<RuntimeControlStatus>,
    mut presented_status: Option<ResMut<EnginePresentedFrameStatus>>,
    freeze: Option<Res<ViewportSeekFreezeState>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    check_and_recover_surface_import_failures(&mut host, &mut status, &mut redraw);

    // Drain completed SHM uploads & SHM sync errors reported by `RenderApp` (`import_and_sync_shared_surfaces`).
    let mut completed_shm = Vec::new();
    let mut last_shm_err: Option<String> = None;
    let active_session_id = host.runner_session_id;
    while let Ok(completion) = host.render_completions_rx.try_recv() {
        match completion {
            HostRenderCompletion::ShmPresented(done) if done.session_id == active_session_id => {
                completed_shm.push(done);
            }
            HostRenderCompletion::ShmSyncError {
                session_id,
                message,
            } if session_id == active_session_id => {
                last_shm_err = Some(message);
            }
            HostRenderCompletion::ShmPresented(_)
            | HostRenderCompletion::ShmSyncError { .. } => {}
        }
    }
    if let Some(err) = last_shm_err {
        host.persistent_surface_error = Some(err.clone());
        status.last_error = Some(err);
        redraw.write(RequestRedraw);
    }
    for done in completed_shm {
        if done.project_epoch != 0 && done.project_epoch != host.expected_project_epoch {
            continue;
        }
        host.persistent_surface_error = None;
        record_presented_frame_telemetry(
            &mut host,
            &mut status,
            presented_status.as_deref_mut(),
            done.generation,
            done.width,
            done.height,
            done.frame_seq,
            done.project_epoch,
            done.applied_request_id,
        );
        redraw.write(RequestRedraw);
    }

    host.sync_seek_observation(freeze.as_deref(), &status);
    let is_frozen = freeze.as_deref().is_some_and(ViewportSeekFreezeState::is_frozen);
    let awaiting_seek = freeze_is_awaiting_seek(
        freeze.as_deref(),
        &status,
        host.observed_seek_active_during_freeze,
    );

    let frozen_slot = is_frozen
        .then(|| host.resolve_frozen_slot(freeze.as_deref()))
        .flatten();
    let sync_result = host
        .frame_acks
        .sync_freeze_and_seek(is_frozen, awaiting_seek, frozen_slot);
    for ack in sync_result.immediate_acks {
        host.send(ack);
    }
    let has_deferred_sync = !sync_result.deferred_displayed_acks.is_empty();
    for ack in sync_result.deferred_displayed_acks {
        host.defer_displayed_ack(ack);
    }
    if has_deferred_sync {
        host.retire_superseded_generations();
        redraw.write(RequestRedraw);
    }
    if let Some(pinned) = sync_result.restored_canvas
        && let Some(entry) = host.generations.get(&pinned.generation)
    {
        canvas.image = entry.handles[pinned.slot as usize].clone();
        let meta = host
            .generation_meta
            .get(&pinned.generation)
            .map(|slots| slots[pinned.slot as usize])
            .unwrap_or_else(|| {
                CanvasSurfaceMeta::resolve(entry.width, entry.height, [entry.width, entry.height], 1.0)
            });
        meta.apply_to(&mut canvas);
    }

    if host.has_pending_gpu_acks() {
        redraw.write(RequestRedraw);
    }

    if awaiting_seek && host.frame_acks.pinned_freeze.is_some() {
        return;
    }

    let Some(frame) = host.frame_acks.pending_frame() else {
        return;
    };

    // Never present a pending frame whose `project_epoch` was superseded after it arrived.
    if frame.project_epoch != 0 && frame.project_epoch != host.expected_project_epoch {
        if let Some(ack) = host.frame_acks.drop_pending_frame() {
            host.send(ack);
        }
        return;
    }

    let Some(entry) = host.generations.get(&frame.generation) else {
        if let Some(ack) = host.frame_acks.drop_pending_frame() {
            host.send(ack);
        }
        return;
    };

    if !entry.imported_ready.load(Ordering::Acquire) {
        let import_failed = entry.import_error.get().is_some();
        if import_failed {
            if let Some(ack) = host.frame_acks.drop_pending_frame() {
                host.send(ack);
            }
            return;
        }
        // RenderApp has not run `PrepareAssets` for this generation yet; retry next frame.
        redraw.write(RequestRedraw);
        return;
    }

    let new_handle = entry.handles[frame.slot as usize].clone();
    let needs_shm_sync = !entry.backend.is_zero_copy();
    host.surface_import_failures = 0;

    let Some((presented, prev_ack)) = host.frame_acks.present_pending_frame() else {
        return;
    };

    let presented_epoch = if presented.project_epoch == 0 {
        host.expected_project_epoch
    } else {
        presented.project_epoch
    };

    let fallback_meta = host
        .generation_meta
        .get(&presented.generation)
        .map(|slots| slots[presented.slot as usize])
        .or_else(|| {
            host.pending_status_canvas_meta.filter(|m| {
                m.render_size == UVec2::new(presented.width.max(1), presented.height.max(1))
            })
        });
    let presented_meta = presented.canvas_meta(fallback_meta);
    host.generation_meta
        .entry(presented.generation)
        .or_insert([presented_meta; SHARED_SURFACE_SLOTS])[presented.slot as usize] =
        presented_meta;

    canvas.image = new_handle;
    presented_meta.apply_to(&mut canvas);

    // When `ShmFallback` is active in a real `RenderApp`, only advance `presented_project_epoch` /
    // `presented_frame_seq` / `presented_request_id` AFTER `RenderApp` completes `sync_from_shared_memory`!
    if needs_shm_sync && host.has_render_app {
        let session_id = host.runner_session_id;
        host.pending_shm_syncs.push(PendingShmUpload {
            session_id,
            generation: presented.generation,
            slot: presented.slot,
            width: presented.width,
            height: presented.height,
            frame_seq: presented.frame_seq,
            project_epoch: presented_epoch,
            applied_request_id: presented.applied_request_id,
        });
    }
    if !needs_shm_sync || !host.has_render_app {
        host.persistent_surface_error = None;
        host.last_runner_error = None;
        record_presented_frame_telemetry(
            &mut host,
            &mut status,
            presented_status.as_deref_mut(),
            presented.generation,
            presented.width,
            presented.height,
            presented.frame_seq,
            presented_epoch,
            presented.applied_request_id,
        );
    }

    // Defer ACKing the previously displayed slot until the host GPU finishes sampling any
    // previously submitted work that could still reference it.
    if let Some(ack) = prev_ack {
        host.defer_displayed_ack(ack);
    }

    // Retire superseded surface generations that are no longer displayed, pinned, or pending.
    host.retire_superseded_generations();

    redraw.write(RequestRedraw);
}

#[allow(clippy::too_many_arguments)]
fn forward_host_inputs_and_controls(
    mut host: ResMut<EngineIpcHostState>,
    mut status: ResMut<RuntimeControlStatus>,
    mut stage_inspect: ResMut<StageInspectSnapshot>,
    mut canvas: ResMut<HirakuCanvas>,
    project: Option<Res<EditorProject>>,
    dynamic_assets: Option<Res<EditorDynamicAssetRoot>>,
    playback: Option<Res<ViewportPlaybackState>>,
    mut host_pause: Option<ResMut<HostPauseState>>,
    mut overlay_flags: Option<ResMut<StageEditOverlayFlags>>,
    mut clock: Option<ResMut<Time<SceneClock>>>,
    mut controls: MessageReader<RuntimeControl>,
    mut stage_edits: MessageReader<StageEditCommand>,
    mut pointers: MessageReader<HirakuPointerInput>,
    mut scrolls: MessageReader<HirakuScrollInput>,
    mut actions: MessageReader<HirakuActionInput>,
    mut steps: MessageReader<EngineStepFrameRequest>,
) {
    if status.project_epoch == 0 {
        status.project_epoch = host.active_project_epoch;
    }
    if status.expected_project_epoch == 0 {
        status.expected_project_epoch = host.expected_project_epoch;
    }
    let switch_pending = matches!(host.switch_state, HostProjectSwitchState::Switching { .. });
    let switch_failed = matches!(host.switch_state, HostProjectSwitchState::Failed { .. });
    let switch_quarantined = host.is_switch_quarantined();
    if status.switch_pending != switch_pending {
        status.switch_pending = switch_pending;
    }
    if status.switch_failed != switch_failed {
        status.switch_failed = switch_failed;
    }
    if let Some(playback) = playback.as_deref() {
        // While a project switch is either in-flight (`Switching`) OR `Failed`, keep Runner
        // forced-paused so `SetPaused(false)` can never unpause old Project A while Project B
        // is open in Editor!
        let desired_paused = playback.paused || switch_quarantined;
        if let Some(hp) = host_pause.as_deref_mut() {
            hp.paused = desired_paused;
        }
        if let Some(clock) = clock.as_deref_mut() {
            clock.context_mut().paused = desired_paused;
        }
        if desired_paused != host.last_sent_paused {
            host.last_sent_paused = desired_paused;
            host.send(HostToRunner::SetPaused(desired_paused));
        }
    } else if switch_quarantined && !host.last_sent_paused {
        host.last_sent_paused = true;
        host.send(HostToRunner::SetPaused(true));
    }

    for _ in steps.read() {
        if !switch_quarantined {
            host.send(HostToRunner::StepFrame);
        }
    }

    for edit in stage_edits.read() {
        if let StageEditCommand::SetEditOverlayFlags {
            show_3d_grid,
            show_3d_anchors,
        } = edit
            && let Some(flags) = overlay_flags.as_deref_mut()
        {
            flags.show_3d_grid = *show_3d_grid;
            flags.show_3d_anchors = *show_3d_anchors;
        }
        if !switch_quarantined {
            host.send(HostToRunner::StageEdit {
                project_epoch: host.expected_project_epoch,
                command: convert_stage_edit_to_ipc(edit),
            });
        }
    }

    for ctrl in controls.read() {
        if matches!(
            ctrl,
            RuntimeControl::RestartSavedProject
                | RuntimeControl::PlayScript { .. }
                | RuntimeControl::PlayScriptAtLine { .. }
                | RuntimeControl::RestartWithOverlay { .. }
                | RuntimeControl::RestartWithOverlayAtLine { .. }
        ) {
            host.observed_seek_active_during_freeze = false;
        }
        match ctrl.clone() {
            RuntimeControl::SwitchProject(root) => {
                dispatch_host_project_switch(
                    &mut host,
                    &mut status,
                    &mut stage_inspect,
                    &mut canvas,
                    dynamic_assets.as_deref(),
                    root,
                    None,
                );
            }
            RuntimeControl::SwitchProjectWithStorage { root, storage_root } => {
                dispatch_host_project_switch(
                    &mut host,
                    &mut status,
                    &mut stage_inspect,
                    &mut canvas,
                    dynamic_assets.as_deref(),
                    root,
                    storage_root,
                );
            }
            other => {
                // Guard against forwarding non-switch controls when `EditorProject.root` does not
                // match the Host's target (or failed-active) project root.
                enum FailedResolution {
                    None,
                    RetrySwitch(PathBuf, Option<PathBuf>),
                    ReconcileActive(u64, PathBuf, Option<PathBuf>),
                    DropMismatched,
                }
                let resolution = match &host.switch_state {
                    HostProjectSwitchState::Active { root, .. } => {
                        if project.as_deref().is_some_and(|p| p.root != *root) {
                            FailedResolution::DropMismatched
                        } else {
                            FailedResolution::None
                        }
                    }
                    HostProjectSwitchState::Switching { target_root, .. } => {
                        if project.as_deref().is_some_and(|p| p.root != *target_root) {
                            FailedResolution::DropMismatched
                        } else {
                            FailedResolution::None
                        }
                    }
                    HostProjectSwitchState::Failed {
                        active_epoch,
                        active_root,
                        active_storage_dir,
                        failed_root,
                        failed_storage_dir,
                        ..
                    } => match project.as_deref() {
                        Some(p) if p.root == *active_root && p.root != *failed_root => {
                            FailedResolution::ReconcileActive(
                                *active_epoch,
                                active_root.clone(),
                                active_storage_dir.clone(),
                            )
                        }
                        Some(p) if p.root != *failed_root => FailedResolution::DropMismatched,
                        _ => FailedResolution::RetrySwitch(
                            failed_root.clone(),
                            failed_storage_dir.clone(),
                        ),
                    },
                };
                match resolution {
                    FailedResolution::DropMismatched => continue,
                    FailedResolution::ReconcileActive(ep, root, storage_dir) => {
                        host.active_project_epoch = ep;
                        host.expected_project_epoch = ep;
                        host.switch_state = HostProjectSwitchState::Active {
                            project_epoch: ep,
                            root,
                            storage_dir,
                        };
                        status.project_epoch = ep;
                        status.expected_project_epoch = ep;
                        status.switch_pending = false;
                        status.switch_failed = false;
                    }
                    FailedResolution::RetrySwitch(retry_root, retry_storage) => {
                        if !dispatch_host_project_switch(
                            &mut host,
                            &mut status,
                            &mut stage_inspect,
                            &mut canvas,
                            dynamic_assets.as_deref(),
                            retry_root,
                            retry_storage,
                        ) {
                            continue;
                        }
                    }
                    FailedResolution::None => {}
                }
                let request_id = host.alloc_request_id();
                status.dispatched_control_request_id = request_id;
                let target_epoch = host.expected_project_epoch;
                let ipc_ctrl = convert_runtime_control_to_ipc(other);
                if let Err(send_err) = host.try_send(HostToRunner::RuntimeControl {
                    request_id,
                    project_epoch: target_epoch,
                    command: ipc_ctrl,
                }) {
                    status.control_request_id = request_id;
                    status.restart = RestartState::Failed;
                    status.seeking = false;
                    status.settling = false;
                    status.last_error = Some(send_err);
                }
            }
        }
    }

    let still_quarantined = host.is_switch_quarantined();
    for pointer in pointers.read() {
        if still_quarantined {
            continue;
        }
        let id = match pointer.pointer {
            HirakuPointerId::Pointer(id) => id & !TOUCH_POINTER_ID_BIT,
            HirakuPointerId::Touch(id) => id | TOUCH_POINTER_ID_BIT,
        };
        let phase = match pointer.phase {
            HirakuPointerPhase::Move => IpcPointerPhase::Move,
            HirakuPointerPhase::Press => IpcPointerPhase::Press,
            HirakuPointerPhase::Release => IpcPointerPhase::Release,
            HirakuPointerPhase::Cancel => IpcPointerPhase::Cancel,
            HirakuPointerPhase::Reproject => IpcPointerPhase::Reproject,
        };
        host.send(HostToRunner::PointerInput {
            id,
            phase,
            normalized: [pointer.uv.x, pointer.uv.y],
        });
    }

    for scroll in scrolls.read() {
        if still_quarantined {
            continue;
        }
        let unit = match scroll.unit {
            HirakuScrollUnit::Line => IpcScrollUnit::Line,
            HirakuScrollUnit::Pixel => IpcScrollUnit::Pixel,
        };
        host.send(HostToRunner::ScrollInput {
            unit,
            delta: [scroll.delta.x, scroll.delta.y],
            normalized: [scroll.uv.x, scroll.uv.y],
        });
    }

    for action in actions.read() {
        if still_quarantined {
            continue;
        }
        let ipc_action = match action.0 {
            HirakuAction::NextDialogue => Some(IpcAction::NextDialogue),
            HirakuAction::Back => Some(IpcAction::Back),
            HirakuAction::Choice(idx) => Some(IpcAction::Choice(idx)),
            HirakuAction::FastForwardHeld(held) => Some(IpcAction::FastForwardHeld(held)),
            _ => None,
        };
        if let Some(act) = ipc_action {
            host.send(HostToRunner::ActionInput(act));
        }
    }
}

fn dispatch_host_project_switch(
    host: &mut EngineIpcHostState,
    status: &mut RuntimeControlStatus,
    stage_inspect: &mut StageInspectSnapshot,
    canvas: &mut HirakuCanvas,
    _dynamic_assets: Option<&EditorDynamicAssetRoot>,
    root: PathBuf,
    storage_root: Option<PathBuf>,
) -> bool {
    host.observed_seek_active_during_freeze = false;
    host.persistent_surface_error = None;
    host.last_runner_error = None;
    // Drop any queued unpresented frame from the previous project epoch immediately.
    if let Some(ack) = host.frame_acks.drop_pending_frame() {
        host.send(ack);
    }
    // Force-pause the runner immediately while switching so old Project A cannot continue
    // advancing audio/gameplay behind Project B's Editor UI.
    if !host.last_sent_paused {
        host.last_sent_paused = true;
        host.send(HostToRunner::SetPaused(true));
    }

    let (from_epoch, from_root, from_storage_dir) = host.committed_origin();
    let request_id = host.alloc_request_id();
    status.dispatched_control_request_id = request_id;
    let target_epoch = host.alloc_project_epoch();

    // Immediately quarantine old Project A's canvas, stage snapshot, and script cursor.
    host.expected_project_epoch = target_epoch;
    stage_inspect.elements.clear();
    stage_inspect.camera_3d = None;
    stage_inspect.active_modal_ui = false;
    stage_inspect.has_interactive_screen = false;
    stage_inspect.has_editable_stage_elements = false;
    stage_inspect.revision = 0;
    canvas.image = host.fallback_canvas_image.clone();

    let msg = HostToRunner::RuntimeControl {
        request_id,
        project_epoch: target_epoch,
        command: IpcRuntimeControl::SwitchProjectWithStorage {
            root: root.clone(),
            storage_root: storage_root.clone(),
        },
    };
    if let Err(send_err) = host.try_send(msg) {
        bevy::log::warn!(
            "Engine IPC project switch dispatch failed: control_request_id={request_id}, project_epoch={target_epoch}, requested_root={}, storage_root={:?}, error={send_err}",
            root.display(),
            storage_root
        );
        host.switch_state = HostProjectSwitchState::Failed {
            active_epoch: from_epoch,
            active_root: from_root,
            active_storage_dir: from_storage_dir,
            failed_epoch: target_epoch,
            failed_root: root,
            failed_storage_dir: storage_root,
            request_id,
            error: send_err.clone(),
        };
        status.project_epoch = from_epoch;
        status.expected_project_epoch = target_epoch;
        status.control_request_id = request_id;
        status.switch_pending = false;
        status.switch_failed = true;
        status.current_script = None;
        status.current_line = None;
        status.restart = RestartState::Failed;
        status.seeking = false;
        status.settling = false;
        status.settle_wait_reason = None;
        status.diagnostics.clear();
        status.last_error = Some(send_err);
        return false;
    }

    bevy::log::info!(
        "Engine IPC project switch dispatched: control_request_id={request_id}, project_epoch={target_epoch}, requested_root={}, storage_root={:?}",
        root.display(),
        storage_root
    );

    // Do NOT mutate `host.current_project_root` or `EditorDynamicAssetRoot` until
    // `RunnerToHost::ProjectApplied` confirms the Runner actually committed the new project!
    host.switch_state = HostProjectSwitchState::Switching {
        from_epoch,
        from_root,
        from_storage_dir,
        target_epoch,
        target_root: root,
        target_storage_dir: storage_root,
        request_id,
    };

    status.project_epoch = from_epoch;
    status.expected_project_epoch = target_epoch;
    status.control_request_id = request_id;
    status.switch_pending = true;
    status.switch_failed = false;
    status.current_script = None;
    status.current_line = None;
    status.restart = RestartState::Compiling;
    status.seeking = false;
    status.seek_outcome = None;
    status.settling = true;
    status.settle_wait_reason = Some("switching_project".to_string());
    status.last_error = None;
    status.diagnostics.clear();
    true
}

fn shutdown_engine_on_app_exit(
    mut exits: MessageReader<AppExit>,
    mut host: ResMut<EngineIpcHostState>,
) {
    if exits.read().next().is_some() {
        host.shutdown_runner();
    }
}

// ---------------------------------------------------------------------------
// Conversion Helpers
// ---------------------------------------------------------------------------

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

fn convert_ipc_stage_target(target: IpcStageInspectTarget) -> StageInspectTarget {
    match target {
        IpcStageInspectTarget::Background => StageInspectTarget::Background,
        IpcStageInspectTarget::Character { id } => StageInspectTarget::Character { id },
        IpcStageInspectTarget::Picture { id } => StageInspectTarget::Picture { id },
        IpcStageInspectTarget::StageAnchor { id } => StageInspectTarget::StageAnchor { id },
        IpcStageInspectTarget::StageCamera => StageInspectTarget::StageCamera,
    }
}

fn convert_stage_edit_to_ipc(cmd: &StageEditCommand) -> IpcStageEditCommand {
    match cmd {
        StageEditCommand::PickAt { request_id, uv } => IpcStageEditCommand::PickAt {
            request_id: *request_id,
            uv: *uv,
        },
        StageEditCommand::SetTransform2dOverride {
            target,
            position_norm,
            offset_px,
            scale,
            rotation_deg,
        } => IpcStageEditCommand::SetTransform2dOverride {
            target: convert_stage_target_to_ipc(target),
            position_norm: *position_norm,
            offset_px: *offset_px,
            scale: *scale,
            rotation_deg: *rotation_deg,
        },
        StageEditCommand::SetTransform3dOverride {
            target,
            world_pos,
            world_rot_quat,
            world_scale,
        } => IpcStageEditCommand::SetTransform3dOverride {
            target: convert_stage_target_to_ipc(target),
            world_pos: *world_pos,
            world_rot_quat: *world_rot_quat,
            world_scale: *world_scale,
        },
        StageEditCommand::ClearTransformOverride { target } => {
            IpcStageEditCommand::ClearTransformOverride {
                target: target.as_ref().map(convert_stage_target_to_ipc),
            }
        }
        StageEditCommand::SetEditOverlayFlags {
            show_3d_grid,
            show_3d_anchors,
        } => IpcStageEditCommand::SetEditOverlayFlags {
            show_3d_grid: *show_3d_grid,
            show_3d_anchors: *show_3d_anchors,
        },
    }
}

fn convert_ipc_stage_provenance(prov: IpcStageProvenance) -> StageProvenance {
    StageProvenance {
        script_path: prov.script_path,
        line: prov.line,
        span: prov.span,
        in_helper_call: prov.in_helper_call,
    }
}

fn convert_ipc_stage_element(elem: IpcStageInspectElement) -> StageInspectElement {
    StageInspectElement {
        target: convert_ipc_stage_target(elem.target),
        label: elem.label,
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
        provenance: elem.provenance.map(convert_ipc_stage_provenance),
        stage_asset_path: elem.stage_asset_path,
        camera_id: elem.camera_id,
        gizmo_pivot_3d: elem.gizmo_pivot_3d,
        drag_2d_inv_basis: elem.drag_2d_inv_basis,
    }
}

fn convert_ipc_stage_camera_3d(cam: IpcStageCamera3dSnapshot) -> StageCamera3dSnapshot {
    StageCamera3dSnapshot {
        view_proj: cam.view_proj,
        camera_pos: cam.camera_pos,
        fov_deg: cam.fov_deg,
    }
}

fn convert_ipc_stage_inspect_snapshot(snap: IpcStageInspectSnapshot) -> StageInspectSnapshot {
    StageInspectSnapshot {
        revision: snap.revision,
        canvas_size: snap.canvas_size,
        stage_uv_rect: snap.stage_uv_rect,
        camera_2d_inv_basis: snap.camera_2d_inv_basis,
        elements: snap
            .elements
            .into_iter()
            .map(convert_ipc_stage_element)
            .collect(),
        camera_3d: snap.camera_3d.map(convert_ipc_stage_camera_3d),
        active_modal_ui: snap.active_modal_ui,
        has_interactive_screen: snap.has_interactive_screen,
        has_editable_stage_elements: snap.has_editable_stage_elements,
    }
}

fn convert_ipc_stage_pick_result(pick: IpcStagePickResult) -> StagePickResult {
    StagePickResult {
        request_id: pick.request_id,
        hit: pick.hit.map(convert_ipc_stage_target),
    }
}

fn convert_runtime_control_to_ipc(ctrl: RuntimeControl) -> IpcRuntimeControl {
    match ctrl {
        RuntimeControl::RestartSavedProject => IpcRuntimeControl::RestartSavedProject,
        RuntimeControl::SwitchProject(root) => IpcRuntimeControl::SwitchProjectWithStorage {
            root,
            storage_root: None,
        },
        RuntimeControl::SwitchProjectWithStorage { root, storage_root } => {
            IpcRuntimeControl::SwitchProjectWithStorage { root, storage_root }
        }
        RuntimeControl::PlayScript { path } => IpcRuntimeControl::PlayScript { path },
        RuntimeControl::PlayScriptAtLine { path, line } => {
            IpcRuntimeControl::PlayScriptAtLine { path, line }
        }
        RuntimeControl::RestartWithOverlay {
            overlay,
            entry_script,
        } => IpcRuntimeControl::RestartWithOverlay {
            overlay_files: overlay.files,
            overlay_redirects: overlay.redirects,
            overlay_deleted: overlay.deleted,
            entry_script,
            target_line: None,
        },
        RuntimeControl::RestartWithOverlayAtLine {
            overlay,
            entry_script,
            target_line,
        } => IpcRuntimeControl::RestartWithOverlay {
            overlay_files: overlay.files,
            overlay_redirects: overlay.redirects,
            overlay_deleted: overlay.deleted,
            entry_script,
            target_line,
        },
    }
}

fn convert_ipc_restart_state(state: IpcRestartState) -> RestartState {
    match state {
        IpcRestartState::Idle => RestartState::Idle,
        IpcRestartState::Compiling => RestartState::Compiling,
        IpcRestartState::Applying => RestartState::Applying,
        IpcRestartState::Restarted => RestartState::Restarted,
        IpcRestartState::Failed => RestartState::Failed,
    }
}

fn convert_ipc_seek_outcome(outcome: IpcSeekOutcome) -> SeekOutcome {
    match outcome {
        IpcSeekOutcome::Arrived => SeekOutcome::Arrived,
        IpcSeekOutcome::BlockedByChoice => SeekOutcome::BlockedByChoice,
        IpcSeekOutcome::BlockedByModal => SeekOutcome::BlockedByModal,
        IpcSeekOutcome::Unreachable => SeekOutcome::Unreachable,
        IpcSeekOutcome::TimedOut => SeekOutcome::TimedOut,
        IpcSeekOutcome::Failed => SeekOutcome::Failed,
    }
}

fn ipc_status_differs(status: &RuntimeControlStatus, ipc: &IpcRuntimeStatus) -> bool {
    let restart = convert_ipc_restart_state(ipc.restart_state);
    let seek_outcome = ipc.seek_outcome.map(convert_ipc_seek_outcome);
    (ipc.project_epoch != 0 && status.project_epoch != ipc.project_epoch)
        || (ipc.control_request_id != 0 && status.control_request_id != ipc.control_request_id)
        || status.ready != ipc.ready
        || status.restart != restart
        || status.current_script != ipc.current_script
        || status.current_line != ipc.current_line
        || status.seeking != ipc.seek_active
        || status.seek_outcome != seek_outcome
        || status.settling != ipc.settling
        || status.settle_wait_reason != ipc.settle_wait_reason
        || status.last_error != ipc.last_error
        || status.diagnostics.len() != ipc.diagnostics.len()
        || status
            .diagnostics
            .iter()
            .zip(ipc.diagnostics.iter())
            .any(|(cur, next)| {
                cur.path != next.path
                    || cur.span != next.span.map(|[start, end]| start..end)
                    || cur.line != next.line
                    || cur.column != next.column
                    || cur.message != next.message
            })
}

fn apply_ipc_status_update(status: &mut RuntimeControlStatus, ipc: IpcRuntimeStatus) -> bool {
    if !ipc_status_differs(status, &ipc) {
        return false;
    }
    if ipc.project_epoch != 0 {
        status.project_epoch = ipc.project_epoch;
    }
    if ipc.control_request_id != 0 {
        status.control_request_id = ipc.control_request_id;
    }
    status.ready = ipc.ready;
    status.restart = convert_ipc_restart_state(ipc.restart_state);
    status.current_script = ipc.current_script;
    status.current_line = ipc.current_line;
    status.seeking = ipc.seek_active;
    status.seek_outcome = ipc.seek_outcome.map(convert_ipc_seek_outcome);
    status.settling = ipc.settling;
    status.settle_wait_reason = ipc.settle_wait_reason;
    status.last_error = ipc.last_error;
    status.diagnostics = ipc
        .diagnostics
        .into_iter()
        .map(convert_ipc_diagnostic)
        .collect();
    true
}

fn convert_ipc_diagnostic(diag: IpcRuntimeDiagnostic) -> RuntimeDiagnostic {
    RuntimeDiagnostic {
        path: diag.path,
        span: diag.span.map(|[start, end]| start..end),
        line: diag.line,
        column: diag.column,
        message: diag.message,
    }
}

fn format_crash_message(
    runner_error: Option<&str>,
    disconnect_reason: Option<&str>,
    stderr_tail: &[String],
    exit_code: Option<i32>,
) -> String {
    if let Some(err) = runner_error.filter(|s| !s.trim().is_empty()) {
        return err.to_string();
    }
    if let Some(last_line) = stderr_tail.iter().rev().find(|l| !l.trim().is_empty()) {
        return last_line.clone();
    }
    if let Some(code) = exit_code {
        return format!("Engine process exited unexpectedly with code {code}");
    }
    if let Some(reason) = disconnect_reason.filter(|s| !s.trim().is_empty()) {
        return format!("Engine IPC connection lost: {reason}");
    }
    "Engine process exited unexpectedly".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_update_only_mutates_when_fields_change() {
        let mut app = App::new();
        app.init_resource::<RuntimeControlStatus>();

        let mut changed_first = false;
        let mut changed_second = false;

        let sample = IpcRuntimeStatus {
            project_epoch: 2,
            control_request_id: 7,
            ready: true,
            restart_state: IpcRestartState::Restarted,
            current_script: Some("startup.hks".into()),
            current_line: Some(12),
            last_error: None,
            diagnostics: vec![IpcRuntimeDiagnostic {
                path: "startup.hks".into(),
                span: Some([4, 10]),
                line: Some(2),
                column: Some(5),
                message: "sample diag".into(),
            }],
            seek_active: false,
            seek_outcome: Some(IpcSeekOutcome::Arrived),
            settling: false,
            settle_wait_reason: None,
            canvas_size: [1920, 1080],
            render_size: [1920, 1080],
            render_scale: 1.0,
            paused: false,
            pending_count: 0,
        };

        let sample_clone = sample.clone();
        app.world_mut()
            .resource_scope(|_w, mut status: Mut<RuntimeControlStatus>| {
                changed_first = apply_ipc_status_update(&mut status, sample);
                changed_second = apply_ipc_status_update(&mut status, sample_clone);
            });

        assert!(changed_first);
        assert!(!changed_second);
        let status = app.world().resource::<RuntimeControlStatus>();
        assert!(status.ready);
        assert_eq!(status.restart, RestartState::Restarted);
        assert_eq!(status.current_script.as_deref(), Some("startup.hks"));
        assert_eq!(status.current_line, Some(12));
        assert_eq!(status.diagnostics.len(), 1);
        assert_eq!(status.diagnostics[0].span, Some(4..10));
    }

    #[test]
    fn crash_message_prefers_runner_panic_then_stderr_then_exit_code() {
        assert_eq!(
            format_crash_message(
                Some("panic: script stack overflow"),
                Some("eof"),
                &["stderr line".into()],
                Some(101),
            ),
            "panic: script stack overflow"
        );
        assert_eq!(
            format_crash_message(None, Some("eof"), &["fatal error on line 4".into()], Some(1)),
            "fatal error on line 4"
        );
        assert_eq!(
            format_crash_message(None, Some("eof"), &[], Some(139)),
            "Engine process exited unexpectedly with code 139"
        );
    }

    #[test]
    fn crashed_child_process_transitions_state_and_preserves_stderr() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .add_message::<RequestRedraw>();

        // Use a harmless non-existent runner binary to verify immediate startup crash isolation.
        let missing_bin = std::env::temp_dir().join("hiraku-nonexistent-runner-binary-xyz");
        app.add_plugins(
            EngineIpcHostPlugin::new(std::env::temp_dir(), None, false)
                .with_runner_binary(missing_bin),
        );

        app.update();

        let state = app.world().resource::<EngineProcessState>();
        assert!(
            matches!(state, EngineProcessState::Crashed { .. }),
            "expected Crashed state for missing runner binary, got {state:?}"
        );
        assert!(
            app.world()
                .resource::<RuntimeControlStatus>()
                .last_error
                .is_some()
        );
    }

    #[cfg(unix)]
    #[test]
    fn unexpected_child_exit_captures_stderr_and_recovers_on_restart_request() {
        let script = std::env::temp_dir().join(format!(
            "hiraku-ipc-crash-test-{}.sh",
            std::process::id()
        ));
        std::fs::write(&script, "#!/bin/sh\necho 'simulated engine panic' >&2\nexit 42\n")
            .expect("write test helper script");
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755));
        }

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .add_message::<RequestRedraw>()
            .add_plugins(
                EngineIpcHostPlugin::new(std::env::temp_dir(), None, false)
                    .with_runner_binary(&script),
            );

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            app.update();
            if matches!(
                app.world().resource::<EngineProcessState>(),
                EngineProcessState::Crashed { .. }
            ) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        match app.world().resource::<EngineProcessState>() {
            EngineProcessState::Crashed {
                exit_code,
                message,
                stderr_tail,
            } => {
                assert_eq!(*exit_code, Some(42));
                assert!(
                    message.contains("simulated engine panic")
                        || stderr_tail.iter().any(|l| l.contains("simulated engine panic")),
                    "expected stderr panic message, got message={message:?}, tail={stderr_tail:?}"
                );
            }
            other => panic!("expected Crashed state, got {other:?}"),
        }

        // Fire EngineRestartRequest and verify host transitions cleanly back to Starting and respawns.
        app.world_mut().write_message(EngineRestartRequest);
        app.update();
        assert!(
            matches!(
                app.world().resource::<EngineProcessState>(),
                EngineProcessState::Starting | EngineProcessState::Crashed { .. }
            ),
            "restart request must be handled cleanly without panicking"
        );

        let _ = std::fs::remove_file(&script);
    }

    #[test]
    fn child_stdout_and_stderr_bridge_flushes_every_line_and_preserves_stderr_tail() {
        struct CountingWriter {
            buf: Vec<u8>,
            flushes: usize,
        }

        impl Write for CountingWriter {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                self.buf.extend_from_slice(data);
                Ok(data.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                self.flushes += 1;
                Ok(())
            }
        }

        let mut sink = CountingWriter {
            buf: Vec::new(),
            flushes: 0,
        };
        let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_STDERR_TAIL_LINES)));

        let stdout_input = b"INFO hiraku_engine: [hks] hello\n\nWARN hiraku_engine: minor\r\n";
        drain_child_output_lines(&stdout_input[..], None, |line| {
            write_engine_log_line(&mut sink, line);
        });

        // Stdout lines must be bridged immediately without polluting stderr_tail.
        assert_eq!(sink.flushes, 2);
        assert!(stderr_tail.lock().expect("lock").is_empty());

        // Emit more than MAX_STDERR_TAIL_LINES on stderr to verify ring-buffer retention.
        let total_stderr_lines = MAX_STDERR_TAIL_LINES + 5;
        let mut stderr_input = String::new();
        for i in 0..total_stderr_lines {
            stderr_input.push_str(&format!("stderr-line-{i}\n"));
        }
        drain_child_output_lines(stderr_input.as_bytes(), Some(&stderr_tail), |line| {
            write_engine_log_line(&mut sink, line);
        });

        assert_eq!(sink.flushes, 2 + total_stderr_lines);
        let output = String::from_utf8(sink.buf).expect("utf8 bridged output");
        assert!(output.contains("[engine] INFO hiraku_engine: [hks] hello\n"));
        assert!(output.contains("[engine] WARN hiraku_engine: minor\n"));
        assert!(output.contains("[engine] stderr-line-0\n"));
        assert!(output.contains(&format!("[engine] stderr-line-{}\n", total_stderr_lines - 1)));

        let tail = stderr_tail.lock().expect("lock");
        assert_eq!(tail.len(), MAX_STDERR_TAIL_LINES);
        assert_eq!(tail.front().map(String::as_str), Some("stderr-line-5"));
        assert_eq!(
            tail.back().map(String::as_str),
            Some(format!("stderr-line-{}", total_stderr_lines - 1).as_str())
        );

        assert_eq!(
            format_ipc_log_line(IpcLogLevel::Info, "hiraku_engine", "[hks] line"),
            "INFO hiraku_engine: [hks] line"
        );
        assert_eq!(
            format_ipc_log_line(IpcLogLevel::Error, "", "fatal"),
            "ERROR fatal"
        );
    }

    #[cfg(unix)]
    #[test]
    fn child_stdout_and_stderr_drain_without_blocking_and_keep_crash_diagnostics() {
        let script = std::env::temp_dir().join(format!(
            "hiraku-ipc-log-bridge-test-{}.sh",
            std::process::id()
        ));
        // Emit >80 KiB to stdout (larger than typical 64 KiB OS pipe buffer) alongside stderr lines
        // to verify both pipes drain live without blocking while preserving stderr_tail diagnostics.
        let pad = "x".repeat(1024);
        let body = format!(
            "#!/bin/sh\n\
             i=0\n\
             while [ \"$i\" -lt 80 ]; do\n\
               echo \"INFO hiraku_engine: [hks] burst-stdout-line-$i {pad}\"\n\
               i=$((i + 1))\n\
             done\n\
             echo 'engine stderr diagnostic 1' >&2\n\
             echo 'engine stderr fatal detail' >&2\n\
             exit 7\n"
        );
        std::fs::write(&script, body).expect("write log bridge test script");
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755));
        }

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .add_message::<RequestRedraw>()
            .add_plugins(
                EngineIpcHostPlugin::new(std::env::temp_dir(), None, false)
                    .with_runner_binary(&script),
            );

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            app.update();
            if matches!(
                app.world().resource::<EngineProcessState>(),
                EngineProcessState::Crashed { .. }
            ) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        match app.world().resource::<EngineProcessState>() {
            EngineProcessState::Crashed {
                exit_code,
                message,
                stderr_tail,
            } => {
                assert_eq!(*exit_code, Some(7));
                assert_eq!(message, "engine stderr fatal detail");
                assert!(
                    stderr_tail.iter().any(|l| l == "engine stderr diagnostic 1")
                        && stderr_tail.iter().any(|l| l == "engine stderr fatal detail"),
                    "expected both stderr lines in stderr_tail, got {stderr_tail:?}"
                );
                assert!(
                    !stderr_tail.iter().any(|l| l.contains("burst-stdout-line-")),
                    "stdout lines must not pollute stderr_tail: {stderr_tail:?}"
                );
            }
            other => panic!("expected Crashed state after drained child exit, got {other:?}"),
        }

        let _ = std::fs::remove_file(&script);
    }

    #[test]
    fn convert_runtime_control_to_ipc_propagates_overlay_deleted() {
        let mut overlay = hiraku_engine::VfsOverlay::default();
        overlay.insert_text("scripts/main.hks", "narrate(\"hi\")");
        overlay.redirect_file("textures/bg.png", PathBuf::from("/tmp/bg.png"));
        overlay.hide_path("scripts/removed.hks");
        overlay.hide_path("characters/old.char.hson");

        let ipc_plain = convert_runtime_control_to_ipc(RuntimeControl::RestartWithOverlay {
            overlay: overlay.clone(),
            entry_script: Some("scripts/main.hks".into()),
        });
        match ipc_plain {
            IpcRuntimeControl::RestartWithOverlay {
                overlay_files,
                overlay_redirects,
                overlay_deleted,
                entry_script,
                target_line,
            } => {
                assert!(overlay_files.contains_key("scripts/main.hks"));
                assert_eq!(
                    overlay_redirects.get("textures/bg.png"),
                    Some(&PathBuf::from("/tmp/bg.png"))
                );
                assert!(overlay_deleted.contains("scripts/removed.hks"));
                assert!(overlay_deleted.contains("characters/old.char.hson"));
                assert_eq!(entry_script.as_deref(), Some("scripts/main.hks"));
                assert_eq!(target_line, None);
            }
            other => panic!("expected RestartWithOverlay, got {other:?}"),
        }

        let ipc_seek = convert_runtime_control_to_ipc(RuntimeControl::RestartWithOverlayAtLine {
            overlay,
            entry_script: Some("scripts/main.hks".into()),
            target_line: Some(42),
        });
        match ipc_seek {
            IpcRuntimeControl::RestartWithOverlay {
                overlay_deleted,
                target_line,
                ..
            } => {
                assert!(overlay_deleted.contains("scripts/removed.hks"));
                assert!(overlay_deleted.contains("characters/old.char.hson"));
                assert_eq!(target_line, Some(42));
            }
            other => panic!("expected RestartWithOverlay, got {other:?}"),
        }
    }

    #[test]
    fn host_frame_ack_tracker_acks_superseded_pending_and_dropped_frames() {
        let mut tracker = HostFrameAckTracker::default();
        let f1 = PendingFrame {
            generation: 1,
            slot: 0,
            width: 1280,
            height: 720,
            logical_size: [1280, 720],
            render_scale_bits: 1.0_f32.to_bits(),
            frame_seq: 1,
            project_epoch: 1,
            applied_request_id: 1,
        };
        let f2 = PendingFrame {
            generation: 1,
            slot: 1,
            width: 1280,
            height: 720,
            logical_size: [1280, 720],
            render_scale_bits: 1.0_f32.to_bits(),
            frame_seq: 2,
            project_epoch: 1,
            applied_request_id: 2,
        };

        assert!(tracker.on_frame_ready(f1, false).is_empty());
        // Overwriting an unpresented pending frame must immediately ACK the superseded lease.
        assert_eq!(
            tracker.on_frame_ready(f2, false),
            vec![HostToRunner::AckFrame {
                surface_generation: 1,
                slot: 0,
                frame_seq: 1,
            }]
        );

        // Dropping an unpresentable pending frame (e.g. import error / missing generation) must ACK it.
        assert_eq!(
            tracker.drop_pending_frame(),
            Some(HostToRunner::AckFrame {
                surface_generation: 1,
                slot: 1,
                frame_seq: 2,
            })
        );
        assert!(tracker.pending_frame().is_none());
    }

    #[test]
    fn host_frame_ack_tracker_rotates_displayed_and_respects_seek_freeze() {
        let mut tracker = HostFrameAckTracker::default();
        let mk = |generation, slot, frame_seq| PendingFrame {
            generation,
            slot,
            width: 1920,
            height: 1080,
            logical_size: [1920, 1080],
            render_scale_bits: 1.0_f32.to_bits(),
            frame_seq,
            project_epoch: 1,
            applied_request_id: 0,
        };

        // Present initial frame in slot 0 (seq 1): no prior slot to ACK.
        assert!(tracker.on_frame_ready(mk(1, 0, 1), false).is_empty());
        let (presented, ack) = tracker.present_pending_frame().expect("present f1");
        assert_eq!(presented.frame_seq, 1);
        assert_eq!(ack, None);

        // Present next frame in slot 1 (seq 2): must ACK slot 0 (seq 1).
        assert!(tracker.on_frame_ready(mk(1, 1, 2), false).is_empty());
        let (presented, ack) = tracker.present_pending_frame().expect("present f2");
        assert_eq!(presented.frame_seq, 2);
        assert_eq!(
            ack,
            Some(HostToRunner::AckFrame {
                surface_generation: 1,
                slot: 0,
                frame_seq: 1,
            })
        );

        // Begin seek freeze: pins currently displayed slot 1 (seq 2).
        assert_eq!(
            tracker.sync_freeze_and_seek(true, true, Some((1, 1))),
            SyncFreezeAcks::default()
        );

        // Pre-activation or active-seek frames arriving while awaiting seek completion must be
        // discarded and ACKed immediately so the non-pinned slot stays free and never deadlocks a
        // strict 2-slot runner.
        assert_eq!(
            tracker.on_frame_ready(mk(1, 0, 3), true),
            vec![HostToRunner::AckFrame {
                surface_generation: 1,
                slot: 0,
                frame_seq: 3,
            }]
        );
        assert!(tracker.pending_frame().is_none());

        // Seek finishes (still frozen during settle countdown, awaiting_seek == false):
        // destination frame in gen 2 slot 0 (seq 4) is presented, while pinned slot
        // (gen 1, slot 1, seq 2) stays held and gen 1 is NOT retired yet.
        assert_eq!(
            tracker.sync_freeze_and_seek(true, false, Some((1, 1))),
            SyncFreezeAcks::default()
        );
        assert!(tracker.on_frame_ready(mk(2, 0, 4), false).is_empty());
        let (presented, ack) = tracker.present_pending_frame().expect("present destination");
        assert_eq!(presented.generation, 2);
        assert_eq!(presented.slot, 0);
        assert_eq!(ack, None);
        assert!(tracker.retireable_generations([1, 2].into_iter()).is_empty());

        // Unfreeze: must defer-ACK pinned (gen 1, slot 1, seq 2), and now gen 1 is safe to retire.
        assert_eq!(
            tracker.sync_freeze_and_seek(false, false, None),
            SyncFreezeAcks {
                immediate_acks: Vec::new(),
                deferred_displayed_acks: vec![HostToRunner::AckFrame {
                    surface_generation: 1,
                    slot: 1,
                    frame_seq: 2,
                }],
                restored_canvas: None,
            }
        );
        assert_eq!(tracker.retireable_generations([1, 2].into_iter()), vec![1]);

        // Duplicate delivery of the exact currently displayed lease must never ACK the displayed slot.
        assert!(tracker.on_frame_ready(mk(2, 0, 4), false).is_empty());
        let (_presented, ack) = tracker.present_pending_frame().expect("re-present same lease");
        assert_eq!(ack, None);

        // Triple-buffer rotation across slots 0 -> 1 -> 2 -> 0:
        assert!(tracker.on_frame_ready(mk(2, 1, 5), false).is_empty());
        let (_, ack) = tracker.present_pending_frame().expect("present slot 1");
        assert_eq!(
            ack,
            Some(HostToRunner::AckFrame {
                surface_generation: 2,
                slot: 0,
                frame_seq: 4,
            })
        );
        assert!(tracker.on_frame_ready(mk(2, 2, 6), false).is_empty());
        let (_, ack) = tracker.present_pending_frame().expect("present slot 2");
        assert_eq!(
            ack,
            Some(HostToRunner::AckFrame {
                surface_generation: 2,
                slot: 1,
                frame_seq: 5,
            })
        );
        // Pin slot 2 during seek freeze and verify slots 0 and 1 are discarded & ACKed immediately.
        assert_eq!(
            tracker.sync_freeze_and_seek(true, true, Some((2, 2))),
            SyncFreezeAcks::default()
        );
        assert_eq!(
            tracker.on_frame_ready(mk(2, 0, 7), true),
            vec![HostToRunner::AckFrame {
                surface_generation: 2,
                slot: 0,
                frame_seq: 7,
            }]
        );
        assert_eq!(
            tracker.on_frame_ready(mk(2, 1, 8), true),
            vec![HostToRunner::AckFrame {
                surface_generation: 2,
                slot: 1,
                frame_seq: 8,
            }]
        );
    }

    #[test]
    fn has_pending_gpu_acks_only_requests_redraw_for_unflushed_acks() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .add_message::<RequestRedraw>();

        let mut cfg = EngineIpcHostConfig::new(std::env::temp_dir(), None, false);
        cfg.auto_spawn = false;
        app.add_plugins(EngineIpcHostPlugin::with_config(cfg));

        assert!(!app.world().resource::<EngineIpcHostState>().has_pending_gpu_acks());

        let (tx, rx) = crossbeam_channel::unbounded::<HostToRunner>();
        let sink: DeferredAckSink = Arc::new(arc_swap::ArcSwapOption::from_pointee(tx));
        let expected_ack = HostToRunner::AckFrame {
            surface_generation: 1,
            slot: 2,
            frame_seq: 3,
        };
        {
            let mut host = app.world_mut().resource_mut::<EngineIpcHostState>();
            host.pending_gpu_acks.push(DeferredGpuAck {
                ack: expected_ack.clone(),
                sink,
            });
        }
        assert!(
            app.world()
                .resource::<EngineIpcHostState>()
                .has_pending_gpu_acks(),
            "unflushed pending_gpu_acks must request RenderApp redraw"
        );

        let waker: WinitWaker = Arc::new(OnceLock::new());
        let mut held_cb: Option<Box<dyn FnOnce() + Send + 'static>> = None;
        let in_flight = {
            let mut host = app.world_mut().resource_mut::<EngineIpcHostState>();
            let in_flight = Arc::clone(&host.in_flight_gpu_acks);
            let mut extracted_acks = std::mem::take(&mut host.pending_gpu_acks);
            flush_deferred_gpu_acks_with(&mut extracted_acks, &in_flight, waker, |cb| {
                held_cb = Some(cb);
            });
            assert_eq!(in_flight.load(Ordering::Acquire), 1);
            in_flight
        };
        assert!(
            !app.world()
                .resource::<EngineIpcHostState>()
                .has_pending_gpu_acks(),
            "already-extracted in_flight_gpu_acks must NOT spin redundant Host RequestRedraw frames"
        );
        held_cb.take().expect("fence cb")();
        assert_eq!(in_flight.load(Ordering::Acquire), 0);
        assert_eq!(rx.try_recv().ok(), Some(expected_ack));
    }

    #[test]
    fn host_frame_ack_tracker_prevents_two_slot_starvation_during_pre_activation_and_rapid_reseek() {
        let mut tracker = HostFrameAckTracker::default();
        let mk = |generation, slot, frame_seq| PendingFrame {
            generation,
            slot,
            width: 1920,
            height: 1080,
            logical_size: [1920, 1080],
            render_scale_bits: 1.0_f32.to_bits(),
            frame_seq,
            project_epoch: 1,
            applied_request_id: 0,
        };

        // Display slot 0 (seq 1).
        assert!(tracker.on_frame_ready(mk(1, 0, 1), false).is_empty());
        let (_, ack) = tracker.present_pending_frame().expect("present slot 0");
        assert_eq!(ack, None);

        // User initiates `begin_seek`: ViewportSeekFreezeState sets `awaiting_seek_finish = true`
        // BEFORE the runner reports `Compiling`/`seeking` (`status.seeking == false`).
        let freeze_pre_activation = ViewportSeekFreezeState {
            awaiting_seek_finish: true,
            ..Default::default()
        };
        let idle_status = RuntimeControlStatus::default();
        assert!(freeze_is_awaiting_seek(
            Some(&freeze_pre_activation),
            &idle_status,
            false,
        ));

        // An already-in-flight pre-seek frame arrives on slot 1 (seq 2) before runner status
        // updates. Host must pin slot 0 and immediately discard & ACK slot 1 so slot 1 stays free!
        assert_eq!(tracker.reconcile_pinned_freeze(Some((1, 0))), None);
        assert_eq!(
            tracker.on_frame_ready(
                mk(1, 1, 2),
                freeze_is_awaiting_seek(Some(&freeze_pre_activation), &idle_status, false),
            ),
            vec![HostToRunner::AckFrame {
                surface_generation: 1,
                slot: 1,
                frame_seq: 2,
            }]
        );
        assert_eq!(
            tracker.displayed,
            Some(SlotLease {
                generation: 1,
                slot: 0,
                frame_seq: 1,
            })
        );
        assert_eq!(tracker.pinned_freeze, tracker.displayed);

        // Phase 3 settle (`awaiting_seek_finish == false`, `unfreeze_countdown == 2`):
        // destination frame arrives on slot 1 (seq 3) and is promoted to `displayed`.
        let freeze_settling = ViewportSeekFreezeState {
            awaiting_seek_finish: false,
            unfreeze_countdown: 2,
            ..Default::default()
        };
        assert!(!freeze_is_awaiting_seek(
            Some(&freeze_settling),
            &idle_status,
            true,
        ));
        assert!(tracker.on_frame_ready(mk(1, 1, 3), false).is_empty());
        let (_, ack) = tracker.present_pending_frame().expect("present settled");
        assert_eq!(ack, None);

        // Rapid consecutive seek triggered during Phase 3 (`awaiting_seek_finish` flips back to
        // true while slot 0 is still pinned and slot 1 is displayed): must immediately queue a
        // deferred ACK for slot 1 (seq 3) and revert `displayed` back to pinned slot 0 (seq 1).
        let sync = tracker.sync_freeze_and_seek(true, true, Some((1, 0)));
        assert!(sync.immediate_acks.is_empty());
        assert_eq!(
            sync.deferred_displayed_acks,
            vec![HostToRunner::AckFrame {
                surface_generation: 1,
                slot: 1,
                frame_seq: 3,
            }]
        );
        assert_eq!(
            sync.restored_canvas,
            Some(SlotLease {
                generation: 1,
                slot: 0,
                frame_seq: 1,
            })
        );
        assert_eq!(tracker.displayed, tracker.pinned_freeze);
    }

    #[test]
    fn seek_completion_in_same_poll_batch_preserves_destination_frame_while_awaiting_seek_finish() {
        let mut tracker = HostFrameAckTracker::default();
        let mk = |generation, slot, frame_seq| PendingFrame {
            generation,
            slot,
            width: 1920,
            height: 1080,
            logical_size: [1920, 1080],
            render_scale_bits: 1.0_f32.to_bits(),
            frame_seq,
            project_epoch: 1,
            applied_request_id: 0,
        };

        // Initial displayed frame on slot 0 (seq 1), then freeze begins (`awaiting_seek_finish`).
        assert!(tracker.on_frame_ready(mk(1, 0, 1), false).is_empty());
        let _ = tracker.present_pending_frame();
        assert_eq!(tracker.reconcile_pinned_freeze(Some((1, 0))), None);

        // Freeze still has `awaiting_seek_finish == true` because `tick_seek_freeze_state` has not
        // run yet on this tick, while the poll batch already observed seeking (`observed_active`)
        // and then received `StatusUpdate(ready=true, seeking=false, Restarted)` right before the
        // destination `FrameReady` (e.g. while paused).
        let freeze_before_tick = ViewportSeekFreezeState {
            awaiting_seek_finish: true,
            observed_seek_active: false,
            ..Default::default()
        };
        let completed_status = RuntimeControlStatus {
            ready: true,
            restart: RestartState::Restarted,
            seeking: false,
            ..Default::default()
        };

        // Pre-activation (no active seek observed yet): still discards stale in-flight frames.
        assert!(freeze_is_awaiting_seek(
            Some(&freeze_before_tick),
            &completed_status,
            false,
        ));

        // Same-batch seek completion (active seek was observed earlier in the batch, or on a prior
        // tick via `freeze.observed_seek_active`): must NOT discard the destination frame!
        let discard = freeze_is_awaiting_seek(Some(&freeze_before_tick), &completed_status, true);
        assert!(!discard);
        assert!(tracker.on_frame_ready(mk(1, 1, 2), discard).is_empty());
        assert_eq!(tracker.pending_frame(), Some(mk(1, 1, 2)));

        let (presented, prev_ack) = tracker
            .present_pending_frame()
            .expect("destination frame must be preserved and presented");
        assert_eq!(presented.slot, 1);
        assert_eq!(presented.frame_seq, 2);
        assert_eq!(prev_ack, None);
    }

    #[test]
    fn deferred_displayed_slot_acks_wait_for_gpu_completion_and_ignore_closed_sessions() {
        let mut pending_gpu_acks = Vec::new();
        let in_flight_gpu_acks = Arc::new(AtomicUsize::new(0));
        let waker: WinitWaker = Arc::new(OnceLock::new());
        let (tx, rx) = crossbeam_channel::unbounded::<HostToRunner>();
        let sink: DeferredAckSink = Arc::new(arc_swap::ArcSwapOption::from_pointee(tx));

        let ack1 = HostToRunner::AckFrame {
            surface_generation: 1,
            slot: 0,
            frame_seq: 1,
        };
        pending_gpu_acks.push(DeferredGpuAck {
            ack: ack1.clone(),
            sink: Arc::clone(&sink),
        });

        // Before RenderApp flushes and the GPU fence fires, nothing is sent to the runner.
        assert!(rx.try_recv().is_err());

        let mut fence_cb: Option<Box<dyn FnOnce() + Send + 'static>> = None;
        flush_deferred_gpu_acks_with(
            &mut pending_gpu_acks,
            &in_flight_gpu_acks,
            Arc::clone(&waker),
            |cb| {
                fence_cb = Some(cb);
            },
        );
        assert!(pending_gpu_acks.is_empty());
        assert_eq!(in_flight_gpu_acks.load(Ordering::Acquire), 1);
        assert!(
            rx.try_recv().is_err(),
            "displayed-slot ACK must not be sent before GPU work completes"
        );

        // Once the GPU completion callback runs, the deferred ACK is delivered and in-flight drops to 0.
        fence_cb.take().expect("registered GPU fence")();
        assert_eq!(rx.try_recv().ok(), Some(ack1));
        assert_eq!(in_flight_gpu_acks.load(Ordering::Acquire), 0);

        // If a session shuts down before its GPU fence fires, the ACK is cleanly ignored.
        let ack2 = HostToRunner::AckFrame {
            surface_generation: 1,
            slot: 1,
            frame_seq: 2,
        };
        pending_gpu_acks.push(DeferredGpuAck {
            ack: ack2,
            sink: Arc::clone(&sink),
        });
        let mut stale_cb: Option<Box<dyn FnOnce() + Send + 'static>> = None;
        flush_deferred_gpu_acks_with(
            &mut pending_gpu_acks,
            &in_flight_gpu_acks,
            waker,
            |cb| {
                stale_cb = Some(cb);
            },
        );
        // Simulate session shutdown clearing the Sender immediately.
        sink.swap(None);
        stale_cb.take().expect("registered stale fence")();
        assert_eq!(in_flight_gpu_acks.load(Ordering::Acquire), 0);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn extract_schedule_and_render_completion_channel_round_trip_without_locks() {
        use bevy::app::SubApp;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .add_message::<RequestRedraw>();

        // Install a lightweight RenderApp sub-app before EngineIpcHostPlugin so `has_render_app`
        // is `true` and `extract_host_render_work` runs in `ExtractSchedule`.
        let mut render_sub_app = SubApp::new();
        render_sub_app.set_extract(|main_world, render_world| {
            let mut mw = MainWorld::default();
            std::mem::swap(main_world, &mut *mw);
            render_world.insert_resource(mw);
            render_world.run_schedule(ExtractSchedule);
            let mut restored = render_world
                .remove_resource::<MainWorld>()
                .expect("MainWorld resource");
            std::mem::swap(main_world, &mut *restored);
        });
        app.insert_sub_app(RenderApp, render_sub_app);

        let mut cfg = EngineIpcHostConfig::new(std::env::temp_dir(), None, true);
        cfg.auto_spawn = false;
        app.add_plugins(EngineIpcHostPlugin::with_config(cfg));

        let (s0, s1, s2) = {
            let mut images = app.world_mut().resource_mut::<Assets<Image>>();
            (
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
            )
        };
        let mut mock = {
            let mut host = app.world_mut().resource_mut::<EngineIpcHostState>();
            assert!(host.has_render_app);
            host.generations.insert(
                1,
                SurfaceGenerationEntry {
                    backend: SharedSurfaceBackend::ShmFallback,
                    width: 640,
                    height: 360,
                    handles: [s0.clone(), s1, s2],
                    imported_ready: Arc::new(AtomicBool::new(true)),
                    import_error: Arc::new(OnceLock::new()),
                    import_failure_reported: false,
                },
            );
            attach_mock_runner_session(&mut host)
        };

        // 1. Send ShmFallback FrameReady -> MainWorld presents canvas handle & queues `pending_shm_syncs`,
        //    waiting for RenderApp completion before advancing `EnginePresentedFrameStatus`!
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::FrameReady {
                    generation: 1,
                    slot: 0,
                    width: 640,
                    height: 360,
                    logical_size: [640, 360],
                    render_scale: 1.0,
                    frame_seq: 7,
                    project_epoch: 1,
                    applied_request_id: 2,
                },
                ImportedFds::default(),
            ))
            .unwrap();
        app.update();

        assert_eq!(app.world().resource::<HirakuCanvas>().image, s0);
        assert_eq!(
            app.world()
                .resource::<EnginePresentedFrameStatus>()
                .presented_frame_seq,
            0,
            "ShmFallback with RenderApp must wait for RenderApp SHM upload completion before reporting presented_frame_seq"
        );

        // 2. Verify ExtractSchedule drained `pending_shm_syncs` into RenderApp's `ExtractedHostRenderWork`
        //    and simulate RenderApp sending `HostRenderCompletion::ShmPresented` back over the channel.
        {
            let render_app = app.sub_app_mut(RenderApp);
            let mut work = render_app
                .world_mut()
                .resource_mut::<ExtractedHostRenderWork>();
            assert_eq!(work.pending_shm_syncs.len(), 1);
            let upload = work.pending_shm_syncs.pop().unwrap();
            assert_eq!(upload.frame_seq, 7);
            let tx = render_app
                .world()
                .resource::<HostRenderSharedHandles>()
                .completions_tx
                .clone();
            tx.send(HostRenderCompletion::ShmPresented(upload)).unwrap();
        }

        // 3. Next MainWorld update drains the completion channel and records presented telemetry!
        app.update();
        assert_eq!(
            *app.world().resource::<EnginePresentedFrameStatus>(),
            EnginePresentedFrameStatus {
                presented_project_epoch: 1,
                presented_frame_seq: 7,
                presented_request_id: 2,
                surface_generation: 1,
            }
        );

        drop(mock._child_stdin.take());
    }

    #[test]
    fn apply_pending_presented_frame_runs_before_viewport_sync_canvas_image_in_same_update() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<bevy::input_focus::InputFocus>()
            .init_resource::<crate::layout::EditorLayoutState>()
            .init_resource::<crate::ui::multi_window::MultiWindowManager>()
            .insert_resource(crate::model::EditorProject::load_embedded_demo())
            .add_message::<crate::ui::toolbar::PreviewLaunchRequest>()
            .add_message::<RequestRedraw>();

        let mut cfg = EngineIpcHostConfig::new(std::env::temp_dir(), None, false);
        cfg.auto_spawn = false;
        app.add_plugins((
            EngineIpcHostPlugin::with_config(cfg),
            crate::ui::viewport::ViewportPlugin,
        ));

        let (slot0_handle, slot1_handle, slot2_handle) = {
            let mut images = app.world_mut().resource_mut::<Assets<Image>>();
            (
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
            )
        };
        let initial_canvas = app.world().resource::<HirakuCanvas>().image.clone();
        let img_entity = app
            .world_mut()
            .spawn((
                crate::ui::viewport::GameViewportImage,
                ImageNode::new(initial_canvas),
                Node::default(),
                BorderColor::default(),
            ))
            .id();

        {
            let mut host = app.world_mut().resource_mut::<EngineIpcHostState>();
            host.generations.insert(
                1,
                SurfaceGenerationEntry {
                    backend: SharedSurfaceBackend::MacOsIoSurface,
                    width: 1280,
                    height: 720,
                    handles: [
                        slot0_handle.clone(),
                        slot1_handle.clone(),
                        slot2_handle.clone(),
                    ],
                    imported_ready: Arc::new(AtomicBool::new(true)),
                    import_error: Arc::new(OnceLock::new()),
                    import_failure_reported: false,
                },
            );
            host.frame_acks.on_frame_ready(
                PendingFrame {
                    generation: 1,
                    slot: 2,
                    width: 1280,
                    height: 720,
                    logical_size: [1280, 720],
                    render_scale_bits: 1.0_f32.to_bits(),
                    frame_seq: 1,
                    project_epoch: 1,
                    applied_request_id: 1,
                },
                false,
            );
        }

        // A single Update tick must both present slot 2 onto HirakuCanvas AND sync ImageNode to
        // slot 2 before RenderApp runs.
        app.update();

        assert_eq!(app.world().resource::<HirakuCanvas>().image, slot2_handle);
        let image_node = app
            .world()
            .entity(img_entity)
            .get::<ImageNode>()
            .expect("ImageNode");
        assert_eq!(image_node.image, slot2_handle);
    }

    #[test]
    fn back_to_back_freeze_reconciles_pinned_slot_to_new_frozen_frame() {
        let mut tracker = HostFrameAckTracker::default();
        let mk = |generation, slot, frame_seq| PendingFrame {
            generation,
            slot,
            width: 1920,
            height: 1080,
            logical_size: [1920, 1080],
            render_scale_bits: 1.0_f32.to_bits(),
            frame_seq,
            project_epoch: 1,
            applied_request_id: 0,
        };

        // Present slot A (gen 1, slot 0, seq 1) and pin it during freeze #1.
        assert!(tracker.on_frame_ready(mk(1, 0, 1), false).is_empty());
        let _ = tracker.present_pending_frame();
        assert_eq!(
            tracker.sync_freeze_and_seek(true, false, Some((1, 0))),
            SyncFreezeAcks::default()
        );

        // Destination frame arrives on slot B (gen 2, slot 1, seq 2) during Phase 3 settle.
        assert!(tracker.on_frame_ready(mk(2, 1, 2), false).is_empty());
        let (_, ack) = tracker.present_pending_frame().expect("present slot B");
        assert_eq!(ack, None);

        // Before the host ever observes `!is_frozen`, ViewportSeekFreezeState unfroze and
        // immediately re-captured slot B as its new `frozen_frame` for a consecutive seek!
        let sync = tracker.sync_freeze_and_seek(true, true, Some((2, 1)));
        assert!(sync.immediate_acks.is_empty());
        // Must defer-ACK stale slot A (gen 1, slot 0, seq 1), NEVER slot B!
        assert_eq!(
            sync.deferred_displayed_acks,
            vec![HostToRunner::AckFrame {
                surface_generation: 1,
                slot: 0,
                frame_seq: 1,
            }]
        );
        assert_eq!(sync.restored_canvas, None);
        assert_eq!(
            tracker.pinned_freeze,
            Some(SlotLease {
                generation: 2,
                slot: 1,
                frame_seq: 2,
            })
        );
        assert_eq!(tracker.displayed, tracker.pinned_freeze);
        assert_eq!(tracker.retireable_generations([1, 2].into_iter()), vec![1]);
    }

    #[test]
    fn restoring_pinned_frame_from_older_generation_restores_canvas_image_and_size() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<ViewportSeekFreezeState>()
            .add_message::<RequestRedraw>();

        let mut cfg = EngineIpcHostConfig::new(std::env::temp_dir(), None, false);
        cfg.auto_spawn = false;
        app.add_plugins(EngineIpcHostPlugin::with_config(cfg));

        let (gen1_s0, gen1_s1, gen1_s2, gen2_s0, gen2_s1, gen2_s2) = {
            let mut images = app.world_mut().resource_mut::<Assets<Image>>();
            (
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
            )
        };

        {
            let mut host = app.world_mut().resource_mut::<EngineIpcHostState>();
            host.generations.insert(
                1,
                SurfaceGenerationEntry {
                    backend: SharedSurfaceBackend::MacOsIoSurface,
                    width: 1280,
                    height: 720,
                    handles: [gen1_s0.clone(), gen1_s1.clone(), gen1_s2.clone()],
                    imported_ready: Arc::new(AtomicBool::new(true)),
                    import_error: Arc::new(OnceLock::new()),
                    import_failure_reported: false,
                },
            );
            host.generations.insert(
                2,
                SurfaceGenerationEntry {
                    backend: SharedSurfaceBackend::MacOsIoSurface,
                    width: 1920,
                    height: 1080,
                    handles: [gen2_s0.clone(), gen2_s1.clone(), gen2_s2.clone()],
                    imported_ready: Arc::new(AtomicBool::new(true)),
                    import_error: Arc::new(OnceLock::new()),
                    import_failure_reported: false,
                },
            );
            // Gen 1 slot 2 (1280x720) was pinned by freeze, and Gen 2 slot 1 (1920x1080) was
            // subsequently promoted to displayed during Phase 3 settle.
            host.frame_acks.pinned_freeze = Some(SlotLease {
                generation: 1,
                slot: 2,
                frame_seq: 1,
            });
            host.frame_acks.displayed = Some(SlotLease {
                generation: 2,
                slot: 1,
                frame_seq: 2,
            });
        }
        {
            let mut canvas = app.world_mut().resource_mut::<HirakuCanvas>();
            canvas.image = gen2_s1.clone();
            canvas.size = UVec2::new(1920, 1080);
        }
        {
            let mut freeze = app.world_mut().resource_mut::<ViewportSeekFreezeState>();
            freeze.frozen_frame = Some(gen1_s2.clone());
            freeze.awaiting_seek_finish = true;
        }

        // Rapid re-seek restores pinned Gen 1 slot 2 -> both canvas.image AND canvas.size must match 1280x720!
        app.update();

        let canvas = app.world().resource::<HirakuCanvas>();
        assert_eq!(canvas.image, gen1_s2);
        assert_eq!(canvas.size, UVec2::new(1280, 720));
    }

    #[test]
    fn stage_inspect_and_edit_ipc_conversions_preserve_all_fields() {
        let cmd = StageEditCommand::SetTransform2dOverride {
            target: StageInspectTarget::Character { id: "alice".into() },
            position_norm: Some([0.25, 0.75]),
            offset_px: Some([12.0, -8.0]),
            scale: Some(1.2),
            rotation_deg: Some(-15.0),
        };
        let ipc_cmd = convert_stage_edit_to_ipc(&cmd);
        assert_eq!(
            ipc_cmd,
            IpcStageEditCommand::SetTransform2dOverride {
                target: IpcStageInspectTarget::Character { id: "alice".into() },
                position_norm: Some([0.25, 0.75]),
                offset_px: Some([12.0, -8.0]),
                scale: Some(1.2),
                rotation_deg: Some(-15.0),
            }
        );

        let ipc_snap = IpcStageInspectSnapshot {
            revision: 7,
            project_epoch: 2,
            control_request_id: 9,
            canvas_size: [1920, 1080],
            stage_uv_rect: [0.0, 0.0, 1.0, 0.75],
            camera_2d_inv_basis: [[0.5, 0.0], [0.0, 0.5]],
            elements: vec![IpcStageInspectElement {
                target: IpcStageInspectTarget::Picture { id: "cg1".into() },
                label: "Picture (cg1)".into(),
                z_order: 5.0,
                is_3d: false,
                visible: true,
                has_override: true,
                position_norm: [0.5, 0.5],
                stage_pos_px: [0.0, 0.0],
                stage_rel_pct: [50.0, 50.0],
                offset_px: [0.0, 0.0],
                pivot_uv: [0.5, 0.5],
                bounds_uv: [0.2, 0.2, 0.8, 0.8],
                unrotated_bounds_uv: [0.2, 0.2, 0.8, 0.8],
                quad_corners_uv: [[0.2, 0.2], [0.8, 0.2], [0.8, 0.8], [0.2, 0.8]],
                size_px: [600.0, 400.0],
                scale: 1.0,
                rotation_deg: 0.0,
                world_pos: [0.0, 0.0, 5.0],
                world_rot_quat: [0.0, 0.0, 0.0, 1.0],
                world_scale: [1.0, 1.0, 1.0],
                provenance: Some(IpcStageProvenance {
                    script_path: "scripts/ch1.hks".into(),
                    line: 14,
                    span: Some([120, 168]),
                    in_helper_call: false,
                }),
                stage_asset_path: Some("stages/room.stage.hson".into()),
                camera_id: Some("mainCam".into()),
                gizmo_pivot_3d: Some([0.0, 1.6, 1.5]),
                drag_2d_inv_basis: Some([[1.0, 0.0], [0.0, 1.0]]),
            }],
            camera_3d: Some(IpcStageCamera3dSnapshot {
                view_proj: [
                    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
                ],
                camera_pos: [0.0, 1.6, 4.0],
                fov_deg: 45.0,
            }),
            active_modal_ui: true,
            has_interactive_screen: true,
            has_editable_stage_elements: true,
        };
        let host_snap = convert_ipc_stage_inspect_snapshot(ipc_snap);
        assert_eq!(host_snap.revision, 7);
        assert_eq!(host_snap.canvas_size, [1920, 1080]);
        assert_eq!(host_snap.stage_uv_rect, [0.0, 0.0, 1.0, 0.75]);
        assert_eq!(host_snap.camera_2d_inv_basis, [[0.5, 0.0], [0.0, 0.5]]);
        assert!(host_snap.active_modal_ui);
        assert!(host_snap.has_interactive_screen);
        assert!(host_snap.has_editable_stage_elements);
        assert_eq!(host_snap.elements.len(), 1);
        assert_eq!(
            host_snap.elements[0].stage_asset_path.as_deref(),
            Some("stages/room.stage.hson")
        );
        assert_eq!(host_snap.elements[0].camera_id.as_deref(), Some("mainCam"));
        assert_eq!(
            host_snap.elements[0].drag_2d_inv_basis,
            Some([[1.0, 0.0], [0.0, 1.0]])
        );
        assert_eq!(
            host_snap.elements[0]
                .provenance
                .as_ref()
                .map(|p| (p.script_path.as_str(), p.line, p.span)),
            Some(("scripts/ch1.hks", 14, Some([120, 168])))
        );
        assert_eq!(host_snap.camera_3d.map(|c| c.fov_deg), Some(45.0));

        let pick = convert_ipc_stage_pick_result(IpcStagePickResult {
            request_id: 42,
            project_epoch: 2,
            control_request_id: 9,
            hit: Some(IpcStageInspectTarget::Background),
        });
        assert_eq!(
            pick,
            StagePickResult {
                request_id: 42,
                hit: Some(StageInspectTarget::Background),
            }
        );
    }

    struct MockRunnerHarness {
        inbound_tx: crossbeam_channel::Sender<IncomingIpcEvent>,
        outbound_rx: crossbeam_channel::Receiver<HostToRunner>,
        _child_stdin: Option<std::process::ChildStdin>,
    }

    fn attach_mock_runner_session(host: &mut EngineIpcHostState) -> MockRunnerHarness {
        #[cfg(unix)]
        let mut child_cmd = {
            let mut c = Command::new("cat");
            c.stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            c
        };
        #[cfg(windows)]
        let mut child_cmd = {
            let mut c = Command::new("cmd");
            c.args(["/C", "more"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            c
        };

        let mut child = child_cmd.spawn().expect("spawn inert mock child process");
        let child_stdin = child.stdin.take();
        let (outbound_tx, outbound_rx) = crossbeam_channel::unbounded::<HostToRunner>();
        let (inbound_tx, inbound_rx) = crossbeam_channel::unbounded::<IncomingIpcEvent>();
        let session = ActiveRunnerSession {
            child,
            outbound_tx: Arc::new(arc_swap::ArcSwapOption::from_pointee(outbound_tx)),
            inbound_rx,
            stderr_tail: Arc::new(Mutex::new(VecDeque::new())),
            shutdown_flag: Arc::new(AtomicBool::new(false)),
            io_thread: None,
            stdout_thread: None,
            stderr_thread: None,
            shutdown_initiated: false,
            connected: true,
            ipc_disconnected: None,
            disconnect_observed_at: None,
        };
        host.session = Some(session);
        MockRunnerHarness {
            inbound_tx,
            outbound_rx,
            _child_stdin: child_stdin,
        }
    }

    fn drain_outbound(rx: &crossbeam_channel::Receiver<HostToRunner>) -> Vec<HostToRunner> {
        let mut out = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            out.push(msg);
        }
        out
    }

    #[test]
    fn switch_same_resolution_rejects_stale_frame() {
        let root_a = std::env::temp_dir().join("hiraku-host-epoch-a");
        let storage_a = root_a.join("temp");
        let root_b = std::env::temp_dir().join("hiraku-host-epoch-b");
        let storage_b = root_b.join("temp");

        let mut app = App::new();
        configure_host_app(&mut app, root_a.clone());
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .add_message::<RequestRedraw>();

        let mut cfg = EngineIpcHostConfig::new(root_a.clone(), Some(storage_a.clone()), true);
        cfg.auto_spawn = false;
        app.add_plugins(EngineIpcHostPlugin::with_config(cfg));

        let (slot0_handle, slot1_handle, slot2_handle) = {
            let mut images = app.world_mut().resource_mut::<Assets<Image>>();
            (
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
            )
        };
        let fallback_handle = app
            .world()
            .resource::<EngineIpcHostState>()
            .fallback_canvas_image
            .clone();

        let mut mock = {
            let mut host = app.world_mut().resource_mut::<EngineIpcHostState>();
            // Shared 1920x1080 SurfaceSet generation 1 used across both Project A and Project B!
            host.generations.insert(
                1,
                SurfaceGenerationEntry {
                    backend: SharedSurfaceBackend::MacOsIoSurface,
                    width: 1920,
                    height: 1080,
                    handles: [
                        slot0_handle.clone(),
                        slot1_handle.clone(),
                        slot2_handle.clone(),
                    ],
                    imported_ready: Arc::new(AtomicBool::new(true)),
                    import_error: Arc::new(OnceLock::new()),
                    import_failure_reported: false,
                },
            );
            attach_mock_runner_session(&mut host)
        };

        // 1. Present initial Project A (`project_epoch = 1`) 1920x1080 frame on slot 0.
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::FrameReady {
                    generation: 1,
                    slot: 0,
                    width: 1920,
                    height: 1080,
                    logical_size: [1920, 1080],
                    render_scale: 1.0,
                    frame_seq: 1,
                    project_epoch: 1,
                    applied_request_id: 0,
                },
                ImportedFds::default(),
            ))
            .unwrap();
        app.update();
        assert_eq!(app.world().resource::<HirakuCanvas>().image, slot0_handle);
        assert_eq!(
            app.world()
                .resource::<RuntimeControlStatus>()
                .presented_project_epoch,
            1
        );
        assert_eq!(
            app.world()
                .resource::<EnginePresentedFrameStatus>()
                .presented_project_epoch,
            1
        );

        // 2. Host initiates switch to Project B (`1920x1080`, `target_epoch = 2`).
        app.world_mut()
            .write_message(RuntimeControl::SwitchProjectWithStorage {
                root: root_b.clone(),
                storage_root: Some(storage_b.clone()),
            });
        app.update();

        let sent_switch = drain_outbound(&mock.outbound_rx);
        assert!(
            sent_switch.iter().any(|m| matches!(
                m,
                HostToRunner::RuntimeControl {
                    request_id: 1,
                    project_epoch: 2,
                    command: IpcRuntimeControl::SwitchProjectWithStorage { root, .. },
                } if root == &root_b
            )),
            "expected tagged SwitchProjectWithStorage(epoch=2), got {sent_switch:?}"
        );
        assert_eq!(
            app.world().resource::<HirakuCanvas>().image,
            fallback_handle,
            "canvas must reset to placeholder while project switch is pending"
        );
        // Active root & dynamic asset root MUST remain `root_a` until `ProjectApplied` arrives!
        assert_eq!(
            app.world()
                .resource::<EngineIpcHostState>()
                .current_project_root,
            root_a
        );
        assert_eq!(
            app.world().resource::<EditorDynamicAssetRoot>().current(),
            root_a
        );

        // 3. Stale `project_epoch = 1` FrameReady (same 1920x1080 generation 1!), StatusUpdate,
        // StageInspect, and StagePickResult arrive while awaiting `project_epoch = 2`.
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::FrameReady {
                    generation: 1,
                    slot: 1,
                    width: 1920,
                    height: 1080,
                    logical_size: [1920, 1080],
                    render_scale: 1.0,
                    frame_seq: 2,
                    project_epoch: 1,
                    applied_request_id: 0,
                },
                ImportedFds::default(),
            ))
            .unwrap();
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::StatusUpdate(IpcRuntimeStatus {
                    project_epoch: 1,
                    control_request_id: 0,
                    ready: true,
                    restart_state: IpcRestartState::Restarted,
                    current_script: Some("stale_a.hks".into()),
                    current_line: Some(88),
                    last_error: None,
                    diagnostics: Vec::new(),
                    seek_active: false,
                    seek_outcome: None,
                    settling: false,
                    settle_wait_reason: None,
                    canvas_size: [1920, 1080],
                    render_size: [1920, 1080],
                    render_scale: 1.0,
                    paused: true,
                    pending_count: 0,
                }),
                ImportedFds::default(),
            ))
            .unwrap();
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::StageInspect(IpcStageInspectSnapshot {
                    revision: 55,
                    project_epoch: 1,
                    control_request_id: 0,
                    canvas_size: [1920, 1080],
                    stage_uv_rect: [0.0, 0.0, 1.0, 1.0],
                    camera_2d_inv_basis: [[1.0, 0.0], [0.0, 1.0]],
                    elements: Vec::new(),
                    camera_3d: None,
                    active_modal_ui: false,
                    has_interactive_screen: false,
                    has_editable_stage_elements: true,
                }),
                ImportedFds::default(),
            ))
            .unwrap();
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::StagePickResult(IpcStagePickResult {
                    request_id: 77,
                    project_epoch: 1,
                    control_request_id: 0,
                    hit: Some(IpcStageInspectTarget::Background),
                }),
                ImportedFds::default(),
            ))
            .unwrap();
        app.update();

        // Stale FrameReady MUST be immediately ACKed so 2-slot double-buffering never deadlocks,
        // and MUST NEVER be bound to `HirakuCanvas`!
        let stale_acks = drain_outbound(&mock.outbound_rx);
        assert_eq!(
            stale_acks,
            vec![HostToRunner::AckFrame {
                surface_generation: 1,
                slot: 1,
                frame_seq: 2,
            }],
            "stale-epoch FrameReady must be immediately ACKed"
        );
        assert_eq!(
            app.world().resource::<HirakuCanvas>().image,
            fallback_handle,
            "stale-epoch 1920x1080 frame must NEVER be displayed on the new project"
        );
        let status_mid = app.world().resource::<RuntimeControlStatus>();
        assert_eq!(status_mid.current_script, None, "stale StatusUpdate must be ignored");
        assert_ne!(status_mid.presented_project_epoch, 2);
        assert_eq!(
            app.world().resource::<StageInspectSnapshot>().revision,
            0,
            "stale StageInspect must be ignored"
        );
        let mut pick_cursor = bevy::ecs::message::MessageCursor::<StagePickResult>::default();
        assert_eq!(
            pick_cursor
                .read(app.world().resource::<Messages<StagePickResult>>())
                .count(),
            0,
            "stale StagePickResult must be ignored"
        );

        // 4. Runner commits Project B (`ProjectApplied { project_epoch: 2 }`) and publishes a
        // fresh `project_epoch = 2` frame on the same 1920x1080 `generation = 1` surface!
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::ProjectApplied {
                    request_id: 1,
                    project_epoch: 2,
                    active_root: root_b.clone(),
                    storage_root: Some(storage_b.clone()),
                    entry_script: "boot_b.hks".into(),
                    canvas_size: [1920, 1080],
                },
                ImportedFds::default(),
            ))
            .unwrap();
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::FrameReady {
                    generation: 1,
                    slot: 1,
                    width: 1920,
                    height: 1080,
                    logical_size: [1920, 1080],
                    render_scale: 1.0,
                    frame_seq: 3,
                    project_epoch: 2,
                    applied_request_id: 1,
                },
                ImportedFds::default(),
            ))
            .unwrap();
        app.update();

        assert_eq!(
            app.world()
                .resource::<EngineIpcHostState>()
                .current_project_root,
            root_b
        );
        assert_eq!(
            app.world().resource::<EditorDynamicAssetRoot>().current(),
            root_b
        );
        assert!(
            !app.world().resource::<RuntimeControlStatus>().switch_failed,
            "ProjectApplied must clear status.switch_failed"
        );
        assert_eq!(app.world().resource::<HirakuCanvas>().image, slot1_handle);
        let status_done = app.world().resource::<RuntimeControlStatus>();
        assert_eq!(status_done.project_epoch, 2);
        assert_eq!(status_done.presented_project_epoch, 2);
        assert_eq!(status_done.presented_frame_seq, 3);
        assert_eq!(
            *app.world().resource::<EnginePresentedFrameStatus>(),
            EnginePresentedFrameStatus {
                presented_project_epoch: 2,
                presented_frame_seq: 3,
                presented_request_id: 1,
                surface_generation: 1,
            }
        );

        drop(mock._child_stdin.take());
    }

    #[test]
    fn failed_switch_does_not_desynchronize_host_runner() {
        let root_a = std::env::temp_dir().join("hiraku-host-sync-a");
        let storage_a = root_a.join("temp");
        let root_b = std::env::temp_dir().join("hiraku-host-sync-b");
        let storage_b = root_b.join("temp");
        let root_c = std::env::temp_dir().join("hiraku-host-sync-c");

        let mut app = App::new();
        configure_host_app(&mut app, root_a.clone());
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .add_message::<RequestRedraw>();

        let mut cfg = EngineIpcHostConfig::new(root_a.clone(), Some(storage_a.clone()), true);
        cfg.auto_spawn = false;
        app.add_plugins(EngineIpcHostPlugin::with_config(cfg));

        let (slot0_handle, slot1_handle, slot2_handle) = {
            let mut images = app.world_mut().resource_mut::<Assets<Image>>();
            (
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
            )
        };
        let fallback_handle = app
            .world()
            .resource::<EngineIpcHostState>()
            .fallback_canvas_image
            .clone();

        let mut mock = {
            let mut host = app.world_mut().resource_mut::<EngineIpcHostState>();
            host.generations.insert(
                1,
                SurfaceGenerationEntry {
                    backend: SharedSurfaceBackend::MacOsIoSurface,
                    width: 1920,
                    height: 1080,
                    handles: [
                        slot0_handle.clone(),
                        slot1_handle.clone(),
                        slot2_handle.clone(),
                    ],
                    imported_ready: Arc::new(AtomicBool::new(true)),
                    import_error: Arc::new(OnceLock::new()),
                    import_failure_reported: false,
                },
            );
            attach_mock_runner_session(&mut host)
        };

        // 1. Dispatch SwitchProjectWithStorage to broken Project B (`target_epoch = 2`).
        app.world_mut().insert_resource(ViewportPlaybackState {
            paused: false,
            ..Default::default()
        });
        app.world_mut()
            .write_message(RuntimeControl::SwitchProjectWithStorage {
                root: root_b.clone(),
                storage_root: Some(storage_b.clone()),
            });
        app.update();
        let _ = drain_outbound(&mock.outbound_rx);

        // While `Switching` (`Pending`) to Project B (`expected_project_epoch = 2`), old Project A's
        // playback/input MUST ALREADY be quarantined!
        assert!(app.world().resource::<RuntimeControlStatus>().switch_pending);
        assert_eq!(
            app.world()
                .resource::<RuntimeControlStatus>()
                .expected_project_epoch,
            2
        );
        app.world_mut().write_message(HirakuPointerInput {
            pointer: HirakuPointerId::Pointer(1),
            phase: HirakuPointerPhase::Press,
            uv: Vec2::new(0.5, 0.5),
        });
        app.world_mut()
            .write_message(HirakuActionInput(HirakuAction::NextDialogue));
        app.world_mut().write_message(EngineStepFrameRequest);
        app.update();
        let pending_outbound = drain_outbound(&mock.outbound_rx);
        assert!(
            pending_outbound.is_empty(),
            "playback/pointer/action/step inputs must be quarantined while switch to B is pending: {pending_outbound:?}"
        );

        // Before Runner replies, Host MUST NOT detach `current_project_root` or `EditorDynamicAssetRoot` from `root_a`!
        assert_eq!(
            app.world()
                .resource::<EngineIpcHostState>()
                .current_project_root,
            root_a
        );
        assert_eq!(
            app.world().resource::<EditorDynamicAssetRoot>().current(),
            root_a
        );

        // 2. Runner fails to compile Project B and keeps running Project A (`active_project_epoch = 1`).
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::ProjectSwitchFailed {
                    request_id: 1,
                    failed_project_epoch: 2,
                    active_project_epoch: 1,
                    active_root: root_a.clone(),
                    active_storage_root: Some(storage_a.clone()),
                    error: "syntax error in boot_b.hks".into(),
                    diagnostics: vec![IpcRuntimeDiagnostic {
                        path: "boot_b.hks".into(),
                        span: Some([0, 6]),
                        line: Some(1),
                        column: Some(1),
                        message: "unexpected EOF".into(),
                    }],
                },
                ImportedFds::default(),
            ))
            .unwrap();
        app.update();

        {
            let host = app.world().resource::<EngineIpcHostState>();
            assert_eq!(host.current_project_root, root_a);
            assert_eq!(host.active_project_epoch, 1);
            assert_eq!(
                host.expected_project_epoch, 2,
                "failed switch to B must keep expected_project_epoch on B (2) so A (1) stays quarantined"
            );
        }
        assert_eq!(
            app.world().resource::<EditorDynamicAssetRoot>().current(),
            root_a
        );
        {
            let status = app.world().resource::<RuntimeControlStatus>();
            assert_eq!(status.project_epoch, 1);
            assert_eq!(status.expected_project_epoch, 2);
            assert_eq!(status.control_request_id, 1);
            assert_eq!(status.dispatched_control_request_id, 1);
            assert!(!status.switch_pending);
            assert!(status.switch_failed, "failed switch must set status.switch_failed = true");
            assert!(status.is_switch_quarantined());
            assert_eq!(status.restart, RestartState::Failed);
            assert_eq!(status.last_error.as_deref(), Some("syntax error in boot_b.hks"));
            assert_eq!(status.diagnostics.len(), 1);
            assert_eq!(status.diagnostics[0].path, "boot_b.hks");
        }

        // While `switch_failed` is true, Project A (`project_epoch = 1`) sends a `FrameReady`,
        // `StatusUpdate` (with A's `current_script`, `current_line`, and A's own diagnostics!),
        // `StageInspect`, and `StagePickResult`, AND Editor attempts pointer/scroll/action/step/stage-edit:
        // - A's `FrameReady` MUST be immediately ACKed (no double-buffer stall!) yet quarantined from `HirakuCanvas`!
        // - A's `StatusUpdate` MUST NOT leak `startup_a.hks`, line `3`, or A's diagnostics into B's `RuntimeControlStatus`!
        // - A's `StageInspect` MUST NOT populate B's `StageInspectSnapshot`!
        // - Editor playback/input MUST NOT forward `SetPaused(false)` or inputs to A!
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::FrameReady {
                    generation: 1,
                    slot: 0,
                    width: 1920,
                    height: 1080,
                    logical_size: [1920, 1080],
                    render_scale: 1.0,
                    frame_seq: 9,
                    project_epoch: 1,
                    applied_request_id: 0,
                },
                ImportedFds::default(),
            ))
            .unwrap();
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::StatusUpdate(IpcRuntimeStatus {
                    project_epoch: 1,
                    control_request_id: 0,
                    ready: true,
                    restart_state: IpcRestartState::Restarted,
                    current_script: Some("startup_a.hks".into()),
                    current_line: Some(3),
                    last_error: None,
                    diagnostics: vec![IpcRuntimeDiagnostic {
                        path: "startup_a.hks".into(),
                        span: None,
                        line: Some(3),
                        column: Some(1),
                        message: "project A diagnostic".into(),
                    }],
                    seek_active: false,
                    seek_outcome: None,
                    settling: false,
                    settle_wait_reason: None,
                    canvas_size: [1920, 1080],
                    render_size: [1920, 1080],
                    render_scale: 1.0,
                    paused: true,
                    pending_count: 0,
                }),
                ImportedFds::default(),
            ))
            .unwrap();
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::StageInspect(IpcStageInspectSnapshot {
                    revision: 42,
                    project_epoch: 1,
                    control_request_id: 0,
                    canvas_size: [1920, 1080],
                    stage_uv_rect: [0.0, 0.0, 1.0, 1.0],
                    camera_2d_inv_basis: [[1.0, 0.0], [0.0, 1.0]],
                    elements: Vec::new(),
                    camera_3d: None,
                    active_modal_ui: false,
                    has_interactive_screen: true,
                    has_editable_stage_elements: true,
                }),
                ImportedFds::default(),
            ))
            .unwrap();
        app.world_mut().write_message(HirakuPointerInput {
            pointer: HirakuPointerId::Pointer(2),
            phase: HirakuPointerPhase::Press,
            uv: Vec2::new(0.25, 0.25),
        });
        app.world_mut().write_message(HirakuScrollInput {
            pointer: HirakuPointerId::Pointer(0),
            unit: HirakuScrollUnit::Line,
            delta: Vec2::new(0.0, -1.0),
            uv: Vec2::new(0.5, 0.5),
        });
        app.world_mut()
            .write_message(HirakuActionInput(HirakuAction::NextDialogue));
        app.world_mut().write_message(EngineStepFrameRequest);
        app.world_mut().write_message(StageEditCommand::PickAt {
            request_id: 501,
            uv: [0.5, 0.5],
        });
        app.update();

        let blocked_msgs = drain_outbound(&mock.outbound_rx);
        assert_eq!(
            blocked_msgs,
            vec![HostToRunner::AckFrame {
                surface_generation: 1,
                slot: 0,
                frame_seq: 9,
            }],
            "failed-switch quarantine must ACK Project A's frame immediately while blocking SetPaused(false) and all Editor inputs: {blocked_msgs:?}"
        );
        assert_eq!(
            app.world().resource::<HirakuCanvas>().image,
            fallback_handle,
            "Project A's frame must NEVER be bound onto Project B's HirakuCanvas during failed-switch quarantine"
        );
        assert_eq!(
            app.world().resource::<StageInspectSnapshot>().revision,
            0,
            "Project A's StageInspectSnapshot must be quarantined from Project B"
        );
        {
            let status_guarded = app.world().resource::<RuntimeControlStatus>();
            assert!(status_guarded.switch_failed);
            assert_eq!(status_guarded.restart, RestartState::Failed);
            assert_eq!(
                status_guarded.current_script, None,
                "Project A's current_script must NEVER leak into Project B's RuntimeControlStatus"
            );
            assert_eq!(
                status_guarded.current_line, None,
                "Project A's current_line must NEVER leak into Project B's RuntimeControlStatus"
            );
            assert_eq!(status_guarded.diagnostics.len(), 1);
            assert_eq!(
                status_guarded.diagnostics[0].path, "boot_b.hks",
                "Project B's failed-switch diagnostics must NOT be overwritten by Project A's diagnostics"
            );
            assert_eq!(
                status_guarded.last_error.as_deref(),
                Some("syntax error in boot_b.hks")
            );
        }

        // 3. User fixes `boot_b.hks` and triggers `RestartSavedProject` (F5): Host MUST automatically
        // re-send `SwitchProjectWithStorage(root_b)` at `project_epoch = 3` so Runner switches to B!
        app.world_mut()
            .write_message(RuntimeControl::RestartSavedProject);
        app.update();

        let retry_msgs = drain_outbound(&mock.outbound_rx);
        assert_eq!(retry_msgs.len(), 2, "expected switch + restart retry, got {retry_msgs:?}");
        assert!(matches!(
            &retry_msgs[0],
            HostToRunner::RuntimeControl {
                request_id: 2,
                project_epoch: 3,
                command: IpcRuntimeControl::SwitchProjectWithStorage { root, storage_root: Some(st) },
            } if root == &root_b && st == &storage_b
        ));
        assert!(matches!(
            &retry_msgs[1],
            HostToRunner::RuntimeControl {
                request_id: 3,
                project_epoch: 3,
                command: IpcRuntimeControl::RestartSavedProject,
            }
        ));

        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::ProjectApplied {
                    request_id: 3,
                    project_epoch: 3,
                    active_root: root_b.clone(),
                    storage_root: Some(storage_b.clone()),
                    entry_script: "boot_b.hks".into(),
                    canvas_size: [1920, 1080],
                },
                ImportedFds::default(),
            ))
            .unwrap();
        app.update();
        assert_eq!(
            app.world()
                .resource::<EngineIpcHostState>()
                .current_project_root,
            root_b
        );
        assert_eq!(
            app.world()
                .resource::<EngineIpcHostState>()
                .active_project_epoch,
            3
        );
        assert_eq!(
            app.world().resource::<EditorDynamicAssetRoot>().current(),
            root_b
        );
        assert!(
            !app.world().resource::<RuntimeControlStatus>().switch_failed,
            "ProjectApplied must clear status.switch_failed"
        );

        // 4. IPC send failure during a switch attempt (closed outbound channel) must NOT advance
        // `current_project_root` or `active_project_epoch`, MUST advance `expected_project_epoch`
        // to quarantine old Project B from target Project C, and must surface `RestartState::Failed`.
        drop(mock.outbound_rx);
        app.world_mut()
            .write_message(RuntimeControl::SwitchProject(root_c));
        app.update();

        let host_after_drop = app.world().resource::<EngineIpcHostState>();
        assert_eq!(host_after_drop.current_project_root, root_b);
        assert_eq!(host_after_drop.active_project_epoch, 3);
        assert_eq!(host_after_drop.expected_project_epoch, 4);
        let status_after_drop = app.world().resource::<RuntimeControlStatus>();
        assert_eq!(status_after_drop.project_epoch, 3);
        assert_eq!(status_after_drop.expected_project_epoch, 4);
        assert!(status_after_drop.switch_failed);
        assert_eq!(status_after_drop.restart, RestartState::Failed);
        assert!(
            status_after_drop
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("disconnected")),
            "expected IPC send error in status.last_error, got {:?}",
            status_after_drop.last_error
        );

        drop(mock._child_stdin.take());
    }

    #[test]
    fn iosurface_import_failure_recovers() {
        let root = std::env::temp_dir().join("hiraku-host-surface-recover");
        let mut app = App::new();
        configure_host_app(&mut app, root.clone());
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .add_message::<RequestRedraw>();

        let mut cfg = EngineIpcHostConfig::new(root, None, true);
        cfg.auto_spawn = false;
        app.add_plugins(EngineIpcHostPlugin::with_config(cfg));

        let (
            gen1_s0,
            gen1_s1,
            gen1_s2,
            gen2_s0,
            gen2_s1,
            gen2_s2,
            gen3_s0,
            gen3_s1,
            gen3_s2,
        ) = {
            let mut images = app.world_mut().resource_mut::<Assets<Image>>();
            (
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
                images.add(make_placeholder_canvas_image()),
            )
        };
        let fallback_handle = app
            .world()
            .resource::<EngineIpcHostState>()
            .fallback_canvas_image
            .clone();

        let mut mock = {
            let mut host = app.world_mut().resource_mut::<EngineIpcHostState>();
            // Generation 1 (`MacOsIoSurface`) fails GPU import on the Host!
            host.generations.insert(
                1,
                SurfaceGenerationEntry {
                    backend: SharedSurfaceBackend::MacOsIoSurface,
                    width: 640,
                    height: 360,
                    handles: [gen1_s0, gen1_s1, gen1_s2],
                    imported_ready: Arc::new(AtomicBool::new(false)),
                    import_error: Arc::new(OnceLock::from(
                        "IOSurfaceLookup returned NULL".to_string(),
                    )),
                    import_failure_reported: false,
                },
            );
            attach_mock_runner_session(&mut host)
        };

        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::FrameReady {
                    generation: 1,
                    slot: 0,
                    width: 640,
                    height: 360,
                    logical_size: [640, 360],
                    render_scale: 1.0,
                    frame_seq: 1,
                    project_epoch: 1,
                    applied_request_id: 0,
                },
                ImportedFds::default(),
            ))
            .unwrap();
        app.update();

        // Host must immediately ACK the unpresentable slot AND notify Runner via `SurfaceImportFailed`!
        let recovery_msgs = drain_outbound(&mock.outbound_rx);
        assert!(
            recovery_msgs.contains(&HostToRunner::AckFrame {
                surface_generation: 1,
                slot: 0,
                frame_seq: 1,
            }),
            "failed-import FrameReady must be ACKed immediately: {recovery_msgs:?}"
        );
        assert!(
            recovery_msgs.contains(&HostToRunner::SurfaceImportFailed {
                generation: 1,
                reason: "IOSurfaceLookup returned NULL".into(),
            }),
            "Host must send SurfaceImportFailed to trigger ShmFallback recreation: {recovery_msgs:?}"
        );
        assert_eq!(app.world().resource::<HirakuCanvas>().image, fallback_handle);

        // Runner responds by allocating `generation = 2` on `SharedSurfaceBackend::ShmFallback`
        // and publishing `FrameReady { generation: 2, slot: 0, frame_seq: 2 }`.
        {
            let mut host = app.world_mut().resource_mut::<EngineIpcHostState>();
            host.generations.insert(
                2,
                SurfaceGenerationEntry {
                    backend: SharedSurfaceBackend::ShmFallback,
                    width: 640,
                    height: 360,
                    handles: [gen2_s0.clone(), gen2_s1, gen2_s2],
                    imported_ready: Arc::new(AtomicBool::new(true)),
                    import_error: Arc::new(OnceLock::new()),
                    import_failure_reported: false,
                },
            );
        }
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::FrameReady {
                    generation: 2,
                    slot: 0,
                    width: 640,
                    height: 360,
                    logical_size: [640, 360],
                    render_scale: 1.0,
                    frame_seq: 2,
                    project_epoch: 1,
                    applied_request_id: 0,
                },
                ImportedFds::default(),
            ))
            .unwrap();
        app.update();

        assert_eq!(
            app.world().resource::<HirakuCanvas>().image,
            gen2_s0,
            "Host must recover and display ShmFallback generation 2"
        );
        assert_eq!(
            app.world()
                .resource::<EngineIpcHostState>()
                .surface_import_failures,
            0,
            "successful fallback presentation must reset import failure counter"
        );
        assert_eq!(
            app.world()
                .resource::<EnginePresentedFrameStatus>()
                .surface_generation,
            2
        );

        // If `ShmFallback` itself fails to import, Host must NOT enter an unbounded retry loop
        // and must surface a clear error in `RuntimeControlStatus.last_error`.
        {
            let mut host = app.world_mut().resource_mut::<EngineIpcHostState>();
            host.generations.insert(
                3,
                SurfaceGenerationEntry {
                    backend: SharedSurfaceBackend::ShmFallback,
                    width: 640,
                    height: 360,
                    handles: [gen3_s0, gen3_s1, gen3_s2],
                    imported_ready: Arc::new(AtomicBool::new(false)),
                    import_error: Arc::new(OnceLock::from(
                        "shm segment mapping failed".to_string(),
                    )),
                    import_failure_reported: false,
                },
            );
        }
        app.update();

        let terminal_msgs = drain_outbound(&mock.outbound_rx);
        assert!(
            !terminal_msgs
                .iter()
                .any(|m| matches!(m, HostToRunner::SurfaceImportFailed { generation: 3, .. })),
            "failed ShmFallback must not trigger infinite SurfaceImportFailed retries: {terminal_msgs:?}"
        );
        assert!(
            app.world()
                .resource::<RuntimeControlStatus>()
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("shm segment mapping failed")),
            "terminal surface import failure must populate RuntimeControlStatus.last_error"
        );
        assert_eq!(
            app.world()
                .resource::<EngineIpcHostState>()
                .surface_import_status(),
            "failed"
        );

        // A subsequent Runner `StatusUpdate` with `last_error: None` must NOT erase the persistent
        // host-side surface error!
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::StatusUpdate(IpcRuntimeStatus {
                    project_epoch: 1,
                    control_request_id: 0,
                    ready: true,
                    restart_state: IpcRestartState::Idle,
                    current_script: Some("startup.hks".into()),
                    current_line: Some(1),
                    last_error: None,
                    diagnostics: Vec::new(),
                    seek_active: false,
                    seek_outcome: None,
                    settling: false,
                    settle_wait_reason: None,
                    canvas_size: [640, 360],
                    render_size: [640, 360],
                    render_scale: 1.0,
                    paused: true,
                    pending_count: 0,
                }),
                ImportedFds::default(),
            ))
            .unwrap();
        app.update();
        assert!(
            app.world()
                .resource::<RuntimeControlStatus>()
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("shm segment mapping failed")),
            "Runner StatusUpdate(last_error: None) must not overwrite persistent host surface error"
        );

        drop(mock._child_stdin.take());
    }

    #[test]
    fn host_syncs_blend_space_from_initial_project_and_across_project_applied_switches() {
        struct TempDirGuard(PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let tmp = TempDirGuard(std::env::temp_dir().join(format!(
            "hiraku-host-blend-space-switch-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        )));
        let proj_srgb = tmp.0.join("proj_srgb");
        let proj_linear = tmp.0.join("proj_linear");
        std::fs::create_dir_all(&proj_srgb).unwrap();
        std::fs::create_dir_all(&proj_linear).unwrap();
        std::fs::write(
            proj_srgb.join("settings.hson"),
            ".{ name: \"Srgb Project\", blendSpace: .srgb }\n",
        )
        .unwrap();
        std::fs::write(
            proj_linear.join("settings.hson"),
            ".{ name: \"Linear Project\" }\n",
        )
        .unwrap();

        let mut app = App::new();
        configure_host_app(&mut app, proj_srgb.clone());
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .add_message::<RequestRedraw>();

        let mut cfg = EngineIpcHostConfig::new(proj_srgb.clone(), None, true);
        cfg.auto_spawn = false;
        app.add_plugins(EngineIpcHostPlugin::with_config(cfg));

        // Frame 0: Host resource must initialize to `BlendSpace::Srgb` from `proj_srgb/settings.hson`.
        assert_eq!(*app.world().resource::<BlendSpace>(), BlendSpace::Srgb);

        let mut mock = {
            let mut host = app.world_mut().resource_mut::<EngineIpcHostState>();
            attach_mock_runner_session(&mut host)
        };

        // Switch to `proj_linear` (default omitted `blendSpace`) -> `ProjectApplied` updates Host `BlendSpace` to `Linear`.
        app.world_mut()
            .write_message(RuntimeControl::SwitchProject(proj_linear.clone()));
        app.update();
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::ProjectApplied {
                    request_id: 1,
                    project_epoch: 2,
                    active_root: proj_linear.clone(),
                    storage_root: None,
                    entry_script: "startup.hks".into(),
                    canvas_size: [1920, 1080],
                },
                ImportedFds::default(),
            ))
            .unwrap();
        app.update();
        assert_eq!(*app.world().resource::<BlendSpace>(), BlendSpace::Linear);

        // Switch back to `proj_srgb` -> `ProjectApplied` updates Host `BlendSpace` back to `Srgb`.
        app.world_mut()
            .write_message(RuntimeControl::SwitchProject(proj_srgb.clone()));
        app.update();
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::ProjectApplied {
                    request_id: 2,
                    project_epoch: 3,
                    active_root: proj_srgb,
                    storage_root: None,
                    entry_script: "startup.hks".into(),
                    canvas_size: [1920, 1080],
                },
                ImportedFds::default(),
            ))
            .unwrap();
        app.update();
        assert_eq!(*app.world().resource::<BlendSpace>(), BlendSpace::Srgb);

        drop(mock._child_stdin.take());
    }

    #[test]
    fn scaled_surface_preserves_logical_render_size_and_scale_including_pinned_restore() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<RuntimeControlStatus>()
            .init_resource::<EnginePresentedFrameStatus>()
            .init_resource::<EngineProcessState>()
            .init_resource::<StageInspectSnapshot>()
            .init_resource::<ViewportSeekFreezeState>()
            .add_message::<StagePickResult>()
            .add_message::<RuntimeExitRequested>()
            .add_message::<RequestRedraw>();

        let fallback = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(make_placeholder_canvas_image());
        let s0 = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(make_placeholder_canvas_image());
        let s1 = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(make_placeholder_canvas_image());
        let s2 = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(make_placeholder_canvas_image());

        app.insert_resource(HirakuCanvas::new(fallback.clone(), UVec2::new(1920, 1080)));
        let (_tx, rx) = crossbeam_channel::unbounded();
        let in_flight = Arc::new(AtomicUsize::new(0));
        let poller = HostGpuFencePoller::new(Arc::clone(&in_flight));
        let mut host = EngineIpcHostState::new(
            EngineIpcHostConfig::new(PathBuf::from("/tmp/r10_proj"), None, true),
            fallback,
            rx,
            in_flight,
            poller,
            Arc::new(OnceLock::new()),
            false,
        );
        let mock = attach_mock_runner_session(&mut host);
        host.generations.insert(
            1,
            SurfaceGenerationEntry {
                backend: SharedSurfaceBackend::ShmFallback,
                width: 3840,
                height: 2160,
                handles: [s0.clone(), s1.clone(), s2],
                imported_ready: Arc::new(AtomicBool::new(true)),
                import_error: Arc::new(OnceLock::new()),
                import_failure_reported: false,
            },
        );
        app.insert_resource(host);
        app.add_systems(
            Update,
            (poll_engine_process_and_ipc, apply_pending_presented_frame).chain(),
        );

        // Present 2.0x frame on slot 0 (physical 3840x2160, logical 1920x1080).
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::FrameReady {
                    generation: 1,
                    slot: 0,
                    width: 3840,
                    height: 2160,
                    logical_size: [1920, 1080],
                    render_scale: 2.0,
                    frame_seq: 1,
                    project_epoch: 1,
                    applied_request_id: 1,
                },
                ImportedFds::default(),
            ))
            .unwrap();
        app.update();

        let canvas = app.world().resource::<HirakuCanvas>();
        assert_eq!(canvas.image, s0);
        assert_eq!(canvas.logical_size(), UVec2::new(1920, 1080));
        assert_eq!(canvas.render_size(), UVec2::new(3840, 2160));
        assert!((canvas.render_scale() - 2.0).abs() < 1e-6);

        // Pin slot 0 during seek settle, present slot 1 (1.5x logical 1280x720 -> physical 1920x1080),
        // then trigger rapid re-seek restoring pinned slot 0 -> MUST restore slot 0's (logical, render, scale)!
        {
            let mut freeze = app.world_mut().resource_mut::<ViewportSeekFreezeState>();
            freeze.frozen_frame = Some(s0.clone());
            freeze.awaiting_seek_finish = false;
            freeze.unfreeze_countdown = 2;
        }
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::FrameReady {
                    generation: 1,
                    slot: 1,
                    width: 3840,
                    height: 2160,
                    logical_size: [1280, 720],
                    render_scale: 3.0,
                    frame_seq: 2,
                    project_epoch: 1,
                    applied_request_id: 2,
                },
                ImportedFds::default(),
            ))
            .unwrap();
        app.update();
        assert_eq!(app.world().resource::<HirakuCanvas>().image, s1);
        assert_eq!(
            app.world().resource::<HirakuCanvas>().logical_size(),
            UVec2::new(1280, 720)
        );

        // Rapid re-seek restores pinned slot 0!
        app.world_mut()
            .resource_mut::<ViewportSeekFreezeState>()
            .awaiting_seek_finish = true;
        app.update();
        let restored = app.world().resource::<HirakuCanvas>();
        assert_eq!(restored.image, s0);
        assert_eq!(restored.logical_size(), UVec2::new(1920, 1080));
        assert_eq!(restored.render_size(), UVec2::new(3840, 2160));
        assert!((restored.render_scale() - 2.0).abs() < 1e-6);

        // R10: StatusUpdate with identical physical dimensions (3840x2160) but different
        // logical/scale (1280x720 @ 3.0x) MUST NOT overwrite the displayed/pinned frame's
        // HirakuCanvas metadata!
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::StatusUpdate(hiraku_ipc::IpcRuntimeStatus {
                    ready: true,
                    project_epoch: 1,
                    control_request_id: 3,
                    canvas_size: [1280, 720],
                    render_size: [3840, 2160],
                    render_scale: 3.0,
                    ..Default::default()
                }),
                ImportedFds::default(),
            ))
            .unwrap();
        app.update();
        let after_status = app.world().resource::<HirakuCanvas>();
        assert_eq!(after_status.image, s0);
        assert_eq!(
            after_status.logical_size(),
            UVec2::new(1920, 1080),
            "StatusUpdate must not overwrite displayed/pinned logical_size even when render_size matches"
        );
        assert_eq!(after_status.render_size(), UVec2::new(3840, 2160));
        assert!((after_status.render_scale() - 2.0).abs() < 1e-6);

        // R10: ProjectApplied must not partially mutate canvas.size without a presented frame.
        mock.inbound_tx
            .send(IncomingIpcEvent::Message(
                RunnerToHost::ProjectApplied {
                    request_id: 4,
                    project_epoch: 1,
                    active_root: PathBuf::from("/tmp/r10_proj"),
                    storage_root: None,
                    entry_script: "startup.hks".into(),
                    canvas_size: [1280, 960],
                },
                ImportedFds::default(),
            ))
            .unwrap();
        app.update();
        let after_applied = app.world().resource::<HirakuCanvas>();
        assert_eq!(
            after_applied.logical_size(),
            UVec2::new(1920, 1080),
            "ProjectApplied must not split canvas.size from displayed render_size/render_scale"
        );
        assert_eq!(after_applied.render_size(), UVec2::new(3840, 2160));
        assert!((after_applied.render_scale() - 2.0).abs() < 1e-6);
    }
}
