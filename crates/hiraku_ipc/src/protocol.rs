//! Serializable Editor <-> Engine IPC protocol messages.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Wire protocol version verified during the initial [`HostToRunner::Hello`] handshake.
pub const IPC_PROTOCOL_VERSION: u32 = 5;

/// Number of shared GPU surface slots per [`RunnerToHost::SurfaceSet`] generation (triple-buffered).
pub const SHARED_SURFACE_SLOTS: usize = 3;

/// Messages sent from the Editor host process to the headless Engine runner process.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum HostToRunner {
    /// Initial handshake authenticating the runner and verifying protocol compatibility.
    Hello {
        protocol_version: u32,
        token: String,
    },
    /// Lifecycle / script control command forwarded to `hiraku_engine::runtime_control::RuntimeControl`.
    RuntimeControl {
        request_id: u64,
        project_epoch: u64,
        command: IpcRuntimeControl,
    },
    /// Viewport gizmo picking, non-destructive transform override, or 3D edit overlay flag update.
    StageEdit {
        project_epoch: u64,
        command: IpcStageEditCommand,
    },
    /// Pause or resume the engine simulation clock.
    SetPaused(bool),
    /// Advance a single frame while paused, then pause again.
    StepFrame,
    /// Normalized `[0, 1]` viewport pointer event.
    PointerInput {
        id: u64,
        phase: IpcPointerPhase,
        normalized: [f32; 2],
    },
    /// Scroll wheel input at a normalized `[0, 1]` viewport position.
    ScrollInput {
        unit: IpcScrollUnit,
        delta: [f32; 2],
        normalized: [f32; 2],
    },
    /// High-level visual novel input action.
    ActionInput(IpcAction),
    /// Releases the exact slot lease announced by [`RunnerToHost::FrameReady`].
    AckFrame {
        surface_generation: u64,
        slot: u8,
        frame_seq: u64,
    },
    /// Notifies the runner that importing `generation` failed on the host GPU, requesting bounded
    /// recreation / fallback to [`SharedSurfaceBackend::ShmFallback`].
    SurfaceImportFailed {
        generation: u64,
        reason: String,
    },
    /// Requests graceful runner termination.
    Shutdown,
}

/// Serializable counterpart to `hiraku_engine::runtime_control::RuntimeControl`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IpcRuntimeControl {
    /// Re-read saved settings, catalogs, and startup script on disk; clears any active overlay.
    RestartSavedProject,
    /// Switch project root on disk and optionally redirect persistent storage (`saves/`, `config/`).
    SwitchProjectWithStorage {
        root: PathBuf,
        storage_root: Option<PathBuf>,
    },
    /// Reload saved catalogs and launch directly into a project-relative `.hks` script.
    PlayScript { path: String },
    /// Launch a project-relative `.hks` script and fast-forward to 1-based `line`.
    PlayScriptAtLine { path: String, line: usize },
    /// Apply an in-memory / path-redirected VFS overlay and restart (optionally seeking to `target_line`).
    RestartWithOverlay {
        overlay_files: BTreeMap<String, Vec<u8>>,
        overlay_redirects: BTreeMap<String, PathBuf>,
        #[serde(default)]
        overlay_deleted: BTreeSet<String>,
        entry_script: Option<String>,
        target_line: Option<usize>,
    },
}

/// Pointer lifecycle phase matching `hiraku_engine::input::HirakuPointerPhase`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IpcPointerPhase {
    Move,
    Press,
    Release,
    Cancel,
    Reproject,
}

/// Scroll delta unit matching `hiraku_engine::input::HirakuScrollUnit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IpcScrollUnit {
    Line,
    Pixel,
}

/// High-level story input actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IpcAction {
    NextDialogue,
    Back,
    Choice(usize),
    FastForwardHeld(bool),
}

/// Messages sent from the headless Engine runner process to the Editor host process.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum RunnerToHost {
    /// Runner completed startup and IPC authentication.
    Ready {
        pid: u32,
        backend: SharedSurfaceBackend,
    },
    /// Confirms that a project switch committed VFS, storage, catalogs, and startup script on the runner.
    ProjectApplied {
        request_id: u64,
        project_epoch: u64,
        active_root: PathBuf,
        storage_root: Option<PathBuf>,
        entry_script: String,
        canvas_size: [u32; 2],
    },
    /// Reports that a project switch failed during compilation/loading, leaving the runner on
    /// `active_project_epoch` and `active_root`.
    ProjectSwitchFailed {
        request_id: u64,
        failed_project_epoch: u64,
        active_project_epoch: u64,
        active_root: PathBuf,
        active_storage_root: Option<PathBuf>,
        error: String,
        diagnostics: Vec<IpcRuntimeDiagnostic>,
    },
    /// Announces a newly allocated triple-buffered shared GPU surface set.
    ///
    /// On Linux with [`SharedSurfaceBackend::LinuxVulkanExternalFd`], the three external memory
    /// file descriptors are attached to this message via Unix `SCM_RIGHTS` in slot index order.
    SurfaceSet {
        generation: u64,
        width: u32,
        height: u32,
        #[serde(default)]
        logical_size: [u32; 2],
        #[serde(default)]
        render_scale: f32,
        format: SharedPixelFormat,
        slots: [SharedSurfaceHandle; SHARED_SURFACE_SLOTS],
    },
    /// Signals that `slot` (`0..SHARED_SURFACE_SLOTS`) of `generation` contains a completed frame.
    FrameReady {
        generation: u64,
        slot: u8,
        width: u32,
        height: u32,
        #[serde(default)]
        logical_size: [u32; 2],
        #[serde(default)]
        render_scale: f32,
        frame_seq: u64,
        #[serde(default)]
        project_epoch: u64,
        #[serde(default)]
        applied_request_id: u64,
    },
    /// Runtime control, script cursor, canvas size, and pause state snapshot.
    StatusUpdate(IpcRuntimeStatus),
    /// Live stage scene inspection snapshot for Viewport Gizmo overlays.
    StageInspect(IpcStageInspectSnapshot),
    /// Response to an [`IpcStageEditCommand::PickAt`] viewport hit-test query.
    StagePickResult(IpcStagePickResult),
    /// Structured log line emitted by the runner process.
    LogLine {
        level: IpcLogLevel,
        target: String,
        message: String,
    },
    /// Engine script or UI requested application exit (`RuntimeExitRequested`).
    ExitRequested,
    /// Fatal or recoverable runner error (including panic hook notifications).
    Error(String),
}

/// Serializable counterpart to `hiraku_engine::stage_inspect::StageInspectTarget`.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum IpcStageInspectTarget {
    #[default]
    Background,
    Character { id: String },
    Picture { id: String },
    StageAnchor { id: String },
    StageCamera,
}

/// Serializable counterpart to `hiraku_engine::stage_inspect::StageProvenance`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcStageProvenance {
    pub script_path: String,
    pub line: usize,
    pub span: Option<[usize; 2]>,
    pub in_helper_call: bool,
}

/// Serializable counterpart to `hiraku_engine::stage_inspect::StageInspectElement`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct IpcStageInspectElement {
    pub target: IpcStageInspectTarget,
    pub label: String,
    pub z_order: f32,
    pub is_3d: bool,
    pub visible: bool,
    pub has_override: bool,
    pub position_norm: [f32; 2],
    pub stage_pos_px: [f32; 2],
    pub stage_rel_pct: [f32; 2],
    pub offset_px: [f32; 2],
    pub pivot_uv: [f32; 2],
    pub bounds_uv: [f32; 4],
    pub unrotated_bounds_uv: [f32; 4],
    pub quad_corners_uv: [[f32; 2]; 4],
    pub size_px: [f32; 2],
    pub scale: f32,
    pub rotation_deg: f32,
    pub world_pos: [f32; 3],
    pub world_rot_quat: [f32; 4],
    pub world_scale: [f32; 3],
    pub provenance: Option<IpcStageProvenance>,
    #[serde(default)]
    pub stage_asset_path: Option<String>,
    #[serde(default)]
    pub camera_id: Option<String>,
    #[serde(default)]
    pub gizmo_pivot_3d: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drag_2d_inv_basis: Option<[[f32; 2]; 2]>,
}

/// Serializable counterpart to `hiraku_engine::stage_inspect::StageCamera3dSnapshot`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct IpcStageCamera3dSnapshot {
    pub view_proj: [f32; 16],
    pub camera_pos: [f32; 3],
    pub fov_deg: f32,
}

fn default_stage_uv_rect() -> [f32; 4] {
    [0.0, 0.0, 1.0, 1.0]
}

fn default_camera_2d_inv_basis() -> [[f32; 2]; 2] {
    [[1.0, 0.0], [0.0, 1.0]]
}

/// Serializable counterpart to `hiraku_engine::stage_inspect::StageInspectSnapshot`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IpcStageInspectSnapshot {
    pub revision: u64,
    #[serde(default)]
    pub project_epoch: u64,
    #[serde(default)]
    pub control_request_id: u64,
    pub canvas_size: [u32; 2],
    #[serde(default = "default_stage_uv_rect")]
    pub stage_uv_rect: [f32; 4],
    #[serde(default = "default_camera_2d_inv_basis")]
    pub camera_2d_inv_basis: [[f32; 2]; 2],
    pub elements: Vec<IpcStageInspectElement>,
    pub camera_3d: Option<IpcStageCamera3dSnapshot>,
    #[serde(default)]
    pub active_modal_ui: bool,
    #[serde(default)]
    pub has_interactive_screen: bool,
    #[serde(default)]
    pub has_editable_stage_elements: bool,
}

impl Default for IpcStageInspectSnapshot {
    fn default() -> Self {
        Self {
            revision: 0,
            project_epoch: 0,
            control_request_id: 0,
            canvas_size: [0, 0],
            stage_uv_rect: default_stage_uv_rect(),
            camera_2d_inv_basis: default_camera_2d_inv_basis(),
            elements: Vec::new(),
            camera_3d: None,
            active_modal_ui: false,
            has_interactive_screen: false,
            has_editable_stage_elements: false,
        }
    }
}

/// Serializable counterpart to `hiraku_engine::stage_inspect::StageEditCommand`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum IpcStageEditCommand {
    PickAt {
        request_id: u64,
        uv: [f32; 2],
    },
    SetTransform2dOverride {
        target: IpcStageInspectTarget,
        position_norm: Option<[f32; 2]>,
        offset_px: Option<[f32; 2]>,
        scale: Option<f32>,
        rotation_deg: Option<f32>,
    },
    SetTransform3dOverride {
        target: IpcStageInspectTarget,
        world_pos: Option<[f32; 3]>,
        world_rot_quat: Option<[f32; 4]>,
        world_scale: Option<[f32; 3]>,
    },
    ClearTransformOverride {
        target: Option<IpcStageInspectTarget>,
    },
    SetEditOverlayFlags {
        show_3d_grid: bool,
        show_3d_anchors: bool,
    },
}

/// Serializable counterpart to `hiraku_engine::stage_inspect::StagePickResult`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcStagePickResult {
    pub request_id: u64,
    #[serde(default)]
    pub project_epoch: u64,
    #[serde(default)]
    pub control_request_id: u64,
    pub hit: Option<IpcStageInspectTarget>,
}

/// Mirror of `hiraku_engine::runtime_control::RestartState`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IpcRestartState {
    #[default]
    Idle,
    Compiling,
    Applying,
    Restarted,
    Failed,
}

/// Mirror of `hiraku_engine::runtime_control::SeekOutcome`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IpcSeekOutcome {
    Arrived,
    BlockedByChoice,
    BlockedByModal,
    Unreachable,
    TimedOut,
    Failed,
}

/// Structured compile/reload diagnostic mirroring `hiraku_engine::runtime_control::RuntimeDiagnostic`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcRuntimeDiagnostic {
    pub path: String,
    pub span: Option<[usize; 2]>,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub message: String,
}

/// Mirror of `hiraku_engine::runtime_control::RuntimeControlStatus` plus viewport metadata.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct IpcRuntimeStatus {
    #[serde(default)]
    pub project_epoch: u64,
    #[serde(default)]
    pub control_request_id: u64,
    #[serde(default)]
    pub ready: bool,
    pub restart_state: IpcRestartState,
    pub current_script: Option<String>,
    pub current_line: Option<usize>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub diagnostics: Vec<IpcRuntimeDiagnostic>,
    pub seek_active: bool,
    #[serde(default)]
    pub seek_outcome: Option<IpcSeekOutcome>,
    #[serde(default)]
    pub settling: bool,
    #[serde(default)]
    pub settle_wait_reason: Option<String>,
    pub canvas_size: [u32; 2],
    #[serde(default)]
    pub render_size: [u32; 2],
    #[serde(default)]
    pub render_scale: f32,
    pub paused: bool,
    pub pending_count: usize,
}

/// Log severity level for [`RunnerToHost::LogLine`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IpcLogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

/// Active cross-process shared GPU surface transport backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SharedSurfaceBackend {
    /// macOS zero-copy `IOSurface` + Metal texture sharing.
    MacOsIoSurface,
    /// Windows zero-copy Direct3D 12 named NT shared handle.
    WindowsDx12SharedHandle,
    /// Linux zero-copy Vulkan `VK_KHR_external_memory_fd` + Unix `SCM_RIGHTS`.
    LinuxVulkanExternalFd,
    /// Cross-platform shared-memory file fallback (for software/noop adapters).
    ShmFallback,
}

impl SharedSurfaceBackend {
    /// Short human-readable label for UI status badges.
    pub const fn display_label(self) -> &'static str {
        match self {
            Self::MacOsIoSurface => "IOSurface",
            Self::WindowsDx12SharedHandle => "DXGI",
            Self::LinuxVulkanExternalFd => "Vulkan",
            Self::ShmFallback => "SHM",
        }
    }

    /// Returns `true` when frames stay entirely on the GPU without CPU readback.
    pub const fn is_zero_copy(self) -> bool {
        !matches!(self, Self::ShmFallback)
    }
}

/// Pixel format shared between Engine runner and Editor host.
///
/// Underlying GPU textures are allocated as [`wgpu::TextureFormat::Rgba8Unorm`] with
/// [`wgpu::TextureFormat::Rgba8UnormSrgb`] in `view_formats`, matching `HirakuCanvas` 1:1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SharedPixelFormat {
    #[default]
    Rgba8UnormSrgb,
}

impl SharedPixelFormat {
    /// Underlying `wgpu::TextureFormat` used for storage and raw blit copies.
    pub const fn texture_format(self) -> wgpu::TextureFormat {
        match self {
            Self::Rgba8UnormSrgb => wgpu::TextureFormat::Rgba8Unorm,
        }
    }

    /// sRGB view format used when sampling or rendering to the shared texture.
    pub const fn view_format(self) -> wgpu::TextureFormat {
        match self {
            Self::Rgba8UnormSrgb => wgpu::TextureFormat::Rgba8UnormSrgb,
        }
    }

    /// Bytes per pixel.
    pub const fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::Rgba8UnormSrgb => 4,
        }
    }
}

/// Platform-specific handle identifying a shared GPU surface slot across processes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SharedSurfaceHandle {
    /// macOS global `IOSurfaceID` opened via `IOSurfaceLookup`.
    MacOsIoSurface {
        iosurface_id: u32,
        bytes_per_row: u32,
    },
    /// Windows named NT handle created via `ID3D12Device::CreateSharedHandle`.
    WindowsDx12SharedHandle { nt_handle_name: String },
    /// Linux Vulkan opaque external memory FD transferred via `SCM_RIGHTS`.
    LinuxVulkanExternalFd {
        fd_index: u32,
        allocation_size: u64,
        memory_type_index: u32,
        dedicated: bool,
    },
    /// Shared-memory file fallback containing tightly strided RGBA8 pixels.
    ShmFallback {
        path: PathBuf,
        byte_len: usize,
        bytes_per_row: u32,
    },
}

impl SharedSurfaceHandle {
    /// Returns the [`SharedSurfaceBackend`] corresponding to this handle.
    pub const fn backend(&self) -> SharedSurfaceBackend {
        match self {
            Self::MacOsIoSurface { .. } => SharedSurfaceBackend::MacOsIoSurface,
            Self::WindowsDx12SharedHandle { .. } => SharedSurfaceBackend::WindowsDx12SharedHandle,
            Self::LinuxVulkanExternalFd { .. } => SharedSurfaceBackend::LinuxVulkanExternalFd,
            Self::ShmFallback { .. } => SharedSurfaceBackend::ShmFallback,
        }
    }

    /// Returns a copy of this handle with `fd_index` updated (for Linux Vulkan `SCM_RIGHTS`
    /// multi-slot batches; returns a clone unchanged on all other backends).
    pub fn with_fd_index(&self, fd_index: u32) -> Self {
        match self {
            Self::LinuxVulkanExternalFd {
                allocation_size,
                memory_type_index,
                dedicated,
                ..
            } => Self::LinuxVulkanExternalFd {
                fd_index,
                allocation_size: *allocation_size,
                memory_type_index: *memory_type_index,
                dedicated: *dedicated,
            },
            other => other.clone(),
        }
    }
}
