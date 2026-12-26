//! Orthogonal runtime preview adapter decoupled from source storage backends (Astra Review §8).

use hiraku_schema::{PreviewCapability, PropertyLiteral};

use super::types::{PropertyAddress, ReadValue, SessionId};

/// Sequenced preview notification emitted during 60Hz scrubbing so stage/UI/character preview
/// sinks can apply lightweight runtime overrides and discard out-of-order frames after Cancel (§8).
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewMessage {
    pub session_id: SessionId,
    pub sequence: u64,
    pub project_generation: u64,
    pub capability: PreviewCapability,
    pub kind: PreviewPayload,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PreviewPayload {
    Apply {
        address: PropertyAddress,
        value: ReadValue,
        effective_literal: Option<PropertyLiteral>,
    },
    Cancel {
        address: Option<PropertyAddress>,
    },
}

/// Orthogonal runtime preview adapter (`StagePreviewSink`, `UiPreviewSink`, `CharacterPreviewSink`,
/// `NoPreviewSink`) kept strictly separate from `HksSourceBackend` / `HsonSourceBackend` (§8).
pub trait PreviewSink: Send + Sync {
    fn supports(&self, capability: PreviewCapability) -> bool;

    fn push_preview(&mut self, message: PreviewMessage);

    fn clear_session(&mut self, session_id: SessionId);
}

/// Default no-op preview sink used when no live viewport bridge is attached.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoPreviewSink;

impl PreviewSink for NoPreviewSink {
    fn supports(&self, _capability: PreviewCapability) -> bool {
        false
    }

    fn push_preview(&mut self, _message: PreviewMessage) {}

    fn clear_session(&mut self, _session_id: SessionId) {}
}

/// Test and headless recorder preview sink capturing every sequenced [`PreviewMessage`].
#[derive(Clone, Debug, Default)]
pub struct RecordingPreviewSink {
    pub accepted_capabilities: Vec<PreviewCapability>,
    pub messages: Vec<PreviewMessage>,
}

impl RecordingPreviewSink {
    pub fn accept_all() -> Self {
        Self {
            accepted_capabilities: vec![
                PreviewCapability::LocalOnly,
                PreviewCapability::LiveOverride,
                PreviewCapability::DebouncedReload,
                PreviewCapability::RestartRequired,
            ],
            messages: Vec::new(),
        }
    }
}

impl PreviewSink for RecordingPreviewSink {
    fn supports(&self, capability: PreviewCapability) -> bool {
        self.accepted_capabilities.contains(&capability)
    }

    fn push_preview(&mut self, message: PreviewMessage) {
        self.messages.push(message);
    }

    fn clear_session(&mut self, session_id: SessionId) {
        self.messages.retain(|msg| msg.session_id != session_id);
    }
}
