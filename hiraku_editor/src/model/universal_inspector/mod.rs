//! Layer 2 Universal Inspector Core: `PropertySession`, `PropertyCursor`, orthogonal
//! `PropertySnapshot`, `HksSourceBackend`, `HsonSourceBackend`, and `PreviewSink`
//! (Astra Review §4.5–4.7, §5.5, §7.1–7.7, §8, §9.2).

pub mod hks_backend;
pub mod hson_backend;
pub mod preview;
pub mod session;
pub mod types;

#[cfg(test)]
mod tests;

pub use hks_backend::HksSourceBackend;
pub use hson_backend::{HsonDomainValidator, HsonSourceBackend};
pub use preview::{
    NoPreviewSink, PreviewMessage, PreviewPayload, PreviewSink, RecordingPreviewSink,
};
pub use session::{
    PreparedSourceEdit, PropertyCursor, PropertySession, SessionEditReport, SessionError,
    StableItemTracker,
};
pub use types::{
    ChannelEdit, ChannelMask, ChannelRead, DocumentId, EditAnchor, InteractionToken, LeafWrite,
    OrderedListItemSnapshot, OverrideState, PathSegment, Presence, PropertyAddress,
    PropertyCapabilities, PropertyDiagnostic, PropertyPath, PropertySnapshot, ReadValue,
    RevertSemantics, SessionDraftCache, SessionId, StableItemId, TargetId,
};
