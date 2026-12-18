use std::fmt;

use crate::script::replay::ReplayPoint;

/// Controls whether replay recovery requires reaching the exact saved
/// destination (`Strict`) or may release safely at an earlier or changed
/// interaction boundary (`Soft`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecoveryMode {
    Strict,
    Soft,
}

/// Origin from which a replay candidate started executing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplayOrigin {
    ScriptEntry,
    SessionEntry,
}

impl fmt::Display for ReplayOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ScriptEntry => f.write_str("script entry"),
            Self::SessionEntry => f.write_str("session entry"),
        }
    }
}

/// Typed classification of why replay diverged from the recorded journal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DivergenceReason {
    DialogueChanged,
    ChoiceChanged,
    UiChanged,
    MissingUi(String),
    NavigationChanged,
    RandomBoundsChanged,
    DestinationChanged,
    NativeDiverged(String),
    DeadlineDiverged(String),
    LegacyDialogueRunChanged,
    FrozenComposition,
    UnsupportedMovie,
    RuntimeError(String),
    EarlyTermination(String),
    ExecutionBudgetExceeded,
    ReplayStalled,
}

impl DivergenceReason {
    /// True when this failure would immediately recur if we restarted at the
    /// pristine entry baseline with no preceding verified safe boundary.
    pub(crate) fn is_fatal_at_entry(&self) -> bool {
        matches!(
            self,
            Self::MissingUi(_)
                | Self::RuntimeError(_)
                | Self::EarlyTermination(_)
                | Self::ExecutionBudgetExceeded
                | Self::ReplayStalled
        )
    }
}

impl fmt::Display for DivergenceReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DialogueChanged => f.write_str("dialogue changed"),
            Self::ChoiceChanged => f.write_str("choice options changed"),
            Self::UiChanged => f.write_str("UI interaction changed"),
            Self::MissingUi(detail) => write!(f, "interaction UI unavailable ({detail})"),
            Self::NavigationChanged => f.write_str("navigation changed"),
            Self::RandomBoundsChanged => f.write_str("random draw bounds changed"),
            Self::DestinationChanged => f.write_str("saved destination changed"),
            Self::NativeDiverged(detail) => write!(f, "native input changed ({detail})"),
            Self::DeadlineDiverged(detail) => write!(f, "deadline changed ({detail})"),
            Self::LegacyDialogueRunChanged => f.write_str("legacy dialogue sequence changed"),
            Self::FrozenComposition => f.write_str("frozen stage composition active"),
            Self::UnsupportedMovie => f.write_str("movie playback state changed"),
            Self::RuntimeError(detail) => write!(f, "script error ({detail})"),
            Self::EarlyTermination(detail) => write!(f, "script ended early ({detail})"),
            Self::ExecutionBudgetExceeded => f.write_str("replay budget exceeded"),
            Self::ReplayStalled => f.write_str("replay stalled"),
        }
    }
}

/// Explicit outcome of a successful load / recovery operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RecoveryOutcome {
    ExactCheckpoint,
    Replayed {
        origin: ReplayOrigin,
    },
    Released {
        origin: ReplayOrigin,
        reason: DivergenceReason,
    },
    RestartedEntry {
        reason: DivergenceReason,
    },
}

impl RecoveryOutcome {
    pub(crate) fn user_notice(&self) -> Option<String> {
        match self {
            Self::ExactCheckpoint | Self::Replayed { .. } => None,
            Self::Released { reason, .. } => Some(format!(
                "Script changed since this save was created; resumed at a safe point ({reason})."
            )),
            Self::RestartedEntry { reason } => Some(format!(
                "Script changed since this save was created; restarted from the scene entry ({reason})."
            )),
        }
    }
}

/// Lightweight position marker identifying a previously verified, release-safe
/// interaction boundary so difficult failures can rewind deterministically
/// without cloning VM snapshots on every replayed step.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SafeReplayPosition {
    pub(crate) event_index: usize,
    pub(crate) boundary_ordinal: usize,
    pub(crate) boundary: ReplayPoint,
}
