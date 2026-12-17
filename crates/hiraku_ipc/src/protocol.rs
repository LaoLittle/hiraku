//! Serializable Editor <-> Engine IPC protocol messages.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Wire protocol version verified during the initial [`HostToRunner::Hello`] handshake.
pub const IPC_PROTOCOL_VERSION: u32 = 2;

/// Messages sent from the Editor host process to the headless Engine runner process.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum HostToRunner {
    /// Initial handshake authenticating the runner and verifying protocol compatibility.
    Hello {
        protocol_version: u32,
        token: String,
    },
    /// Lifecycle / script control command forwarded to `hiraku_engine::runtime_control::RuntimeControl`.
    RuntimeControl(IpcRuntimeControl),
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunnerToHost {
    /// Runner completed startup and IPC authentication.
    Ready {
        pid: u32,
        backend: SharedSurfaceBackend,
    },
    /// Announces a newly allocated double-buffered shared GPU surface pair.
    ///
    /// On Linux with [`SharedSurfaceBackend::LinuxVulkanExternalFd`], the two external memory
    /// file descriptors are attached to this message via Unix `SCM_RIGHTS` in slot index order.
    SurfaceSet {
        generation: u64,
        width: u32,
        height: u32,
        format: SharedPixelFormat,
        slots: [SharedSurfaceHandle; 2],
    },
    /// Signals that `slot` (`0` or `1`) of `generation` contains a completed frame.
    FrameReady {
        generation: u64,
        slot: u8,
        width: u32,
        height: u32,
        frame_seq: u64,
    },
    /// Runtime control, script cursor, canvas size, and pause state snapshot.
    StatusUpdate(IpcRuntimeStatus),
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
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcRuntimeStatus {
    #[serde(default)]
    pub ready: bool,
    pub restart_state: IpcRestartState,
    pub current_script: Option<String>,
    pub current_line: Option<usize>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub diagnostics: Vec<IpcRuntimeDiagnostic>,
    pub seek_active: bool,
    pub canvas_size: [u32; 2],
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
