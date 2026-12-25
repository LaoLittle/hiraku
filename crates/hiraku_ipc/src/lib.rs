//! Editor <-> Engine IPC protocol, local transport, and cross-platform zero-copy shared GPU
//! surface abstraction.

pub mod error;
pub mod protocol;
pub mod shared_surface;
pub mod transport;

pub use error::IpcError;
pub use protocol::{
    HostToRunner, IPC_PROTOCOL_VERSION, IpcAction, IpcLogLevel, IpcPointerPhase, IpcRestartState,
    IpcRuntimeControl, IpcRuntimeDiagnostic, IpcRuntimeStatus, IpcScrollUnit, IpcSeekOutcome,
    IpcStageCamera3dSnapshot, IpcStageEditCommand, IpcStageInspectElement,
    IpcStageInspectSnapshot, IpcStageInspectTarget, IpcStagePickResult, IpcStageProvenance,
    RunnerToHost, SHARED_SURFACE_SLOTS, SharedPixelFormat, SharedSurfaceBackend,
    SharedSurfaceHandle,
};
pub use shared_surface::{
    ExportedSharedSurface, ImportedSharedSurface, SHARED_TEXTURE_USAGES, detect_preferred_backend,
    shared_texture_descriptor,
};
pub use transport::{
    ImportedFds, IpcConnection, IpcEndpoint, IpcServer, MAX_IPC_FRAME_BYTES, generate_auth_token,
};
