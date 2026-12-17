//! Native multi-process embedded viewport host (`EngineIpcHostPlugin`).
//!
//! Spawns the Hiraku Engine in an isolated headless child process (`--engine-ipc ...`), imports
//! its double-buffered zero-copy shared GPU textures (`IOSurface` on macOS, DX12 shared handles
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
    Arc, Mutex, RwLock,
    atomic::{AtomicBool, Ordering},
    mpsc,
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
        Render, RenderApp, RenderSystems,
        render_asset::{RenderAssets, prepare_assets},
        render_resource::{
            Extent3d, Texture as BevyTexture, TextureDimension, TextureFormat,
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
    HirakuCanvas, RenderingSettings, RuntimeRedrawDeadline, SceneClock,
    input::{
        HirakuAction, HirakuActionInput, HirakuPointerId, HirakuPointerInput, HirakuPointerPhase,
        HirakuScrollInput, HirakuScrollUnit,
    },
    runtime_control::{
        RestartState, RuntimeControl, RuntimeControlStatus, RuntimeDiagnostic, RuntimeExitPolicy,
        RuntimeExitRequested,
    },
};
use hiraku_ipc::{
    HostToRunner, IPC_PROTOCOL_VERSION, ImportedFds, ImportedSharedSurface, IpcAction,
    IpcLogLevel, IpcPointerPhase, IpcRestartState, IpcRuntimeControl, IpcRuntimeDiagnostic,
    IpcRuntimeStatus, IpcScrollUnit, IpcServer, RunnerToHost, SharedPixelFormat,
    SharedSurfaceBackend, SharedSurfaceHandle, generate_auth_token, shared_texture_descriptor,
};

use crate::model::EditorProject;
use crate::ui::viewport::{ViewportPlaybackState, ViewportSeekFreezeState};

/// Maximum number of recent child `stderr` lines retained for crash diagnostics.
const MAX_STDERR_TAIL_LINES: usize = 48;

/// Graceful wait timeout before force-killing the runner child process on shutdown/restart.
const CHILD_SHUTDOWN_GRACE: Duration = Duration::from_millis(350);

/// Touch pointer namespace bit used to distinguish touch contacts from mouse pointers over IPC.
const TOUCH_POINTER_ID_BIT: u64 = 1u64 << 63;

/// Dynamic project asset root for the Editor host's own Bevy `AssetServer` (used by 3D glTF
/// character previews, video previews, and UASTC asset previews when switching projects from Hub).
#[derive(Resource, Clone)]
pub struct EditorDynamicAssetRoot {
    root: Arc<RwLock<PathBuf>>,
}

impl EditorDynamicAssetRoot {
    pub fn set(&self, root: PathBuf) {
        let mut guard = self.root.write().unwrap_or_else(|e| e.into_inner());
        *guard = root;
    }

    pub fn current(&self) -> PathBuf {
        self.root.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

struct EditorDirectoryAssetReader {
    root: Arc<RwLock<PathBuf>>,
}

impl EditorDirectoryAssetReader {
    fn full_path(&self, path: &Path) -> PathBuf {
        let root = self.root.read().unwrap_or_else(|e| e.into_inner());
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
    let shared_root = Arc::new(RwLock::new(initial_asset_root));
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

        let render_bridge = Arc::new(Mutex::new(HostRenderBridge::default()));

        app.insert_resource(HirakuCanvas {
            image: initial_canvas_image.clone(),
            size: UVec2::new(1920, 1080),
        })
        .init_resource::<RuntimeControlStatus>()
        .init_resource::<Time<SceneClock>>()
        .init_resource::<RuntimeRedrawDeadline>()
        .init_resource::<RuntimeExitPolicy>()
        .init_resource::<RenderingSettings>()
        .init_resource::<EngineProcessState>()
        .add_message::<RuntimeControl>()
        .add_message::<HirakuPointerInput>()
        .add_message::<HirakuScrollInput>()
        .add_message::<HirakuActionInput>()
        .add_message::<RuntimeExitRequested>()
        .add_message::<EngineRestartRequest>()
        .add_message::<EngineStepFrameRequest>()
        .insert_resource(EngineIpcHostState::new(
            self.config.clone(),
            initial_canvas_image,
            Arc::clone(&render_bridge),
        ))
        .add_systems(Startup, spawn_initial_engine_runner)
        .add_systems(
            Update,
            (
                sync_winit_event_loop_proxy,
                handle_engine_restart_requests,
                poll_engine_process_and_ipc,
                apply_pending_presented_frame,
                forward_host_inputs_and_controls,
            )
                .chain(),
        )
        .add_systems(Last, shutdown_engine_on_app_exit);

        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app
                .insert_resource(HostRenderBridgeResource(render_bridge))
                .init_resource::<RenderImportedSurfaces>()
                .add_systems(
                    Render,
                    import_and_sync_shared_surfaces
                        .in_set(RenderSystems::PrepareAssets)
                        .after(prepare_assets::<GpuImage>),
                );
        }
    }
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
    slots: [SharedSurfaceHandle; 2],
    fds: ImportedFds,
    slot_ids: [AssetId<Image>; 2],
    imported_ready: Arc<AtomicBool>,
    import_error: Arc<Mutex<Option<String>>>,
}

#[derive(Default)]
struct HostRenderBridge {
    pending_imports: Vec<PendingSurfaceImport>,
    pending_shm_syncs: Vec<(u64, u8)>,
    retired_generations: Vec<u64>,
}

#[derive(Resource)]
struct HostRenderBridgeResource(Arc<Mutex<HostRenderBridge>>);

#[derive(Resource, Default)]
struct RenderImportedSurfaces {
    generations: HashMap<u64, [ImportedSharedSurface; 2]>,
}

fn import_and_sync_shared_surfaces(
    bridge: Res<HostRenderBridgeResource>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    mut gpu_images: ResMut<RenderAssets<GpuImage>>,
    mut imported: ResMut<RenderImportedSurfaces>,
) {
    let (pending_imports, pending_shm_syncs, retired_generations) = {
        let Ok(mut guard) = bridge.0.lock() else {
            return;
        };
        (
            std::mem::take(&mut guard.pending_imports),
            std::mem::take(&mut guard.pending_shm_syncs),
            std::mem::take(&mut guard.retired_generations),
        )
    };

    for retired in retired_generations {
        imported.generations.remove(&retired);
    }

    for req in pending_imports {
        let device = render_device.wgpu_device();
        let slot0 = ImportedSharedSurface::open_with_imported_fds(
            device,
            req.width,
            req.height,
            req.format,
            &req.slots[0],
            &req.fds,
        );
        let slot1 = ImportedSharedSurface::open_with_imported_fds(
            device,
            req.width,
            req.height,
            req.format,
            &req.slots[1],
            &req.fds,
        );

        match (slot0, slot1) {
            (Ok(s0), Ok(s1)) => {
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

                for (slot_id, surface) in [(req.slot_ids[0], &s0), (req.slot_ids[1], &s1)] {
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

                imported.generations.insert(req.generation, [s0, s1]);
                req.imported_ready.store(true, Ordering::Release);
            }
            (Err(err), _) | (_, Err(err)) => {
                let msg = format!(
                    "Failed to import shared GPU surface generation {}: {err}",
                    req.generation
                );
                bevy::log::error!("{msg}");
                if let Ok(mut err_slot) = req.import_error.lock() {
                    *err_slot = Some(msg);
                }
            }
        }
    }

    for (generation, slot) in pending_shm_syncs {
        let Some(pair) = imported.generations.get(&generation) else {
            continue;
        };
        let Some(surface) = pair.get(slot as usize) else {
            continue;
        };
        if !surface.backend().is_zero_copy()
            && let Err(err) = surface.sync_from_shared_memory(&render_queue)
        {
            bevy::log::warn!(
                "SHM shared surface upload failed (gen={generation}, slot={slot}): {err}"
            );
        }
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

type WinitWaker = Arc<Mutex<Option<bevy::winit::EventLoopProxy<WinitUserEvent>>>>;

fn poke_winit_loop(waker: &WinitWaker) {
    if let Ok(guard) = waker.lock()
        && let Some(proxy) = guard.as_ref()
    {
        let _ = proxy.send_event(WinitUserEvent::WakeUp);
    }
}

struct ActiveRunnerSession {
    child: Child,
    outbound_tx: Option<mpsc::Sender<HostToRunner>>,
    inbound_rx: mpsc::Receiver<IncomingIpcEvent>,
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

        let (outbound_tx, outbound_rx) = mpsc::channel::<HostToRunner>();
        let (inbound_tx, inbound_rx) = mpsc::channel::<IncomingIpcEvent>();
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
            outbound_tx: Some(outbound_tx),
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

    fn send(&self, msg: HostToRunner) {
        if let Some(tx) = &self.outbound_tx {
            let _ = tx.send(msg);
        }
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
            if let Some(tx) = self.outbound_tx.take() {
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
    outbound_rx: mpsc::Receiver<HostToRunner>,
    inbound_tx: mpsc::Sender<IncomingIpcEvent>,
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
    let writer_thread = std::thread::Builder::new()
        .name("hiraku-ipc-host-tx".into())
        .spawn(move || {
            while let Ok(msg) = outbound_rx.recv() {
                let is_shutdown = matches!(msg, HostToRunner::Shutdown);
                if writer_conn.send_message(&msg).is_err() {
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
    handles: [Handle<Image>; 2],
    imported_ready: Arc<AtomicBool>,
    import_error: Arc<Mutex<Option<String>>>,
}

#[derive(Clone, Copy, Debug)]
struct PendingFrame {
    generation: u64,
    slot: u8,
    width: u32,
    height: u32,
    #[allow(dead_code)]
    frame_seq: u64,
}

#[derive(Resource)]
struct EngineIpcHostState {
    config: EngineIpcHostConfig,
    current_project_root: PathBuf,
    current_storage_dir: Option<PathBuf>,
    fallback_canvas_image: Handle<Image>,
    render_bridge: Arc<Mutex<HostRenderBridge>>,
    waker: WinitWaker,
    session: Mutex<Option<ActiveRunnerSession>>,
    generations: HashMap<u64, SurfaceGenerationEntry>,
    displayed_slot: Option<(u64, u8)>,
    pinned_freeze_slot: Option<(u64, u8)>,
    pending_frame: Option<PendingFrame>,
    last_sent_paused: bool,
    last_runner_error: Option<String>,
}

impl EngineIpcHostState {
    fn new(
        config: EngineIpcHostConfig,
        fallback_canvas_image: Handle<Image>,
        render_bridge: Arc<Mutex<HostRenderBridge>>,
    ) -> Self {
        let current_project_root = config.project_root.clone();
        let current_storage_dir = config.storage_dir.clone();
        let initial_paused = config.initial_paused;
        Self {
            config,
            current_project_root,
            current_storage_dir,
            fallback_canvas_image,
            render_bridge,
            waker: Arc::new(Mutex::new(None)),
            session: Mutex::new(None),
            generations: HashMap::new(),
            displayed_slot: None,
            pinned_freeze_slot: None,
            pending_frame: None,
            last_sent_paused: initial_paused,
            last_runner_error: None,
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
        self.displayed_slot = None;
        self.pinned_freeze_slot = None;
        self.pending_frame = None;
        if !retired.is_empty()
            && let Ok(mut bridge) = self.render_bridge.lock()
        {
            bridge.pending_imports.clear();
            bridge.pending_shm_syncs.clear();
            bridge.retired_generations.extend(retired);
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
        self.last_runner_error = None;
        self.last_sent_paused = start_paused;
        canvas.image = self.fallback_canvas_image.clone();

        *process_state = EngineProcessState::Starting;
        status.ready = false;
        status.restart = RestartState::Idle;
        status.seeking = false;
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
                if let Ok(mut guard) = self.session.lock() {
                    *guard = Some(session);
                }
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
        if let Ok(mut guard) = self.session.lock()
            && let Some(mut session) = guard.take()
        {
            session.shutdown_and_reap();
        }
    }

    fn send(&self, msg: HostToRunner) {
        if let Ok(guard) = self.session.lock()
            && let Some(session) = guard.as_ref()
        {
            session.send(msg);
        }
    }
}

impl Drop for EngineIpcHostState {
    fn drop(&mut self) {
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
    if let Ok(mut guard) = host.waker.lock() {
        *guard = Some((**proxy).clone());
        *synced = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_engine_restart_requests(
    mut restarts: MessageReader<EngineRestartRequest>,
    mut host: ResMut<EngineIpcHostState>,
    mut process_state: ResMut<EngineProcessState>,
    mut status: ResMut<RuntimeControlStatus>,
    mut canvas: ResMut<HirakuCanvas>,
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
    host.spawn_runner(start_paused, &mut process_state, &mut status, &mut canvas);
    redraw.write(RequestRedraw);
}

#[allow(clippy::too_many_arguments)]
fn poll_engine_process_and_ipc(
    mut host: ResMut<EngineIpcHostState>,
    mut process_state: ResMut<EngineProcessState>,
    mut status: ResMut<RuntimeControlStatus>,
    mut images: ResMut<Assets<Image>>,
    mut exit_requests: MessageWriter<RuntimeExitRequested>,
    mut project: Option<ResMut<EditorProject>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let mut drained_events: Vec<IncomingIpcEvent> = Vec::new();
    let mut crash_report: Option<(Option<i32>, String, Vec<String>)> = None;

    if let Ok(mut guard) = host.session.lock()
        && let Some(session) = guard.as_mut()
    {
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
                        host.last_runner_error.as_deref(),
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
                            host.last_runner_error.as_deref(),
                            Some(&reason),
                            &tail,
                            None,
                        );
                        crash_report = Some((None, msg, tail));
                    }
                }
                Err(err) => {
                    let tail = session.stderr_lines();
                    crash_report = Some((None, format!("Engine process wait error: {err}"), tail));
                }
            }
        }
    }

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
                redraw.write(RequestRedraw);
            }
            RunnerToHost::SurfaceSet {
                generation,
                width,
                height,
                format,
                slots,
            } => {
                let backend = slots[0].backend();
                let h0 = images.add(make_imported_slot_placeholder(width, height, format));
                let h1 = images.add(make_imported_slot_placeholder(width, height, format));
                let slot_ids = [h0.id(), h1.id()];
                let imported_ready = Arc::new(AtomicBool::new(false));
                let import_error = Arc::new(Mutex::new(None));

                host.generations.insert(
                    generation,
                    SurfaceGenerationEntry {
                        backend,
                        handles: [h0, h1],
                        imported_ready: Arc::clone(&imported_ready),
                        import_error: Arc::clone(&import_error),
                    },
                );

                if let Ok(mut bridge) = host.render_bridge.lock() {
                    bridge.pending_imports.push(PendingSurfaceImport {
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
                frame_seq,
            } => {
                if slot >= 2 {
                    bevy::log::warn!("Ignoring FrameReady with invalid slot index {slot}");
                    continue;
                }
                if let Some(gen_entry) = host.generations.get(&generation)
                    && !gen_entry.backend.is_zero_copy()
                    && let Ok(mut bridge) = host.render_bridge.lock()
                {
                    bridge.pending_shm_syncs.push((generation, slot));
                }
                host.pending_frame = Some(PendingFrame {
                    generation,
                    slot,
                    width,
                    height,
                    frame_seq,
                });
                redraw.write(RequestRedraw);
            }
            RunnerToHost::StatusUpdate(ipc_status) => {
                if ipc_status_differs(&status, &ipc_status) {
                    apply_ipc_status_update(&mut status, ipc_status);
                    redraw.write(RequestRedraw);
                }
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
                exit_requests.write(RuntimeExitRequested);
                redraw.write(RequestRedraw);
            }
            RunnerToHost::Error(err_msg) => {
                bevy::log::error!("Engine runner reported error: {err_msg}");
                host.last_runner_error = Some(err_msg.clone());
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
        status.last_error = Some(message.clone());
        if let Some(proj) = project.as_deref_mut() {
            proj.log_error(format!("Engine process crashed: {message}"));
        }
        redraw.write(RequestRedraw);
    }
}

fn apply_pending_presented_frame(
    mut host: ResMut<EngineIpcHostState>,
    mut canvas: ResMut<HirakuCanvas>,
    freeze: Option<Res<ViewportSeekFreezeState>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let is_frozen = freeze.as_deref().is_some_and(ViewportSeekFreezeState::is_frozen);

    if is_frozen {
        if host.pinned_freeze_slot.is_none() {
            host.pinned_freeze_slot = host.displayed_slot;
        }
    } else if let Some((pinned_gen, pinned_slot)) = host.pinned_freeze_slot.take()
        && host.displayed_slot != Some((pinned_gen, pinned_slot))
    {
        host.send(HostToRunner::AckFrame {
            surface_generation: pinned_gen,
            slot: pinned_slot,
        });
    }

    let Some(frame) = host.pending_frame else {
        return;
    };

    let Some(entry) = host.generations.get(&frame.generation) else {
        host.pending_frame = None;
        return;
    };

    if !entry.imported_ready.load(Ordering::Acquire) {
        let import_failed = entry.import_error.lock().is_ok_and(|g| g.is_some());
        if import_failed {
            host.pending_frame = None;
            return;
        }
        // RenderApp has not run `PrepareAssets` for this generation yet; retry next frame.
        redraw.write(RequestRedraw);
        return;
    }

    let new_handle = entry.handles[frame.slot as usize].clone();
    host.pending_frame = None;

    let prev_displayed = host.displayed_slot;
    host.displayed_slot = Some((frame.generation, frame.slot));

    canvas.image = new_handle;
    canvas.size = UVec2::new(frame.width.max(1), frame.height.max(1));

    // Acknowledge the previously displayed slot so the runner can safely reuse it — unless it is
    // currently pinned on screen by `ViewportSeekFreezeState`.
    let pinned = host.pinned_freeze_slot;
    if let Some((prev_gen, prev_slot)) = prev_displayed {
        let should_ack = pinned != Some((prev_gen, prev_slot));
        if should_ack {
            host.send(HostToRunner::AckFrame {
                surface_generation: prev_gen,
                slot: prev_slot,
            });
        }
    }

    // Retire superseded surface generations that are no longer displayed or pinned.
    let current_gen = frame.generation;
    let pinned_gen = host.pinned_freeze_slot.map(|(g, _)| g);
    let retired: Vec<u64> = host
        .generations
        .keys()
        .copied()
        .filter(|&g| g < current_gen && pinned_gen != Some(g))
        .collect();
    if !retired.is_empty() {
        for g in &retired {
            host.generations.remove(g);
        }
        if let Ok(mut bridge) = host.render_bridge.lock() {
            bridge.retired_generations.extend(retired);
        }
    }

    redraw.write(RequestRedraw);
}

#[allow(clippy::too_many_arguments)]
fn forward_host_inputs_and_controls(
    mut host: ResMut<EngineIpcHostState>,
    dynamic_assets: Option<Res<EditorDynamicAssetRoot>>,
    playback: Option<Res<ViewportPlaybackState>>,
    mut clock: Option<ResMut<Time<SceneClock>>>,
    mut controls: MessageReader<RuntimeControl>,
    mut pointers: MessageReader<HirakuPointerInput>,
    mut scrolls: MessageReader<HirakuScrollInput>,
    mut actions: MessageReader<HirakuActionInput>,
    mut steps: MessageReader<EngineStepFrameRequest>,
) {
    if let Some(playback) = playback.as_deref() {
        if let Some(clock) = clock.as_deref_mut() {
            clock.context_mut().paused = playback.paused;
        }
        if playback.paused != host.last_sent_paused {
            host.last_sent_paused = playback.paused;
            host.send(HostToRunner::SetPaused(playback.paused));
        }
    }

    for _ in steps.read() {
        host.send(HostToRunner::StepFrame);
    }

    for ctrl in controls.read() {
        let ipc_ctrl = match ctrl.clone() {
            RuntimeControl::RestartSavedProject => IpcRuntimeControl::RestartSavedProject,
            RuntimeControl::SwitchProject(root) => {
                host.current_project_root = root.clone();
                host.current_storage_dir = None;
                if let Some(dyn_root) = dynamic_assets.as_deref() {
                    dyn_root.set(root.clone());
                }
                IpcRuntimeControl::SwitchProjectWithStorage {
                    root,
                    storage_root: None,
                }
            }
            RuntimeControl::SwitchProjectWithStorage { root, storage_root } => {
                host.current_project_root = root.clone();
                host.current_storage_dir = storage_root.clone();
                if let Some(dyn_root) = dynamic_assets.as_deref() {
                    dyn_root.set(root.clone());
                }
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
                entry_script,
                target_line,
            },
        };
        host.send(HostToRunner::RuntimeControl(ipc_ctrl));
    }

    for pointer in pointers.read() {
        let id = match pointer.pointer {
            HirakuPointerId::Pointer(id) => id & !TOUCH_POINTER_ID_BIT,
            HirakuPointerId::Touch(id) => id | TOUCH_POINTER_ID_BIT,
        };
        let phase = match pointer.phase {
            HirakuPointerPhase::Move => IpcPointerPhase::Move,
            HirakuPointerPhase::Press => IpcPointerPhase::Press,
            HirakuPointerPhase::Release => IpcPointerPhase::Release,
            HirakuPointerPhase::Cancel => IpcPointerPhase::Cancel,
        };
        host.send(HostToRunner::PointerInput {
            id,
            phase,
            normalized: [pointer.uv.x, pointer.uv.y],
        });
    }

    for scroll in scrolls.read() {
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

fn convert_ipc_restart_state(state: IpcRestartState) -> RestartState {
    match state {
        IpcRestartState::Idle => RestartState::Idle,
        IpcRestartState::Compiling => RestartState::Compiling,
        IpcRestartState::Applying => RestartState::Applying,
        IpcRestartState::Restarted => RestartState::Restarted,
        IpcRestartState::Failed => RestartState::Failed,
    }
}

fn ipc_status_differs(status: &RuntimeControlStatus, ipc: &IpcRuntimeStatus) -> bool {
    let restart = convert_ipc_restart_state(ipc.restart_state);
    status.ready != ipc.ready
        || status.restart != restart
        || status.current_script != ipc.current_script
        || status.current_line != ipc.current_line
        || status.seeking != ipc.seek_active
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
    status.ready = ipc.ready;
    status.restart = convert_ipc_restart_state(ipc.restart_state);
    status.current_script = ipc.current_script;
    status.current_line = ipc.current_line;
    status.seeking = ipc.seek_active;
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
            canvas_size: [1920, 1080],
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
}
