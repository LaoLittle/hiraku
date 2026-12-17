//! Error types for `hiraku-ipc`.

use thiserror::Error;

/// Unified error type across protocol, transport, and shared GPU surface operations.
#[derive(Debug, Error)]
pub enum IpcError {
    /// Underlying OS I/O error.
    #[error("IPC I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON framing / serialization error.
    #[error("IPC JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    /// Peer closed the IPC connection cleanly or unexpectedly.
    #[error("IPC connection closed")]
    Disconnected,

    /// Incoming or outgoing frame exceeded the hard safety cap.
    #[error("IPC frame size {size} bytes exceeds maximum allowed {max} bytes")]
    FrameTooLarge { size: usize, max: usize },

    /// CLI endpoint string could not be parsed.
    #[error("invalid IPC endpoint '{0}'")]
    InvalidEndpoint(String),

    /// Endpoint variant is not supported on the current operating system.
    #[error("unsupported IPC endpoint on this platform: {0}")]
    UnsupportedEndpoint(String),

    /// Handshake or protocol-level violation.
    #[error("IPC protocol error: {0}")]
    Protocol(String),

    /// Platform GPU shared surface allocation, export, or import failure.
    #[error("shared GPU surface error: {0}")]
    SharedSurface(String),
}
