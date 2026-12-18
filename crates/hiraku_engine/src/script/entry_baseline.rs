//! Continuation-free script-entry baselines for local replay recovery.
//!
//! Captured after initial startup or terminal `story.goto` commits (never on
//! `story.call`), after cancellation and scene synchronization settle, and
//! before the destination script executes its first instruction.
use std::collections::BTreeMap;
use std::sync::Arc;

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::scene::DialogueHistoryState;
use crate::script::replay::ReplayAnchor;
use crate::script::runtime::ScriptRuntimeState;
use crate::script::story_runtime::{StoryEntrySnapshot, StoryRuntime};
use crate::state::{DialogueSnapshot, MountedUiOverlay, SceneSharedState, SceneSnapshot};

pub(crate) const SCRIPT_ENTRY_BASELINE_FORMAT: u32 = 1;

/// Frozen entry-time version of the last mutable history utterance so local
/// replay can roll back a `ContinueDialogue` append without keeping a nested
/// checkpoint inside the baseline.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct EntryHistoryTail {
    pub(crate) id: u64,
    pub(crate) entry: DialogueSnapshot,
    #[serde(default)]
    pub(crate) speaker: Option<hiraku_text::template::LocalizableText>,
    pub(crate) text: Vec<hiraku_text::template::LocalizableText>,
}

/// History watermark separating earlier dialogue from the current script.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct EntryHistoryAnchor {
    pub(crate) history_end: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tail: Option<EntryHistoryTail>,
}

impl EntryHistoryAnchor {
    pub(crate) fn capture(history: &DialogueHistoryState) -> Self {
        let Some(last_record) = history.records.last() else {
            return Self::default();
        };
        let tail = if history.records.len() == history.entries.len() {
            history.entries.last().map(|entry| EntryHistoryTail {
                id: last_record.id,
                entry: entry.clone(),
                speaker: last_record.speaker.clone(),
                text: last_record.text.clone(),
            })
        } else {
            None
        };
        Self {
            history_end: last_record.id,
            tail,
        }
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.history_end == u64::MAX {
            return Err("entry history watermark overflow".into());
        }
        if let Some(tail) = &self.tail
            && (tail.id == 0 || tail.id != self.history_end)
        {
            return Err("entry history tail does not match history watermark".into());
        }
        Ok(())
    }
}

/// Durable entry-time seek anchor identifying the last pre-entry seek point and
/// any armed scene/origin markers pending before the destination executes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct EntrySeekAnchor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_point_id: Option<u64>,
    #[serde(default)]
    pub(crate) armed: bool,
    #[serde(default)]
    pub(crate) origin_armed: bool,
}

impl EntrySeekAnchor {
    pub(crate) fn capture(seek: &crate::scene::seek::SeekState) -> Self {
        let last_point_id = seek
            .points
            .last()
            .map(|point| point.seek_cursor.point_id)
            .filter(|&id| id != 0);
        Self {
            last_point_id,
            armed: seek.armed,
            origin_armed: seek.origin_armed,
        }
    }
}

/// Immutable, continuation-free baseline captured at the start of an entry
/// script and shared across the live runtime, history checkpoints, and seek
/// points via `Arc`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ScriptEntryBaseline {
    pub(crate) format: u32,
    pub(crate) entry_script: String,
    pub(crate) session: StoryEntrySnapshot,
    pub(crate) scene: SceneSnapshot,
    pub(crate) ui_registry: BTreeMap<String, String>,
    pub(crate) mounted_ui_overlays: BTreeMap<String, MountedUiOverlay>,
    pub(crate) replay_start: ReplayAnchor,
    pub(crate) history: EntryHistoryAnchor,
    pub(crate) seek: EntrySeekAnchor,
}

impl ScriptEntryBaseline {
    pub(crate) fn library_paths(&self) -> Vec<String> {
        self.session
            .globals
            .coordinates
            .modules
            .iter()
            .filter(|module| module.name.is_some())
            .filter_map(|module| module.source_path.clone())
            .collect()
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.format != SCRIPT_ENTRY_BASELINE_FORMAT {
            return Err(format!(
                "unsupported entry baseline format {}",
                self.format
            ));
        }
        if self.entry_script.trim().is_empty() {
            return Err("entry baseline has empty entry_script".into());
        }
        self.session
            .admit_resources()
            .map_err(|error| error.to_string())?;
        self.session
            .validate_entry_invariants()
            .map_err(|error| error.to_string())?;
        self.session
            .validate_mounted_overlays(&self.mounted_ui_overlays)
            .map_err(|error| error.to_string())?;
        self.history.validate()?;
        if self.seek.last_point_id == Some(u64::MAX) {
            return Err("entry seek anchor point identifier overflow".into());
        }
        Ok(())
    }
}

/// PostUpdate capture barrier executed after `sync_scene_snapshot` and
/// `story_loops::capture` and before `history::capture_checkpoint`.
///
/// Clears `pending_entry_capture` unconditionally so gameplay is never blocked
/// if presentation or host state prevents a clean baseline capture.
pub(crate) fn capture_script_entry_baseline(
    mut runtime: ResMut<ScriptRuntimeState>,
    shared_state: Res<SceneSharedState>,
    history: Res<DialogueHistoryState>,
    mut redraw: crate::redraw::Redraw,
) {
    let Some(pending) = runtime.pending_entry_capture.take() else {
        return;
    };
    redraw.request();

    if runtime.is_failed() || runtime.generation() != pending.generation {
        return;
    }
    if runtime.composition.active() || shared_state.0.exit_crossfade_pending {
        warn!(
            "skipping entry baseline capture for `{}`: presentation is not checkpointable",
            pending.entry_script
        );
        runtime.entry_baseline = None;
        return;
    }
    let Some(replay) = runtime.replay.as_ref() else {
        warn!(
            "skipping entry baseline capture for `{}`: no active replay journal",
            pending.entry_script
        );
        runtime.entry_baseline = None;
        return;
    };
    if !replay.complete {
        warn!(
            "skipping entry baseline capture for `{}`: replay journal is incomplete",
            pending.entry_script
        );
        runtime.entry_baseline = None;
        return;
    }
    let replay_start = replay.anchor();

    // Ensure initial boot / navigation input mode & UI roles are synchronized
    // into the host's base scopes before freezing the baseline.
    runtime.synchronize_input_mode(&shared_state.0.input_mode);

    let entry_script = runtime
        .story()
        .and_then(StoryRuntime::entry_path)
        .map(str::to_owned)
        .unwrap_or(pending.entry_script);
    let mut scene = shared_state.0.clone();
    if let Some(story) = runtime.story()
        && scene
            .story_loops
            .iter()
            .any(|(name, sound)| !story.owns_saved_loop(name, sound))
    {
        scene
            .story_loops
            .retain(|name, sound| story.owns_saved_loop(name, sound));
    }
    let ui_registry = runtime.ui_registry.clone();
    let mounted_ui_overlays = runtime.mounted_ui_overlays.clone();
    let Some(story) = runtime.story_mut() else {
        runtime.entry_baseline = None;
        return;
    };
    if story.has_pending_host_commands() {
        warn!(
            "skipping entry baseline capture for `{entry_script}`: host commands are still pending"
        );
        runtime.entry_baseline = None;
        return;
    }
    let session = match story.export_entry_snapshot() {
        Ok(session) => session,
        Err(error) => {
            warn!("skipping entry baseline capture for `{entry_script}`: {error}");
            runtime.entry_baseline = None;
            return;
        }
    };
    let baseline = ScriptEntryBaseline {
        format: SCRIPT_ENTRY_BASELINE_FORMAT,
        entry_script: entry_script.clone(),
        session,
        scene,
        ui_registry,
        mounted_ui_overlays,
        replay_start,
        history: EntryHistoryAnchor::capture(&history),
        seek: EntrySeekAnchor::capture(&history.seek),
    };
    if let Err(error) = baseline.validate() {
        warn!("skipping entry baseline capture for `{entry_script}`: {error}");
        runtime.entry_baseline = None;
        return;
    }
    runtime.entry_baseline = Some(Arc::new(baseline));
}

#[cfg(test)]
mod tests;
