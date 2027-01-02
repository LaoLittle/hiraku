//! Host lifecycle requests use the same session transition as story navigation.
//!
//! Restart reads saved project sources; it never owns or modifies editor drafts.
//! Compilation happens off the main thread. A failed compile leaves the running
//! story, globals, scene, input waits and pending commands untouched.
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::{
    HirakuCanvas, RuntimeLaunchConfig,
    audio::AudioCatalog,
    character::CharacterCatalog,
    glossary::TermCatalog,
    movie::MovieCatalog,
    render::camera::{WorldCamera, WorldCamera3d},
    scene::{
        FrontendState, PendingScriptCommands, UiFonts, frontend::PreparedFrontend,
        process_script_commands,
    },
    script::{
        navigation::{NavigationKind, NavigationRequest, NavigationReset},
        story::{RuntimeCommand, ScriptCommand, ScriptRuntimeState, StoryProgram},
    },
    storage::StorageTask,
    texture::TextureCatalog,
    vfs::{HdpVfs, PresentationSettings, VfsOverlay, VfsResource},
};

mod exit;
pub use exit::RuntimeExitSystems;
pub(crate) use exit::ExitDrain;

#[derive(Clone, Debug, Message)]
pub enum RuntimeControl {
    /// Re-read settings, catalogs, and startup script on disk and compile the project.
    /// Clears any active [`VfsOverlay`].
    RestartSavedProject,
    /// Switch a `RuntimeAssetMode::Directory` runtime to another project directory on disk,
    /// reloading settings, catalogs, canvas dimensions, and compiling its startup script.
    SwitchProject(PathBuf),
    /// Switch a `RuntimeAssetMode::Directory` runtime to another project directory on disk
    /// while also redirecting persistent storage (`saves/` and `config/`) to `storage_root`.
    SwitchProjectWithStorage {
        root: PathBuf,
        storage_root: Option<PathBuf>,
    },
    /// Reload saved catalogs and launch directly into a specific project-relative `.hks` script.
    /// Clears any active [`VfsOverlay`].
    PlayScript { path: String },
    /// Reload saved catalogs, launch directly into a project-relative `.hks` script, and
    /// fast-forward through preceding statements until reaching 1-based `line`.
    /// Clears any active [`VfsOverlay`].
    PlayScriptAtLine { path: String, line: usize },
    /// Apply an in-memory / path-redirected [`VfsOverlay`] on top of the current project root
    /// and restart the runtime (optionally launching directly into `entry_script`).
    RestartWithOverlay {
        overlay: VfsOverlay,
        entry_script: Option<String>,
    },
    /// Apply an in-memory / path-redirected [`VfsOverlay`] on top of the current project root,
    /// restart the runtime into `entry_script`, and optionally fast-forward to 1-based `target_line`.
    RestartWithOverlayAtLine {
        overlay: VfsOverlay,
        entry_script: Option<String>,
        target_line: Option<usize>,
    },
}

/// Tagged lifecycle control envelope carrying explicit host request and project-epoch identities.
#[derive(Clone, Debug, Message)]
pub struct TaggedRuntimeControl {
    pub request_id: u64,
    pub project_epoch: Option<u64>,
    pub control: RuntimeControl,
}

/// Request message advancing a paused line-barrier or paused frame by one step.
#[derive(Clone, Copy, Debug, Default, Message)]
pub struct RuntimeStepFrame;

/// Notification emitted whenever a `SwitchProject` / `SwitchProjectWithStorage` commits or fails.
#[derive(Clone, Debug, PartialEq, Eq, Message)]
pub enum RuntimeProjectSwitchEvent {
    Applied {
        request_id: u64,
        project_epoch: u64,
        active_root: PathBuf,
        storage_root: Option<PathBuf>,
        entry_script: String,
        canvas_size: [u32; 2],
    },
    Failed {
        request_id: u64,
        failed_project_epoch: u64,
        active_project_epoch: u64,
        active_root: PathBuf,
        active_storage_root: Option<PathBuf>,
        error: String,
        diagnostics: Vec<RuntimeDiagnostic>,
    },
}

/// Terminal outcome of a host-requested command-level line seek (`PlayScriptAtLine` /
/// `RestartWithOverlayAtLine`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SeekOutcome {
    Arrived,
    BlockedByChoice,
    BlockedByModal,
    Unreachable,
    TimedOut,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostSeekStep {
    Idle,
    WaitingForReady,
    ContinueFastForward,
    Finished(SeekOutcome),
}

/// Active host-requested command-level seek target (e.g. editor "Play from Line N").
#[derive(Clone, Debug)]
pub(crate) struct HostLineSeek {
    pub(crate) target_script: String,
    pub(crate) target_line: usize,
    pub(crate) frames_remaining: u32,
    pub(crate) started_at: bevy::platform::time::Instant,
    pub(crate) timeout: std::time::Duration,
    pub(crate) seen_target_script: bool,
    /// Optional full-compile fallback if an incremental forward seek leaves the
    /// target script or completes before reaching `target_line` (e.g. different `if`/`else` branch).
    pub(crate) fallback: Option<Box<RuntimeControl>>,
}

impl HostLineSeek {
    pub(crate) const DEFAULT_SEEK_TIMEOUT: std::time::Duration =
        std::time::Duration::from_secs(10);

    pub(crate) fn new(target_script: String, target_line: usize) -> Self {
        Self {
            target_script,
            target_line,
            frames_remaining: 1200,
            started_at: bevy::platform::time::Instant::now(),
            timeout: Self::DEFAULT_SEEK_TIMEOUT,
            seen_target_script: false,
            fallback: None,
        }
    }

    pub(crate) fn incremental(
        target_script: String,
        target_line: usize,
        fallback: RuntimeControl,
    ) -> Self {
        Self {
            target_script,
            target_line,
            frames_remaining: 1200,
            started_at: bevy::platform::time::Instant::now(),
            timeout: Self::DEFAULT_SEEK_TIMEOUT,
            seen_target_script: true,
            fallback: Some(Box::new(fallback)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PausedLineBarrier {
    pub(crate) target_script: String,
    pub(crate) target_line: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingExactRestore {
    pub(crate) started_at: bevy::platform::time::Instant,
    pub(crate) timeout: std::time::Duration,
    pub(crate) frames_remaining: u32,
}

impl PendingExactRestore {
    pub(crate) fn new() -> Self {
        Self {
            started_at: bevy::platform::time::Instant::now(),
            timeout: HostLineSeek::DEFAULT_SEEK_TIMEOUT,
            frames_remaining: 1200,
        }
    }
}

#[derive(Resource, Default, Clone, Debug)]
pub(crate) struct HostSeekTarget {
    pub(crate) current: Option<HostLineSeek>,
    pub(crate) pending_exact_restore: Option<PendingExactRestore>,
    pub(crate) fallback_request: Option<RuntimeControl>,
    pub(crate) fast_jump_active: bool,
    pub(crate) fast_jump_ack_frame: bool,
    pub(crate) paused_barrier: Option<PausedLineBarrier>,
    pub(crate) pending_step_lines: u32,
    pub(crate) settle_paused_transitions_frames: u16,
    pub(crate) settle_quiet_frames: u8,
    pub(crate) settle_timeout: std::time::Duration,
    pub(crate) settle_deadline: Option<bevy::platform::time::Instant>,
    pub(crate) settle_wait_reason: Option<String>,
    pub(crate) last_outcome: Option<SeekOutcome>,
    pub(crate) initial_pause_armed: bool,
}

impl HostSeekTarget {
    pub(crate) const PAUSED_TRANSITION_SETTLE_FRAMES: u16 = 180;
    pub(crate) const DEFAULT_PAUSED_SETTLE_TIMEOUT: std::time::Duration =
        std::time::Duration::from_secs(10);

    pub(crate) fn is_active(&self) -> bool {
        self.current.is_some() || self.pending_exact_restore.is_some()
    }

    pub(crate) fn arm_paused_settle(&mut self) {
        let timeout = if self.settle_timeout.is_zero() {
            Self::DEFAULT_PAUSED_SETTLE_TIMEOUT
        } else {
            self.settle_timeout
        };
        self.settle_paused_transitions_frames = Self::PAUSED_TRANSITION_SETTLE_FRAMES;
        self.settle_quiet_frames = 0;
        self.settle_deadline = bevy::platform::time::Instant::now().checked_add(timeout);
        self.settle_wait_reason = None;
    }

    pub(crate) fn clear_paused_settle(&mut self) {
        self.settle_paused_transitions_frames = 0;
        self.settle_quiet_frames = 0;
        self.settle_deadline = None;
    }

    pub(crate) fn finish(&mut self, trigger_fallback: bool) -> bool {
        self.pending_exact_restore = None;
        if let Some(mut seek) = self.current.take()
            && trigger_fallback
            && let Some(fallback) = seek.fallback.take()
        {
            self.fallback_request = Some(*fallback);
            return true;
        }
        false
    }

    /// Single shared host line-seek evaluation and termination helper used by both
    /// `scene::playback::update_fast_forward` (`PreUpdate`) and
    /// `scene::dialogue::advance_dialogue_on_input` (`Update`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate_step(
        &mut self,
        storage_ready: bool,
        dependencies_loading: bool,
        runtime: Option<&ScriptRuntimeState>,
        dialogue_waiting: bool,
        choice_waiting: bool,
        has_modal: bool,
        consume_frame_budget: bool,
    ) -> HostSeekStep {
        if let Some(exact) = self.pending_exact_restore.as_mut() {
            let restore_busy = runtime.is_some_and(|r| {
                r.restore_pending || r.host_checkpoint_load_pending.is_some()
            });
            if runtime.is_some_and(|r| r.host_checkpoint_load_failed || r.is_failed()) {
                self.pending_exact_restore = None;
                self.last_outcome = Some(SeekOutcome::Failed);
                return HostSeekStep::Finished(SeekOutcome::Failed);
            }
            if !restore_busy {
                self.pending_exact_restore = None;
                self.last_outcome = Some(SeekOutcome::Arrived);
                return HostSeekStep::Finished(SeekOutcome::Arrived);
            }
            let wall_timed_out = exact
                .started_at
                .checked_add(exact.timeout)
                .is_some_and(|dl| bevy::platform::time::Instant::now() >= dl);
            if wall_timed_out || exact.frames_remaining == 0 {
                self.pending_exact_restore = None;
                self.last_outcome = Some(SeekOutcome::TimedOut);
                return HostSeekStep::Finished(SeekOutcome::TimedOut);
            }
            if consume_frame_budget {
                exact.frames_remaining = exact.frames_remaining.saturating_sub(1);
            }
            return HostSeekStep::WaitingForReady;
        }

        let paused_barrier = self.paused_barrier.clone();
        let Some(seek) = self.current.as_mut() else {
            return HostSeekStep::Idle;
        };

        let wall_timed_out = seek
            .started_at
            .checked_add(seek.timeout)
            .is_some_and(|dl| bevy::platform::time::Instant::now() >= dl);

        if !storage_ready
            || dependencies_loading
            || runtime
                .is_some_and(|r| r.restore_pending || r.host_checkpoint_load_pending.is_some())
        {
            if wall_timed_out || seek.frames_remaining == 0 {
                let queued_fallback = self.finish(true);
                if !queued_fallback {
                    self.last_outcome = Some(SeekOutcome::TimedOut);
                }
                return HostSeekStep::Finished(SeekOutcome::TimedOut);
            }
            if consume_frame_budget {
                seek.frames_remaining = seek.frames_remaining.saturating_sub(1);
            }
            return HostSeekStep::WaitingForReady;
        }

        let cur_script = runtime.and_then(|r| r.current_script.as_deref());
        let story = runtime.and_then(ScriptRuntimeState::story);
        let cur_line = story.and_then(crate::script::story::StoryRuntime::current_line);
        let in_call = story.is_some_and(crate::script::story::StoryRuntime::has_active_calls);
        if cur_script == Some(seek.target_script.as_str()) {
            seek.seen_target_script = true;
        }

        let has_paused_barrier = paused_barrier.as_ref().is_some_and(|b| {
            b.target_script == seek.target_script && b.target_line == seek.target_line
        }) && story.is_some_and(crate::script::story::StoryRuntime::has_paused_line_barrier);

        let arrived = if has_paused_barrier {
            cur_script == Some(seek.target_script.as_str())
                && (story.is_some_and(crate::script::story::StoryRuntime::paused_barrier_reached)
                    || (cur_line.is_some_and(|l| l >= seek.target_line)
                        && (dialogue_waiting || choice_waiting || has_modal)))
        } else {
            cur_script == Some(seek.target_script.as_str())
                && cur_line.is_some_and(|l| l >= seek.target_line)
        };

        if arrived {
            self.finish(false);
            self.last_outcome = Some(SeekOutcome::Arrived);
            return HostSeekStep::Finished(SeekOutcome::Arrived);
        }

        if runtime.is_some_and(ScriptRuntimeState::is_failed) {
            self.finish(false);
            self.last_outcome = Some(SeekOutcome::Failed);
            return HostSeekStep::Finished(SeekOutcome::Failed);
        }

        if choice_waiting {
            self.finish(false);
            self.last_outcome = Some(SeekOutcome::BlockedByChoice);
            return HostSeekStep::Finished(SeekOutcome::BlockedByChoice);
        }

        if has_modal {
            self.finish(false);
            self.last_outcome = Some(SeekOutcome::BlockedByModal);
            return HostSeekStep::Finished(SeekOutcome::BlockedByModal);
        }

        let left_script = seek.seen_target_script
            && !in_call
            && cur_script.is_some_and(|s| s != seek.target_script.as_str());
        let story_ended = seek.seen_target_script && story.is_none();
        if left_script || story_ended {
            let queued_fallback = self.finish(true);
            if !queued_fallback {
                self.last_outcome = Some(SeekOutcome::Unreachable);
            }
            return HostSeekStep::Finished(SeekOutcome::Unreachable);
        }

        if wall_timed_out || seek.frames_remaining == 0 {
            let queued_fallback = self.finish(true);
            if !queued_fallback {
                self.last_outcome = Some(SeekOutcome::TimedOut);
            }
            return HostSeekStep::Finished(SeekOutcome::TimedOut);
        }

        if consume_frame_budget {
            seek.frames_remaining = seek.frames_remaining.saturating_sub(1);
        }
        HostSeekStep::ContinueFastForward
    }
}

fn is_host_paused(
    host_pause: &Option<Res<crate::stage_inspect::HostPauseState>>,
    scene_clock: &Option<Res<Time<crate::scene::clock::SceneClock>>>,
) -> bool {
    host_pause.as_ref().map_or_else(
        || scene_clock.as_ref().is_some_and(|c| c.context().paused),
        |p| p.paused,
    )
}

const MAX_HOST_CHECKPOINTS: usize = 256;
const MAX_HOST_CHECKPOINT_RETAINED_RECORDS: usize = 1024;

type RecordCheckpointLink = (u64, Option<Arc<crate::state::SaveGameData>>);

fn opt_save_arc_ptr_eq(
    a: &Option<Arc<crate::state::SaveGameData>>,
    b: &Option<Arc<crate::state::SaveGameData>>,
) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => Arc::ptr_eq(x, y),
        _ => false,
    }
}

#[derive(Clone)]
pub(crate) struct CachedJumpCheckpoint {
    pub(crate) save: Arc<crate::state::SaveGameData>,
    record_links: Arc<[RecordCheckpointLink]>,
    extra_tail_entries: Arc<[crate::state::DialogueSnapshot]>,
    pub(crate) seek_points: Arc<[Arc<crate::state::SaveGameData>]>,
    pub(crate) provenance:
        Arc<BTreeMap<crate::stage_inspect::StageInspectTarget, crate::stage_inspect::StageProvenance>>,
    pub(crate) project_epoch: u64,
    pub(crate) execution_lineage: u64,
    pub(crate) script_visit: u64,
    pub(crate) event_count: u64,
    pub(crate) replay_anchor: Option<crate::script::replay::ReplayAnchor>,
}

impl CachedJumpCheckpoint {
    #[cfg(test)]
    pub(crate) fn new_for_test(
        save: Arc<crate::state::SaveGameData>,
        event_count: u64,
        replay_anchor: Option<crate::script::replay::ReplayAnchor>,
    ) -> Self {
        Self {
            save,
            record_links: Arc::from([]),
            extra_tail_entries: Arc::from([]),
            seek_points: Arc::from([]),
            provenance: Arc::new(BTreeMap::new()),
            project_epoch: 0,
            execution_lineage: 0,
            script_visit: 0,
            event_count,
            replay_anchor,
        }
    }

    pub(crate) fn materialize(&self, cache: &HostCheckpointCache) -> crate::state::SaveGameData {
        let mut save = (*self.save).clone();
        save.seek_points = self.seek_points.to_vec();
        let mut entries =
            Vec::with_capacity(self.record_links.len() + self.extra_tail_entries.len());
        let mut records = Vec::with_capacity(self.record_links.len());
        for (id, record_cp) in self.record_links.iter() {
            if let Some((entry_opt, base_rec)) = cache.shared_history_records.get(id) {
                if let Some(entry) = entry_opt {
                    entries.push(entry.clone());
                }
                let mut rec = base_rec.clone();
                rec.checkpoint = record_cp.clone();
                records.push(rec);
            }
        }
        entries.extend(self.extra_tail_entries.iter().cloned());
        save.dialogue_history = entries;
        save.history_records = records;
        save
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct CheckpointKey {
    project_epoch: u64,
    execution_lineage: u64,
    script_visit: u64,
    script: String,
    line: usize,
}

/// Bounded in-memory checkpoint cache for fast Command List jumps within unchanged sources.
#[derive(Resource, Default)]
pub(crate) struct HostCheckpointCache {
    initialized: bool,
    project_epoch: u64,
    execution_lineage: u64,
    script_visit: u64,
    active_script: Option<String>,
    last_recorded_line: Option<usize>,
    last_recorded_event_count: Option<u64>,
    max_recorded_event_count: u64,
    last_recorded_anchor: Option<crate::script::replay::ReplayAnchor>,
    lineage_chain_verified: bool,
    root: PathBuf,
    script_root_prefix: String,
    overlay: VfsOverlay,
    source_digests: BTreeMap<String, Option<[u8; 32]>>,
    entries: BTreeMap<CheckpointKey, CachedJumpCheckpoint>,
    order: VecDeque<CheckpointKey>,
    shared_history_records:
        BTreeMap<u64, (Option<crate::state::DialogueSnapshot>, crate::state::HistoryRecord)>,
    last_record_links: Arc<[RecordCheckpointLink]>,
    last_seek_points: Arc<[Arc<crate::state::SaveGameData>]>,
    last_provenance:
        Arc<BTreeMap<crate::stage_inspect::StageInspectTarget, crate::stage_inspect::StageProvenance>>,
    pub(crate) pending_fallback: Option<RuntimeControl>,
}

fn replay_lineage_compatible(
    live_replay: Option<&crate::script::replay::ReplayJournal>,
    cp: &CachedJumpCheckpoint,
) -> bool {
    let Some(live_journal) = live_replay else {
        return true;
    };
    let live_anchor = live_journal.anchor();
    if let Some(cp_journal) = cp.save.replay.as_ref() {
        let cp_anchor = cp.replay_anchor.clone().unwrap_or_else(|| cp_journal.anchor());
        if cp_anchor.event_index <= live_anchor.event_index {
            live_journal.matches_anchor(&cp_anchor)
        } else {
            cp_journal.matches_anchor(&live_anchor)
        }
    } else if let Some(cp_anchor) = cp.replay_anchor.as_ref() {
        if cp_anchor.event_index <= live_anchor.event_index {
            live_journal.matches_anchor(cp_anchor)
        } else {
            false
        }
    } else {
        true
    }
}

fn fast_lineage_extends(
    live_replay: Option<&crate::script::replay::ReplayJournal>,
    last_anchor: Option<&crate::script::replay::ReplayAnchor>,
) -> bool {
    match (live_replay, last_anchor) {
        (None, _) => true,
        (Some(live), Some(last)) => live.matches_anchor(last),
        (Some(_), None) => false,
    }
}

impl HostCheckpointCache {
    pub(crate) fn clear(&mut self) {
        self.initialized = false;
        self.execution_lineage = self.execution_lineage.wrapping_add(1).max(1);
        self.script_visit = 0;
        self.active_script = None;
        self.last_recorded_line = None;
        self.last_recorded_event_count = None;
        self.max_recorded_event_count = 0;
        self.last_recorded_anchor = None;
        self.lineage_chain_verified = true;
        self.root.clear();
        self.script_root_prefix.clear();
        self.overlay = VfsOverlay::default();
        self.source_digests.clear();
        self.entries.clear();
        self.order.clear();
        self.shared_history_records.clear();
        self.last_record_links = Arc::from([]);
        self.last_seek_points = Arc::from([]);
        self.last_provenance = Arc::new(BTreeMap::new());
        self.pending_fallback = None;
    }

    pub(crate) fn reset_for_vfs(
        &mut self,
        vfs: &HdpVfs,
        project_epoch: u64,
        script_path: Option<&str>,
    ) {
        let probe_path = script_path.unwrap_or("");
        let digests = vfs.project_script_and_settings_digests(probe_path);
        self.reset_for_vfs_with_digests(vfs, project_epoch, script_path, digests);
    }

    pub(crate) fn reset_for_vfs_with_digests(
        &mut self,
        vfs: &HdpVfs,
        project_epoch: u64,
        script_path: Option<&str>,
        source_digests: BTreeMap<String, Option<[u8; 32]>>,
    ) {
        self.clear();
        self.initialized = true;
        self.project_epoch = project_epoch;
        self.execution_lineage = self.execution_lineage.wrapping_add(1).max(1);
        self.script_visit = 1;
        self.active_script = script_path.map(str::to_owned);
        self.root = vfs.root_path().to_path_buf();
        let probe_path = script_path.unwrap_or("");
        self.script_root_prefix = HdpVfs::script_root_prefix(probe_path).to_owned();
        self.overlay = (*vfs.overlay()).clone();
        self.source_digests = source_digests;
    }

    /// Truncates or invalidates future checkpoints when a user rollback, choice-back, or save-slot
    /// load alters the active execution timeline.
    pub(crate) fn on_runtime_load(
        &mut self,
        runtime: &ScriptRuntimeState,
        is_host_jump: bool,
        from_memory_history: bool,
    ) {
        if !self.initialized {
            return;
        }
        let restored_event_count = runtime.story().map_or(0, |s| s.event_count());
        let restored_script = runtime.current_script.clone();
        if is_host_jump {
            // Sync active script visit if we jumped back within the current lineage.
            if let Some(ref script) = restored_script {
                if let Some((key, _)) = self
                    .entries
                    .iter()
                    .rev()
                    .find(|(k, cp)| {
                        k.project_epoch == self.project_epoch
                            && k.execution_lineage == self.execution_lineage
                            && k.script == *script
                            && cp.event_count == restored_event_count
                    })
                {
                    self.script_visit = key.script_visit;
                    self.active_script = Some(script.clone());
                    self.last_recorded_line = Some(key.line);
                    self.last_recorded_event_count = Some(restored_event_count);
                }
            }
            return;
        }

        if !from_memory_history {
            // External disk save slot load can come from an arbitrary playthrough or branch.
            self.entries.clear();
            self.order.clear();
            self.shared_history_records.clear();
            self.last_record_links = Arc::from([]);
            self.execution_lineage = self.execution_lineage.wrapping_add(1).max(1);
            self.script_visit = self.script_visit.wrapping_add(1).max(1);
            self.active_script = restored_script;
            self.last_recorded_line = None;
            self.last_recorded_event_count = Some(restored_event_count);
            self.max_recorded_event_count = 0;
            self.last_recorded_anchor = None;
            self.lineage_chain_verified = true;
            return;
        }

        // In-memory history / choice rollback: purge all future checkpoints after `restored_event_count`
        // (and any checkpoint incompatible with the restored replay journal) and promote surviving
        // ancestor checkpoints onto a fresh `execution_lineage`.
        self.truncate_future_and_fork_lineage(
            restored_event_count,
            runtime.replay.as_ref(),
            restored_script,
        );
    }

    pub(crate) fn truncate_future_and_fork_lineage(
        &mut self,
        restored_event_count: u64,
        live_replay: Option<&crate::script::replay::ReplayJournal>,
        restored_script: Option<String>,
    ) {
        let next_lineage = self.execution_lineage.wrapping_add(1).max(1);
        let prev_lineage = self.execution_lineage;
        let epoch = self.project_epoch;
        let mut promoted_entries = BTreeMap::new();
        let mut promoted_order = VecDeque::new();
        let mut latest_visit = self.script_visit.max(1);
        let mut latest_line = None;
        let mut max_ev = 0u64;
        let mut latest_anchor: Option<crate::script::replay::ReplayAnchor> = None;
        let mut chain_verified = true;

        while let Some(mut key) = self.order.pop_front() {
            let Some(mut cp) = self.entries.remove(&key) else {
                continue;
            };
            let keep = key.project_epoch == epoch
                && key.execution_lineage == prev_lineage
                && cp.event_count <= restored_event_count
                && replay_lineage_compatible(live_replay, &cp);
            if keep {
                key.execution_lineage = next_lineage;
                cp.execution_lineage = next_lineage;
                max_ev = max_ev.max(cp.event_count);
                let cp_anchor = cp.replay_anchor.as_ref().cloned().or_else(|| {
                    cp.save
                        .replay
                        .as_ref()
                        .map(crate::script::replay::ReplayJournal::anchor)
                });
                if let Some(anchor) = cp_anchor {
                    if latest_anchor
                        .as_ref()
                        .is_none_or(|prev| anchor.event_index >= prev.event_index)
                    {
                        latest_anchor = Some(anchor);
                    } else {
                        chain_verified = false;
                    }
                }
                if restored_script.as_deref() == Some(key.script.as_str()) {
                    latest_visit = key.script_visit;
                    latest_line = Some(key.line);
                }
                promoted_entries.insert(key.clone(), cp);
                promoted_order.push_back(key);
            }
        }

        self.execution_lineage = next_lineage;
        self.entries = promoted_entries;
        self.order = promoted_order;
        self.max_recorded_event_count = max_ev;
        self.last_recorded_anchor = latest_anchor;
        self.lineage_chain_verified = chain_verified
            && (self.entries.is_empty()
                || live_replay.is_some_and(|live| {
                    self.last_recorded_anchor
                        .as_ref()
                        .is_some_and(|last| live.matches_anchor(last))
                }));
        if let Some(script) = restored_script {
            if self.active_script.as_deref() != Some(script.as_str()) {
                latest_visit = latest_visit.wrapping_add(1).max(1);
            }
            self.active_script = Some(script);
        }
        self.script_visit = latest_visit;
        self.last_recorded_line = latest_line;
        self.last_recorded_event_count = Some(restored_event_count);
        self.gc_shared_history_records();
    }

    fn gc_shared_history_records(&mut self) {
        if self.shared_history_records.len() <= MAX_HOST_CHECKPOINT_RETAINED_RECORDS
            && !self.entries.is_empty()
        {
            return;
        }
        let mut referenced = std::collections::BTreeSet::new();
        for cp in self.entries.values() {
            referenced.extend(cp.record_links.iter().map(|(id, _)| *id));
        }
        self.shared_history_records
            .retain(|id, _| referenced.contains(id));
    }

    pub(crate) fn is_fresh(
        &self,
        vfs: &HdpVfs,
        project_epoch: u64,
        requested_overlay: &VfsOverlay,
        target_script: &str,
    ) -> bool {
        if !self.initialized || self.project_epoch != project_epoch {
            return false;
        }
        if self.root != vfs.root_path() {
            return false;
        }
        if self.overlay != *requested_overlay || *vfs.overlay() != *requested_overlay {
            return false;
        }
        if HdpVfs::script_root_prefix(target_script) != self.script_root_prefix {
            return false;
        }
        let current_digests = vfs.project_script_and_settings_digests(target_script);
        if self.source_digests != current_digests {
            return false;
        }
        if !self.source_digests.contains_key(target_script)
            && !requested_overlay.files.contains_key(target_script)
        {
            return self
                .entries
                .keys()
                .any(|k| k.project_epoch == project_epoch && k.script == target_script);
        }
        true
    }

    fn prepare_record_slot(
        &mut self,
        vfs: &HdpVfs,
        project_epoch: u64,
        script: &str,
        line: usize,
        event_count: u64,
        live_replay: Option<&crate::script::replay::ReplayJournal>,
    ) -> CheckpointKey {
        if !self.initialized
            || self.project_epoch != project_epoch
            || self.root != vfs.root_path()
            || self.overlay != *vfs.overlay()
            || HdpVfs::script_root_prefix(script) != self.script_root_prefix
        {
            self.reset_for_vfs(vfs, project_epoch, Some(script));
        }

        // Cross-script navigation / re-entry bumps `script_visit` so re-entering a script later
        // in the story never collides with an earlier visit's `(script, line)` checkpoints.
        if self.active_script.as_deref() != Some(script) {
            self.active_script = Some(script.to_owned());
            self.script_visit = self.script_visit.wrapping_add(1).max(1);
            self.last_recorded_line = None;
        } else if let (Some(prev_line), Some(prev_ev)) =
            (self.last_recorded_line, self.last_recorded_event_count)
            && event_count > prev_ev
            && line <= prev_line
        {
            // Forward execution looped backward to an earlier/same line in the same script.
            self.script_visit = self.script_visit.wrapping_add(1).max(1);
        }

        let probe_key = CheckpointKey {
            project_epoch: self.project_epoch,
            execution_lineage: self.execution_lineage,
            script_visit: self.script_visit,
            script: script.to_owned(),
            line,
        };

        // Fast path: on strictly monotonic forward progression where `event_count`
        // exceeds all cached entries and `live_replay` extends the last verified
        // anchor in O(1), every cached ancestor is guaranteed compatible by prefix
        // transitivity — skip scanning all K cached entries.
        let monotonic_forward = self.entries.is_empty()
            || (self.lineage_chain_verified
                && event_count > self.max_recorded_event_count
                && fast_lineage_extends(live_replay, self.last_recorded_anchor.as_ref()));

        if !monotonic_forward {
            // Check if this exact `(script, line)` is already cached at the identical
            // `(event_count, replay_anchor)` (e.g. re-settling after a non-diverging host
            // fast-jump backward). If NOT, and there exist cached checkpoints at
            // `cp.event_count >= event_count` (or incompatible replay lineage), execution
            // has branched onto a new timeline — purge all diverged future checkpoints!
            let exact_existing_match = self.entries.get(&probe_key).is_some_and(|existing| {
                existing.event_count == event_count
                    && replay_lineage_compatible(live_replay, existing)
            });
            if !exact_existing_match {
                let has_future_or_diverged = self.entries.values().any(|cp| {
                    cp.project_epoch == self.project_epoch
                        && cp.execution_lineage == self.execution_lineage
                        && ((event_count > 0 && cp.event_count >= event_count)
                            || !replay_lineage_compatible(live_replay, cp))
                });
                if has_future_or_diverged {
                    let cutoff = event_count.saturating_sub(1);
                    self.truncate_future_and_fork_lineage(
                        cutoff,
                        live_replay,
                        Some(script.to_owned()),
                    );
                } else if live_replay.is_some() {
                    // Full scan just verified all surviving entries are compatible prefixes of
                    // `live_replay` with event_count < current `event_count`.
                    self.lineage_chain_verified = true;
                }
            }
        }

        self.last_recorded_line = Some(line);
        self.last_recorded_event_count = Some(event_count);

        CheckpointKey {
            project_epoch: self.project_epoch,
            execution_lineage: self.execution_lineage,
            script_visit: self.script_visit,
            script: script.to_owned(),
            line,
        }
    }

    fn insert_checkpoint(&mut self, key: CheckpointKey, mut checkpoint: CachedJumpCheckpoint) {
        checkpoint.project_epoch = key.project_epoch;
        checkpoint.execution_lineage = key.execution_lineage;
        checkpoint.script_visit = key.script_visit;
        let cp_event_count = checkpoint.event_count;
        let cp_anchor = checkpoint.replay_anchor.as_ref().cloned().or_else(|| {
            checkpoint
                .save
                .replay
                .as_ref()
                .map(crate::script::replay::ReplayJournal::anchor)
        });
        let was_empty = self.entries.is_empty();
        if self.entries.insert(key.clone(), checkpoint).is_none() {
            self.order.push_back(key);
            let mut evicted = false;
            while self.order.len() > MAX_HOST_CHECKPOINTS {
                if let Some(oldest) = self.order.pop_front() {
                    self.entries.remove(&oldest);
                    evicted = true;
                }
            }
            if evicted {
                self.gc_shared_history_records();
            }
        }
        self.max_recorded_event_count = self.max_recorded_event_count.max(cp_event_count);
        if let Some(anchor) = cp_anchor {
            if was_empty {
                self.last_recorded_anchor = Some(anchor);
                self.lineage_chain_verified = true;
            } else if self
                .last_recorded_anchor
                .as_ref()
                .is_none_or(|prev| anchor.event_index >= prev.event_index)
            {
                self.last_recorded_anchor = Some(anchor);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn record(
        &mut self,
        vfs: &HdpVfs,
        script: &str,
        line: usize,
        checkpoint: CachedJumpCheckpoint,
    ) {
        let epoch = self.project_epoch;
        self.record_for_epoch(vfs, epoch, script, line, None, checkpoint);
    }

    #[cfg(test)]
    pub(crate) fn record_for_epoch(
        &mut self,
        vfs: &HdpVfs,
        project_epoch: u64,
        script: &str,
        line: usize,
        live_replay: Option<&crate::script::replay::ReplayJournal>,
        checkpoint: CachedJumpCheckpoint,
    ) {
        if line == 0 || script.is_empty() {
            return;
        }
        let key = self.prepare_record_slot(
            vfs,
            project_epoch,
            script,
            line,
            checkpoint.event_count,
            live_replay,
        );
        self.insert_checkpoint(key, checkpoint);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_from_history(
        &mut self,
        vfs: &HdpVfs,
        script: &str,
        line: usize,
        event_count: u64,
        live_replay: Option<&crate::script::replay::ReplayJournal>,
        save: Arc<crate::state::SaveGameData>,
        dialogue_entries: &[crate::state::DialogueSnapshot],
        history_records: &[crate::state::HistoryRecord],
        seek_points_slice: &[Arc<crate::state::SaveGameData>],
        provenance_map: BTreeMap<
            crate::stage_inspect::StageInspectTarget,
            crate::stage_inspect::StageProvenance,
        >,
    ) {
        if line == 0 || script.is_empty() {
            return;
        }
        let epoch = self.project_epoch;
        let key = self.prepare_record_slot(vfs, epoch, script, line, event_count, live_replay);

        // Deduplicate history record text/metadata by `HistoryRecord.id` while storing per-checkpoint
        // `(id, Option<Arc<SaveGameData>>)` links so seek-point cursor rebasing past 64 points
        // preserves exact `seek_cursor` alignment for both older and newer checkpoints.
        let aligned_prefix = dialogue_entries.len().min(history_records.len());
        let mut links = Vec::with_capacity(history_records.len());
        for (idx, rec) in history_records.iter().enumerate() {
            links.push((rec.id, rec.checkpoint.clone()));
            let entry_ref = (idx < aligned_prefix).then(|| &dialogue_entries[idx]);
            self.shared_history_records
                .entry(rec.id)
                .and_modify(|(stored_entry, _stored_rec)| {
                    if let Some(latest_entry) = entry_ref
                        && stored_entry.as_ref() != Some(latest_entry)
                    {
                        *stored_entry = Some(latest_entry.clone());
                    }
                })
                .or_insert_with(|| {
                    let mut base_rec = rec.clone();
                    base_rec.checkpoint = None;
                    (entry_ref.cloned(), base_rec)
                });
        }
        let record_links = if self.last_record_links.len() == links.len()
            && self
                .last_record_links
                .iter()
                .zip(links.iter())
                .all(|((id_a, cp_a), (id_b, cp_b))| {
                    id_a == id_b && opt_save_arc_ptr_eq(cp_a, cp_b)
                })
        {
            Arc::clone(&self.last_record_links)
        } else {
            let arc: Arc<[RecordCheckpointLink]> = Arc::from(links);
            self.last_record_links = Arc::clone(&arc);
            arc
        };
        let extra_tail_entries: Arc<[crate::state::DialogueSnapshot]> =
            if dialogue_entries.len() > aligned_prefix {
                Arc::from(&dialogue_entries[aligned_prefix..])
            } else {
                Arc::from([])
            };

        let seek_points = if self.last_seek_points.len() == seek_points_slice.len()
            && self
                .last_seek_points
                .iter()
                .zip(seek_points_slice.iter())
                .all(|(a, b)| Arc::ptr_eq(a, b))
        {
            Arc::clone(&self.last_seek_points)
        } else {
            let arc: Arc<[Arc<crate::state::SaveGameData>]> = Arc::from(seek_points_slice);
            self.last_seek_points = Arc::clone(&arc);
            arc
        };

        let provenance = if *self.last_provenance == provenance_map {
            Arc::clone(&self.last_provenance)
        } else {
            let arc = Arc::new(provenance_map);
            self.last_provenance = Arc::clone(&arc);
            arc
        };

        let replay_anchor = live_replay
            .map(crate::script::replay::ReplayJournal::anchor)
            .or_else(|| {
                save.replay
                    .as_ref()
                    .map(crate::script::replay::ReplayJournal::anchor)
            });

        let cp = CachedJumpCheckpoint {
            save,
            record_links,
            extra_tail_entries,
            seek_points,
            provenance,
            project_epoch: key.project_epoch,
            execution_lineage: key.execution_lineage,
            script_visit: key.script_visit,
            event_count,
            replay_anchor,
        };
        self.insert_checkpoint(key, cp);
        if self.shared_history_records.len() > MAX_HOST_CHECKPOINT_RETAINED_RECORDS {
            self.gc_shared_history_records();
        }
    }

    /// Find the checkpoint in `script` on the active `(project_epoch, execution_lineage, script_visit)`
    /// whose replay lineage matches `live_replay`, with the highest line `<= target_line`.
    pub(crate) fn best_at_or_before(
        &self,
        script: &str,
        target_line: usize,
        live_replay: Option<&crate::script::replay::ReplayJournal>,
    ) -> Option<(usize, &CachedJumpCheckpoint)> {
        let target_visit = if self.active_script.as_deref() == Some(script) {
            Some(self.script_visit)
        } else {
            self.entries
                .keys()
                .rev()
                .find(|k| {
                    k.project_epoch == self.project_epoch
                        && k.execution_lineage == self.execution_lineage
                        && k.script == script
                })
                .map(|k| k.script_visit)
        }?;

        let start = CheckpointKey {
            project_epoch: self.project_epoch,
            execution_lineage: self.execution_lineage,
            script_visit: target_visit,
            script: script.to_owned(),
            line: 0,
        };
        let end = CheckpointKey {
            project_epoch: self.project_epoch,
            execution_lineage: self.execution_lineage,
            script_visit: target_visit,
            script: script.to_owned(),
            line: target_line,
        };
        self.entries
            .range(start..=end)
            .rev()
            .find(|(k, cp)| {
                k.project_epoch == self.project_epoch
                    && k.execution_lineage == self.execution_lineage
                    && k.script_visit == target_visit
                    && k.script == script
                    && replay_lineage_compatible(live_replay, cp)
            })
            .map(|(k, cp)| (k.line, cp))
    }
}

#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RuntimeExitPolicy {
    #[default]
    ExitApplication,
    NotifyHost,
}

/// Explicit host opt-in enabling in-memory checkpoint caching for fast editor
/// line-jumping (`PlayScriptAtLine` / `RestartWithOverlayAtLine`).
///
/// Disabled by default so standalone players (including launcher-hosted
/// `hiraku-app` sessions using [`RuntimeExitPolicy::NotifyHost`]) do not record
/// host jump checkpoints on every dialogue line.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostCheckpointRecording {
    pub enabled: bool,
}

impl HostCheckpointRecording {
    pub const ENABLED: Self = Self { enabled: true };
    pub const DISABLED: Self = Self { enabled: false };
}

/// Emitted by the engine once a script- or UI-initiated `exit()` has finished
/// draining storage durability (and optional suspend capture).
#[derive(Message, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HirakuExit;

pub use HirakuExit as RuntimeExitRequested;

pub(crate) fn request_exit(
    policy: &RuntimeExitPolicy,
    drain: Option<&mut ExitDrain>,
    requests: &mut MessageWriter<HirakuExit>,
    application: &mut MessageWriter<AppExit>,
) {
    let _ = crate::storage::profile::flush();
    if let Some(drain) = drain {
        drain.request_session_exit(*policy);
        return;
    }
    requests.write(HirakuExit);
    if *policy == RuntimeExitPolicy::ExitApplication {
        application.write(AppExit::Success);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RestartState {
    #[default]
    Idle,
    Compiling,
    Applying,
    Restarted,
    /// The diagnostic has been printed through the normal script diagnostic
    /// boundary and recorded in [`RuntimeControlStatus::diagnostics`].
    /// The previous runtime remains active after a compile failure.
    Failed,
}

/// Structured diagnostic reported by host compile/reload/switch requests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeDiagnostic {
    pub path: String,
    pub span: Option<std::ops::Range<usize>>,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub message: String,
}

#[derive(Resource, Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeControlStatus {
    /// Monotonic project generation counter committed on the active runtime.
    pub project_epoch: u64,
    /// Monotonic target project/session epoch requested by the Editor/Host.
    /// Advances immediately when a project switch is dispatched (including reopening the same
    /// directory in a new session) and stays on that target epoch while the switch is pending or failed.
    pub expected_project_epoch: u64,
    /// Request ID of the most recently applied or failed `RuntimeControl` command on the runtime.
    pub control_request_id: u64,
    /// Request ID most recently allocated and dispatched by the Host IPC forwarder.
    pub dispatched_control_request_id: u64,
    /// Project epoch of the latest GPU frame presented (and SHM-uploaded if applicable) on the host viewport canvas.
    pub presented_project_epoch: u64,
    /// Monotonic sequence number of the latest GPU frame presented on the host viewport canvas.
    pub presented_frame_seq: u64,
    /// Applied `control_request_id` on the runner that produced the latest presented GPU frame.
    pub presented_request_id: u64,
    /// True while a dispatched project switch is in flight and has neither applied nor failed yet.
    pub switch_pending: bool,
    /// True when the most recent project switch failed and host/editor project identity has not yet reconciled.
    pub switch_failed: bool,
    /// Lifecycle requests can be accepted after the engine frontend is ready.
    pub ready: bool,
    pub restart: RestartState,
    pub current_script: Option<String>,
    /// 1-based line number of the currently active/paused statement in [`Self::current_script`].
    pub current_line: Option<usize>,
    /// True while a host-requested command-level seek (`PlayScriptAtLine` / `RestartWithOverlayAtLine`)
    /// is fast-forwarding toward its target line.
    pub seeking: bool,
    /// Outcome of the most recent host-requested command-level seek.
    pub seek_outcome: Option<SeekOutcome>,
    /// True while initial boot, project switch, or paused jump is still settling async I/O,
    /// GPU asset uploads, UI preparation, or finite visual transitions.
    pub settling: bool,
    /// Diagnostic reason describing what paused settling is currently waiting on (or why it timed out).
    pub settle_wait_reason: Option<String>,
    /// Structured diagnostics from the most recent host compile/reload/switch attempt.
    pub diagnostics: Vec<RuntimeDiagnostic>,
    /// Human-readable error summary when [`Self::restart`] is [`RestartState::Failed`].
    pub last_error: Option<String>,
}

impl RuntimeControlStatus {
    /// Returns the active Editor/Host session epoch (`expected_project_epoch` when non-zero,
    /// falling back to `project_epoch`). Suitable for stamping immutable UI/preview request origins.
    pub const fn editor_project_epoch(&self) -> u64 {
        if self.expected_project_epoch != 0 {
            self.expected_project_epoch
        } else {
            self.project_epoch
        }
    }

    /// True while the Editor/Host is quarantined from the Runner's previously committed project
    /// because a switch to a newer project epoch is in flight (`switch_pending`) or failed (`switch_failed`).
    pub const fn is_switch_quarantined(&self) -> bool {
        self.switch_pending
            || self.switch_failed
            || (self.expected_project_epoch != 0
                && self.project_epoch != 0
                && self.expected_project_epoch != self.project_epoch)
    }
}

struct PreparedRestartData {
    path: String,
    target_line: Option<usize>,
    requested_target_line: Option<usize>,
    program: StoryProgram,
    vfs: Arc<HdpVfs>,
    source_digests: BTreeMap<String, Option<[u8; 32]>>,
    frontend: PreparedFrontend,
    presentation: PresentationSettings,
    new_root: Option<PathBuf>,
    new_storage_root: Option<PathBuf>,
}

struct SwitchRollbackSnapshot {
    prev_epoch: u64,
    prev_vfs: Arc<HdpVfs>,
    prev_storage_root: Option<PathBuf>,
    prev_storage_base_path: PathBuf,
    prev_canvas_size: Option<UVec2>,
    prev_runtime: Arc<dyn std::any::Any + Send + Sync>,
}

struct PendingHostNavigation {
    ticket: (u64, u64),
    request_id: u64,
    target_project_epoch: u64,
    switched: bool,
    active_root: PathBuf,
    storage_root: Option<PathBuf>,
    entry_script: String,
    canvas_size: [u32; 2],
    rollback: Option<SwitchRollbackSnapshot>,
}

#[derive(Resource, Default)]
struct PendingHostNavigationState(Option<PendingHostNavigation>);

struct RestartFailure {
    rendered: String,
    diagnostics: Vec<RuntimeDiagnostic>,
}

type PreparedRestart = Result<PreparedRestartData, RestartFailure>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct DesiredProjectSwitch {
    request_id: u64,
    project_epoch: u64,
    root: PathBuf,
    storage_root: Option<PathBuf>,
}

#[derive(Clone, Debug)]
struct QueuedControl {
    request_id: u64,
    project_epoch: u64,
    control: RuntimeControl,
}

struct RunningCompile {
    request_id: u64,
    project_epoch: u64,
    desired_switch: Option<DesiredProjectSwitch>,
    task: StorageTask<PreparedRestart>,
}

#[derive(Resource)]
struct RestartTask {
    committed_project_epoch: u64,
    committed_storage_root: Option<PathBuf>,
    next_auto_request_id: u64,
    running: Option<RunningCompile>,
    queued: Option<QueuedControl>,
    /// Preserved across in-flight async compiles until `finalize_host_navigation` commits VFS,
    /// storage, frontend, and installed `StoryRuntime` for this switch.
    desired_project: Option<DesiredProjectSwitch>,
    /// Baseline snapshot of the last committed project preserved whenever an uncommitted switch B
    /// is superseded by a newer switch C before B's `StoryRuntime` finished installing.
    uncommitted_rollback: Option<SwitchRollbackSnapshot>,
}

impl Default for RestartTask {
    fn default() -> Self {
        Self {
            committed_project_epoch: 1,
            committed_storage_root: None,
            next_auto_request_id: 1,
            running: None,
            queued: None,
            desired_project: None,
            uncommitted_rollback: None,
        }
    }
}

impl RestartTask {
    fn clear(&mut self) {
        self.running = None;
        self.queued = None;
        self.desired_project = None;
        self.uncommitted_rollback = None;
    }

    fn has_pending(&self) -> bool {
        self.queued.is_some()
    }

    fn latest_target_epoch(&self) -> u64 {
        self.desired_project
            .as_ref()
            .map_or(self.committed_project_epoch, |d| d.project_epoch)
    }

    fn enqueue(&mut self, request: RuntimeControl) -> bool {
        self.enqueue_tagged(None, None, request)
    }

    fn enqueue_tagged(
        &mut self,
        explicit_request_id: Option<u64>,
        explicit_project_epoch: Option<u64>,
        request: RuntimeControl,
    ) -> bool {
        let latest_epoch = self.latest_target_epoch();
        let is_switch = matches!(
            request,
            RuntimeControl::SwitchProject(_) | RuntimeControl::SwitchProjectWithStorage { .. }
        );

        // Reject invalid zero epochs, stale-epoch switches, and require EXACT epoch equality for
        // all explicitly tagged non-switch controls (P0-A: prevents a delayed post-failure control
        // or zero-epoch IPC payload from committing an orphaned epoch!).
        if let Some(ep) = explicit_project_epoch {
            if ep == 0 {
                return false;
            }
            if is_switch {
                if ep < latest_epoch {
                    return false;
                }
            } else if ep != latest_epoch {
                return false;
            }
        }

        let request_id = explicit_request_id
            .filter(|&id| id > 0)
            .unwrap_or_else(|| {
                let id = self.next_auto_request_id;
                self.next_auto_request_id = self.next_auto_request_id.saturating_add(1);
                id
            });
        self.next_auto_request_id = self
            .next_auto_request_id
            .max(request_id.saturating_add(1));

        let project_epoch = match &request {
            RuntimeControl::SwitchProject(root) => {
                let ep = explicit_project_epoch
                    .filter(|&ep| ep > 0)
                    .unwrap_or_else(|| latest_epoch.saturating_add(1));
                self.desired_project = Some(DesiredProjectSwitch {
                    request_id,
                    project_epoch: ep,
                    root: root.clone(),
                    storage_root: None,
                });
                ep
            }
            RuntimeControl::SwitchProjectWithStorage { root, storage_root } => {
                let ep = explicit_project_epoch
                    .filter(|&ep| ep > 0)
                    .unwrap_or_else(|| latest_epoch.saturating_add(1));
                self.desired_project = Some(DesiredProjectSwitch {
                    request_id,
                    project_epoch: ep,
                    root: root.clone(),
                    storage_root: storage_root.clone(),
                });
                ep
            }
            _ => latest_epoch,
        };

        self.queued = Some(QueuedControl {
            request_id,
            project_epoch,
            control: request,
        });
        true
    }
}

pub(crate) fn install(app: &mut App) {
    exit::install(app);
    app.add_message::<RuntimeControl>()
        .add_message::<TaggedRuntimeControl>()
        .add_message::<RuntimeStepFrame>()
        .add_message::<RuntimeProjectSwitchEvent>()
        .add_message::<HirakuExit>()
        .init_resource::<RuntimeExitPolicy>()
        .init_resource::<HostCheckpointRecording>()
        .init_resource::<RuntimeControlStatus>()
        .init_resource::<HostSeekTarget>()
        .init_resource::<HostCheckpointCache>()
        .init_resource::<RestartTask>()
        .init_resource::<PendingHostNavigationState>()
        .add_systems(
            Update,
            process_control
                .in_set(crate::RuntimePhase::Dispatch)
                .before(process_script_commands),
        )
        .add_systems(
            Update,
            finalize_host_navigation
                .in_set(crate::RuntimePhase::Dispatch)
                .after(process_script_commands),
        )
        .add_systems(
            Update,
            report_current_script
                .in_set(crate::RuntimePhase::Reconcile)
                .before(crate::scene::update_builtin_ui_models),
        );
}

pub(crate) fn clear_session_world(world: &mut World) {
    exit::clear_world(world);
    if let Some(mut status) = world.get_resource_mut::<RuntimeControlStatus>() {
        *status = RuntimeControlStatus::default();
    }
    if let Some(mut seek) = world.get_resource_mut::<HostSeekTarget>() {
        *seek = HostSeekTarget::default();
    }
    if let Some(mut cache) = world.get_resource_mut::<HostCheckpointCache>() {
        *cache = HostCheckpointCache::default();
    }
    if let Some(mut task) = world.get_resource_mut::<RestartTask>() {
        *task = RestartTask::default();
    }
    if let Some(mut nav) = world.get_resource_mut::<PendingHostNavigationState>() {
        nav.0 = None;
    }
    if let Some(mut preview_cache) =
        world.get_resource_mut::<crate::scene::save_preview::SavePreviewCache>()
    {
        preview_cache.clear();
    }
}

#[cfg(test)]
fn compile_request(current: &HdpVfs, request: RuntimeControl) -> PreparedRestart {
    compile_request_with_switch(current, request, None)
}

fn compile_request_with_switch(
    current: &HdpVfs,
    request: RuntimeControl,
    pending_switch: Option<(PathBuf, Option<PathBuf>)>,
) -> PreparedRestart {
    // Build in isolation. Old workers and failed restarts retain the running source snapshot.
    // If an earlier `SwitchProject` / `SwitchProjectWithStorage` coalesced with a subsequent
    // request, rebase onto the switched root & storage first so project switches are never lost.
    let switched_base = pending_switch
        .as_ref()
        .map(|(root, _)| current.with_root(root.clone()));
    let base = switched_base.as_ref().unwrap_or(current);

    let (vfs, target_override, target_line, req_root, req_storage_root) = match request {
        RuntimeControl::RestartSavedProject => {
            let vfs = base.with_overlay(VfsOverlay::default());
            (vfs, None, None, None, None)
        }
        RuntimeControl::SwitchProject(root) => {
            (current.with_root(root.clone()), None, None, Some(root), None)
        }
        RuntimeControl::SwitchProjectWithStorage { root, storage_root } => {
            (current.with_root(root.clone()), None, None, Some(root), storage_root)
        }
        RuntimeControl::PlayScript { path } => {
            let vfs = base.with_overlay(VfsOverlay::default());
            (vfs, Some(path), None, None, None)
        }
        RuntimeControl::PlayScriptAtLine { path, line } => {
            let vfs = base.with_overlay(VfsOverlay::default());
            (vfs, Some(path), Some(line), None, None)
        }
        RuntimeControl::RestartWithOverlay {
            overlay,
            entry_script,
        } => {
            let vfs = base.with_overlay(overlay);
            (vfs, entry_script, None, None, None)
        }
        RuntimeControl::RestartWithOverlayAtLine {
            overlay,
            entry_script,
            target_line,
        } => {
            let vfs = base.with_overlay(overlay);
            (vfs, entry_script, target_line, None, None)
        }
    };

    let (new_root, new_storage_root) = if req_root.is_some() {
        (req_root, req_storage_root)
    } else if let Some((switch_root, switch_storage)) = pending_switch {
        (Some(switch_root), switch_storage)
    } else {
        (None, None)
    };

    // Single-snapshot compile consistency: capture `settings.hson`, `.hiraku/bytecode.bhson`,
    // and all `.hks` files ONCE so startup resolution, dependency freshness digests, HKS/bundle
    // compilation, and frontend preparation all consume identical immutable byte slices!
    let (path, compile_snapshot) = vfs
        .capture_compile_snapshot(target_override.as_deref())
        .map_err(|error| {
            let msg = error.to_string();
            RestartFailure {
                rendered: msg.clone(),
                diagnostics: vec![RuntimeDiagnostic {
                    path: vfs.settings_path().to_string(),
                    span: None,
                    line: None,
                    column: None,
                    message: msg,
                }],
            }
        })?;

    let source_digests = compile_snapshot.source_digests();
    vfs.scripts
        .seed_from_compile_snapshot(&compile_snapshot)
        .map_err(|rendered| RestartFailure {
            rendered: rendered.clone(),
            diagnostics: vec![RuntimeDiagnostic {
                path: path.clone(),
                span: None,
                line: None,
                column: None,
                message: rendered,
            }],
        })?;

    let pinned_vfs = vfs.with_pinned_settings_bytes(compile_snapshot.settings_bytes);

    let program = crate::script::project::compile_story_program_detailed(&pinned_vfs, &path)
        .map_err(|(rendered, diagnostics)| RestartFailure {
            rendered,
            diagnostics,
        })?;

    let effective_storage_for_frontend = new_storage_root
        .as_deref()
        .or_else(|| new_root.as_deref());
    let frontend = crate::scene::frontend::prepare_from_vfs_with_storage(
        &pinned_vfs,
        effective_storage_for_frontend,
    );
    let presentation = pinned_vfs.presentation_settings().unwrap_or_default();

    Ok(PreparedRestartData {
        path,
        target_line: target_line.filter(|&l| l > 1),
        requested_target_line: target_line.filter(|&l| l >= 1),
        program,
        vfs: vfs.into(),
        source_digests,
        frontend,
        presentation,
        new_root,
        new_storage_root,
    })
}

#[cfg(test)]
fn compile_restart(current: &HdpVfs) -> Result<(String, StoryProgram, Arc<HdpVfs>), String> {
    compile_request(current, RuntimeControl::RestartSavedProject)
        .map(|data| (data.path, data.program, data.vfs))
        .map_err(|err| err.rendered)
}

#[derive(SystemParam)]
struct ReloadWorldContext<'w, 's> {
    commands: Commands<'w, 's>,
    asset_server: Res<'w, AssetServer>,
    #[cfg(not(target_os = "android"))]
    dynamic_root: Option<Res<'w, crate::vfs::DynamicAssetRoot>>,
    config: Option<ResMut<'w, RuntimeLaunchConfig>>,
    canvas: Option<ResMut<'w, HirakuCanvas>>,
    extended: Option<ResMut<'w, crate::display::ExtendedCanvas>>,
    design_size: Option<ResMut<'w, crate::display::DesignCanvasSize>>,
    images: Option<ResMut<'w, Assets<Image>>>,
    render_device: Option<Res<'w, bevy::render::renderer::RenderDevice>>,
    world_cameras: Query<
        'w,
        's,
        (
            Entity,
            &'static mut Projection,
            &'static mut WorldCamera3d,
            &'static mut bevy::camera::RenderTarget,
            &'static mut Camera,
        ),
        (With<WorldCamera>, Without<crate::display::CompositeCamera>),
    >,
    composite_cameras: Query<
        'w,
        's,
        (
            &'static mut bevy::camera::RenderTarget,
            &'static mut Projection,
        ),
        (With<crate::display::CompositeCamera>, Without<WorldCamera>),
    >,
    composite_sprites: Query<
        'w,
        's,
        (&'static mut Sprite, &'static mut Transform),
        (Without<WorldCamera>, Without<crate::display::CompositeCamera>),
    >,
    frontend_state: Option<ResMut<'w, FrontendState>>,
    preview_cache: Option<ResMut<'w, crate::scene::save_preview::SavePreviewCache>>,
    models: Option<ResMut<'w, crate::ui::UiModels>>,
    dependencies: Option<ResMut<'w, crate::dependencies::ScriptDependencies>>,
    textures: Option<ResMut<'w, TextureCatalog>>,
    effects: Option<ResMut<'w, crate::effect::catalog::EffectCatalog>>,
    shaders: Option<ResMut<'w, Assets<Shader>>>,
    audio: Option<ResMut<'w, AudioCatalog>>,
    movies: Option<ResMut<'w, MovieCatalog>>,
    terms: Option<ResMut<'w, TermCatalog>>,
    characters: Option<ResMut<'w, CharacterCatalog>>,
    localization: Option<ResMut<'w, crate::localization::Localization>>,
    user_settings: Option<ResMut<'w, crate::storage::UserSettings>>,
    blend_space: Option<ResMut<'w, crate::BlendSpace>>,
    rendering: Option<ResMut<'w, crate::RenderingSettings>>,
    printer: Option<ResMut<'w, crate::vfs::settings::PrinterSettings>>,
    ui_fonts: Option<ResMut<'w, UiFonts>>,
    stage_snapshot: Option<ResMut<'w, crate::stage_inspect::StageInspectSnapshot>>,
}

#[allow(clippy::too_many_arguments)]
fn process_control(
    mut requests: MessageReader<RuntimeControl>,
    (mut tagged_requests, mut step_requests, mut switch_events): (
        Option<MessageReader<TaggedRuntimeControl>>,
        Option<MessageReader<RuntimeStepFrame>>,
        Option<MessageWriter<RuntimeProjectSwitchEvent>>,
    ),
    mut vfs: ResMut<VfsResource>,
    mut task: ResMut<RestartTask>,
    mut status: ResMut<RuntimeControlStatus>,
    mut host_seek: ResMut<HostSeekTarget>,
    mut checkpoint_cache: ResMut<HostCheckpointCache>,
    mut runtime: ResMut<ScriptRuntimeState>,
    screen_state: Option<Res<crate::ui::ScreenUiState>>,
    choice_state: Option<Res<crate::scene::SceneChoiceState>>,
    mut queue: Option<ResMut<PendingScriptCommands>>,
    mut redraw: crate::redraw::Redraw,
    exit: Option<Res<ExitDrain>>,
    (host_pause, scene_clock, mut stage_provenance, mut stage_overrides, mut boot_state, mut pending_nav): (
        Option<Res<crate::stage_inspect::HostPauseState>>,
        Option<Res<Time<crate::scene::clock::SceneClock>>>,
        Option<ResMut<crate::stage_inspect::StageProvenanceTable>>,
        Option<ResMut<crate::stage_inspect::StageOverrideState>>,
        Option<ResMut<crate::BootRuntimeState>>,
        Option<ResMut<PendingHostNavigationState>>,
    ),
    mut reload: ReloadWorldContext,
) {
    if exit.as_ref().is_some_and(|exit| exit.is_pending()) {
        requests.clear();
        if let Some(tagged) = tagged_requests.as_mut() {
            tagged.clear();
        }
        if let Some(steps) = step_requests.as_mut() {
            steps.clear();
        }
        task.clear();
        return;
    }

    if task.committed_storage_root.is_none()
        && let Some(cfg) = reload.config.as_deref()
    {
        task.committed_storage_root.clone_from(&cfg.storage_root);
    }
    if status.project_epoch == 0 {
        status.project_epoch = task.committed_project_epoch;
    }

    // Always drain `TaggedRuntimeControl` and `RuntimeControl` into `RestartTask` every frame —
    // even before `FrontendState` finishes startup initialization or while an async `StorageTask`
    // compile is in flight — so project switches and rapid jump requests never expire or get dropped.
    if let Some(tagged) = tagged_requests.as_mut() {
        for req in tagged.read().cloned() {
            task.enqueue_tagged(Some(req.request_id), req.project_epoch, req.control);
        }
    }
    for req in requests.read().cloned() {
        task.enqueue(req);
    }
    status.expected_project_epoch = task.latest_target_epoch();
    if task.desired_project.is_some() {
        status.switch_pending = true;
        status.switch_failed = false;
    }

    // P0-B: If a newer project switch C (`latest_target_epoch > nav.target_project_epoch`) arrived
    // while an older switch B's host navigation was still deferred/uncommitted, cancel B's queued
    // `Navigate` immediately so B can never install while C is compiling, preserve A's rollback
    // baseline in `task.uncommitted_rollback`, and emit terminal `Failed` (superseded) for B!
    if let Some(pnav) = pending_nav.as_deref_mut()
        && pnav
            .0
            .as_ref()
            .is_some_and(|nav| task.latest_target_epoch() > nav.target_project_epoch)
        && let Some(superseded_nav) = pnav.0.take()
    {
        if let Some(q) = queue.as_deref_mut() {
            q.cancel_host_navigations();
        }
        if task.uncommitted_rollback.is_none() {
            task.uncommitted_rollback = superseded_nav.rollback;
        }
        if superseded_nav.switched
            && let Some(events) = switch_events.as_mut()
        {
            let active_root = task
                .uncommitted_rollback
                .as_ref()
                .map_or_else(|| vfs.0.root_path().to_path_buf(), |rb| rb.prev_vfs.root_path().to_path_buf());
            events.write(RuntimeProjectSwitchEvent::Failed {
                request_id: superseded_nav.request_id,
                failed_project_epoch: superseded_nav.target_project_epoch,
                active_project_epoch: task.committed_project_epoch,
                active_root,
                active_storage_root: task.committed_storage_root.clone(),
                error: format!(
                    "Project switch superseded by newer project epoch {}",
                    task.latest_target_epoch()
                ),
                diagnostics: Vec::new(),
            });
        }
    }

    let is_paused = is_host_paused(&host_pause, &scene_clock);

    // Handle explicit single-frame / single-line step requests while paused at a line barrier.
    // Accumulate multiple `RuntimeStepFrame` messages into `pending_step_lines` so N queued steps
    // advance N barrier lines across frames instead of collapsing into a single step.
    if let Some(steps) = step_requests.as_mut() {
        let step_count = steps.read().count() as u32;
        if step_count > 0 && is_paused && !task.has_pending() && task.running.is_none() {
            host_seek.pending_step_lines = host_seek.pending_step_lines.saturating_add(step_count);
        }
    }
    if !is_paused || task.has_pending() || task.running.is_some() {
        host_seek.pending_step_lines = 0;
    } else if host_seek.pending_step_lines > 0 {
        if let Some(story) = runtime.story_mut()
            && story.paused_barrier_reached()
            && let Some((script, next_line)) = story.advance_paused_line_barrier()
        {
            host_seek.pending_step_lines -= 1;
            host_seek.paused_barrier = Some(PausedLineBarrier {
                target_script: script,
                target_line: next_line,
            });
            redraw.request();
        } else if runtime
            .story()
            .is_some_and(|s| s.has_executions() && !s.has_interactive_boundary())
        {
            redraw.request();
        } else {
            host_seek.pending_step_lines = 0;
        }
    }

    let (true, Some(queue)) = (reload.frontend_state.is_some(), queue.as_deref_mut()) else {
        if task.has_pending() || task.desired_project.is_some() {
            if let Some(boot) = boot_state.as_deref_mut() {
                boot.finished = true;
            }
            status.settling = true;
            redraw.request();
        }
        return;
    };

    let mut forced_fallback = host_seek.fallback_request.take();
    if runtime.host_checkpoint_load_failed {
        runtime.host_checkpoint_load_failed = false;
        if forced_fallback.is_none() {
            forced_fallback = checkpoint_cache.pending_fallback.take();
        }
    } else if !runtime.restore_pending && runtime.host_checkpoint_load_pending.is_none() {
        checkpoint_cache.pending_fallback = None;
    }
    if forced_fallback.is_some() {
        checkpoint_cache.clear();
        host_seek.current = None;
        host_seek.pending_exact_restore = None;
        host_seek.fast_jump_active = false;
        host_seek.fast_jump_ack_frame = false;
    }

    // Helper to launch the next queued request when no compile task is currently active.
    let try_start_queued = |task: &mut RestartTask,
                            fallback: Option<RuntimeControl>,
                            vfs: &VfsResource,
                            runtime: &mut ScriptRuntimeState,
                            checkpoint_cache: &mut HostCheckpointCache,
                            host_seek: &mut HostSeekTarget,
                            status: &mut RuntimeControlStatus,
                            boot_state: &mut Option<ResMut<crate::BootRuntimeState>>,
                            stage_overrides: &mut Option<
        ResMut<crate::stage_inspect::StageOverrideState>,
    >,
                            stage_provenance: &mut Option<
        ResMut<crate::stage_inspect::StageProvenanceTable>,
    >,
                            redraw: &mut crate::redraw::Redraw| {
        if task.running.is_some() {
            if task.queued.is_none()
                && let Some(fb) = fallback
            {
                task.enqueue(fb);
            }
            return;
        }
        let next_queued = task.queued.take().or_else(|| {
            fallback.map(|control| QueuedControl {
                request_id: status.control_request_id.max(1),
                project_epoch: task.latest_target_epoch(),
                control,
            })
        });
        let Some(queued) = next_queued else {
            return;
        };
        // CRITICAL (P0-1): Clone `desired_project` instead of `.take()`ing it before async compile!
        // `desired_project` remains authoritative until `apply_compilation` commits VFS/storage/frontend.
        let desired_switch = task.desired_project.clone();
        if let Some(boot) = boot_state.as_deref_mut() {
            boot.finished = true;
        }
        if let Some(ovr) = stage_overrides.as_deref_mut() {
            ovr.clear_all();
        }
        let tried_fast_jump = if desired_switch.is_none() {
            try_fast_line_jump(
                &queued.control,
                queued.request_id,
                queued.project_epoch,
                &vfs.0,
                runtime,
                screen_state.as_deref(),
                choice_state.as_deref(),
                checkpoint_cache,
                host_seek,
                status,
                is_paused,
                stage_provenance.as_deref_mut(),
                redraw,
            )
        } else {
            false
        };
        if !tried_fast_jump {
            checkpoint_cache.clear();
            host_seek.current = None;
            host_seek.pending_exact_restore = None;
            host_seek.fallback_request = None;
            host_seek.fast_jump_active = false;
            host_seek.fast_jump_ack_frame = false;
            host_seek.paused_barrier = None;
            host_seek.pending_step_lines = 0;
            host_seek.last_outcome = None;
            if is_paused {
                host_seek.arm_paused_settle();
            }
            let vfs_snapshot = vfs.0.clone();
            let switch_for_worker = desired_switch
                .as_ref()
                .map(|sw| (sw.root.clone(), sw.storage_root.clone()));
            let request = queued.control;
            let worker = StorageTask::spawn(async move {
                Ok(compile_request_with_switch(
                    &vfs_snapshot,
                    request,
                    switch_for_worker,
                ))
            });
            task.running = Some(RunningCompile {
                request_id: queued.request_id,
                project_epoch: queued.project_epoch,
                desired_switch,
                task: worker,
            });
            status.restart = RestartState::Compiling;
            status.seek_outcome = None;
            status.settling = true;
            status.last_error = None;
        }
    };

    try_start_queued(
        &mut task,
        forced_fallback,
        &vfs,
        &mut runtime,
        &mut checkpoint_cache,
        &mut host_seek,
        &mut status,
        &mut boot_state,
        &mut stage_overrides,
        &mut stage_provenance,
        &mut redraw,
    );

    let Some(running_ref) = task.running.as_mut() else {
        return;
    };
    if !hiraku_storage::has_runtime_waker() {
        redraw.request();
    }
    let Some(outer) = running_ref.task.take() else {
        return;
    };
    let completed = task.running.take().expect("checked active running compile");

    // If a newer request arrived while this compile was in flight, supersede the stale compile
    // immediately and launch the latest queued request (inheriting any uncommitted `desired_project`!)
    // without flashing the outdated result.
    if task.has_pending() {
        try_start_queued(
            &mut task,
            None,
            &vfs,
            &mut runtime,
            &mut checkpoint_cache,
            &mut host_seek,
            &mut status,
            &mut boot_state,
            &mut stage_overrides,
            &mut stage_provenance,
            &mut redraw,
        );
        redraw.request();
        return;
    }

    let result = match outer {
        Ok(inner) => inner,
        Err(err) => Err(RestartFailure {
            rendered: err.clone(),
            diagnostics: vec![RuntimeDiagnostic {
                path: String::new(),
                span: None,
                line: None,
                column: None,
                message: err,
            }],
        }),
    };

    let existing_uncommitted = pending_nav.as_deref_mut().and_then(|pn| pn.0.take());
    let inherited_switched = existing_uncommitted
        .as_ref()
        .is_some_and(|nav| nav.switched)
        || task.uncommitted_rollback.is_some();
    let existing_rollback = existing_uncommitted
        .and_then(|nav| nav.rollback)
        .or_else(|| task.uncommitted_rollback.take());
    let prev_snapshot = SwitchRollbackSnapshot {
        prev_epoch: existing_rollback
            .as_ref()
            .map_or(task.committed_project_epoch, |rb| rb.prev_epoch),
        prev_vfs: existing_rollback
            .as_ref()
            .map_or_else(|| Arc::clone(&vfs.0), |rb| Arc::clone(&rb.prev_vfs)),
        prev_storage_root: existing_rollback
            .as_ref()
            .map_or_else(
                || task.committed_storage_root.clone(),
                |rb| rb.prev_storage_root.clone(),
            ),
        prev_storage_base_path: existing_rollback
            .as_ref()
            .map_or_else(
                crate::storage::storage_base_path,
                |rb| rb.prev_storage_base_path.clone(),
            ),
        prev_canvas_size: existing_rollback
            .as_ref()
            .and_then(|rb| rb.prev_canvas_size)
            .or_else(|| {
                reload
                    .design_size
                    .as_deref()
                    .map(|d| d.0)
                    .or_else(|| reload.extended.as_deref().map(|e| e.source.logical_size()))
                    .or_else(|| reload.config.as_deref().map(|c| c.canvas_size))
                    .or_else(|| reload.canvas.as_deref().map(|c| c.logical_size()))
            }),
        prev_runtime: existing_rollback
            .as_ref()
            .map_or_else(
                || runtime.snapshot_for_switch_rollback(),
                |rb| Arc::clone(&rb.prev_runtime),
            ),
    };
    let ticket = (completed.project_epoch, completed.request_id);

    match apply_compilation(
        result,
        ticket,
        &mut vfs,
        &mut runtime,
        queue,
        &mut status,
        &mut host_seek,
        &mut checkpoint_cache,
        is_paused,
    ) {
        Some(world_data) => {
            let entry_script = world_data.entry_script.clone();
            let applied_canvas = world_data
                .presentation
                .canvas_size
                .or_else(|| {
                    reload
                        .design_size
                        .as_deref()
                        .map(|d| [d.0.x, d.0.y])
                        .or_else(|| {
                            reload
                                .extended
                                .as_deref()
                                .map(|e| [e.source.size.x, e.source.size.y])
                        })
                        .or_else(|| {
                            reload
                                .config
                                .as_deref()
                                .map(|c| [c.canvas_size.x, c.canvas_size.y])
                        })
                        .or_else(|| reload.canvas.as_deref().map(|c| [c.size.x, c.size.y]))
                })
                .unwrap_or([1920, 1080]);
            let switched = world_data.new_root.is_some()
                || completed.desired_switch.is_some()
                || inherited_switched;
            let next_storage_root = if world_data.new_root.is_some() || completed.desired_switch.is_some() {
                world_data.new_storage_root.clone()
            } else {
                task.committed_storage_root.clone()
            };
            apply_reloaded_world(world_data, &mut reload, &mut status);
            let final_canvas = reload
                .canvas
                .as_deref()
                .map_or(applied_canvas, |c| [c.size.x, c.size.y]);

            if let Some(pnav) = pending_nav.as_deref_mut() {
                // Defer committing `committed_project_epoch`, `status.project_epoch`, and
                // `RuntimeProjectSwitchEvent::Applied` until `finalize_host_navigation` receives
                // the explicit `HostNavigationOutcome::Installed { ticket }` receipt from
                // `process_script_commands`!
                status.switch_pending = switched;
                pnav.0 = Some(PendingHostNavigation {
                    ticket,
                    request_id: completed.request_id,
                    target_project_epoch: completed.project_epoch,
                    switched,
                    active_root: vfs.0.root_path().to_path_buf(),
                    storage_root: next_storage_root,
                    entry_script,
                    canvas_size: final_canvas,
                    rollback: switched.then_some(prev_snapshot),
                });
                redraw.request();
            } else {
                if switched {
                    task.committed_storage_root = next_storage_root;
                    task.committed_project_epoch = completed.project_epoch;
                    task.uncommitted_rollback = None;
                    if task
                        .desired_project
                        .as_ref()
                        .is_some_and(|d| d.project_epoch <= completed.project_epoch)
                    {
                        task.desired_project = None;
                    }
                }
                status.project_epoch = task.committed_project_epoch;
                status.expected_project_epoch = task.latest_target_epoch();
                status.switch_pending = task.desired_project.is_some();
                status.switch_failed = false;
                status.control_request_id = completed.request_id;
                if switched
                    && let Some(events) = switch_events.as_mut()
                {
                    events.write(RuntimeProjectSwitchEvent::Applied {
                        request_id: completed.request_id,
                        project_epoch: task.committed_project_epoch,
                        active_root: vfs.0.root_path().to_path_buf(),
                        storage_root: task.committed_storage_root.clone(),
                        entry_script,
                        canvas_size: final_canvas,
                    });
                }
            }
        }
        None => {
            status.control_request_id = completed.request_id;
            let failed_epoch = completed
                .desired_switch
                .as_ref()
                .map_or(completed.project_epoch, |sw| sw.project_epoch);
            let was_switch_attempt = completed.desired_switch.is_some() || inherited_switched;
            if let Some(rb) = existing_rollback {
                rollback_failed_switch(
                    rb,
                    &mut vfs,
                    &mut runtime,
                    Some(queue),
                    &mut task,
                    &mut status,
                    &mut host_seek,
                    &mut checkpoint_cache,
                    &mut reload,
                );
            } else {
                // Compile failed before touching active VFS, storage, or `committed_project_epoch`.
                status.project_epoch = task.committed_project_epoch;
                status.seeking = false;
                status.settling = false;
                host_seek.clear_paused_settle();
            }
            if was_switch_attempt {
                if task
                    .desired_project
                    .as_ref()
                    .is_some_and(|d| d.project_epoch <= failed_epoch)
                {
                    task.desired_project = None;
                }
                status.switch_pending = task.desired_project.is_some();
                status.switch_failed = !status.switch_pending;
                if let Some(events) = switch_events.as_mut() {
                    events.write(RuntimeProjectSwitchEvent::Failed {
                        request_id: completed.request_id,
                        failed_project_epoch: failed_epoch,
                        active_project_epoch: task.committed_project_epoch,
                        active_root: vfs.0.root_path().to_path_buf(),
                        active_storage_root: task.committed_storage_root.clone(),
                        error: status.last_error.clone().unwrap_or_default(),
                        diagnostics: status.diagnostics.clone(),
                    });
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn try_fast_line_jump(
    request: &RuntimeControl,
    request_id: u64,
    project_epoch: u64,
    vfs: &HdpVfs,
    runtime: &mut ScriptRuntimeState,
    screen_state: Option<&crate::ui::ScreenUiState>,
    choice_state: Option<&crate::scene::SceneChoiceState>,
    cache: &mut HostCheckpointCache,
    host_seek: &mut HostSeekTarget,
    status: &mut RuntimeControlStatus,
    is_paused: bool,
    stage_provenance: Option<&mut crate::stage_inspect::StageProvenanceTable>,
    redraw: &mut crate::redraw::Redraw,
) -> bool {
    let (requested_overlay, raw_script, target_line) = match request {
        RuntimeControl::PlayScriptAtLine { path, line } => {
            (VfsOverlay::default(), path.as_str(), *line)
        }
        RuntimeControl::RestartWithOverlayAtLine {
            overlay,
            entry_script: Some(path),
            target_line: Some(line),
        } => (overlay.clone().normalized(), path.as_str(), *line),
        _ => return false,
    };

    if target_line == 0 || runtime.is_failed() || runtime.restore_pending {
        return false;
    }
    let Some(story) = runtime.story() else {
        return false;
    };
    let target_script = vfs.resolve_path(Some(""), raw_script);
    if !cache.is_fresh(vfs, project_epoch, &requested_overlay, &target_script) {
        return false;
    }

    let cur_script = runtime.current_script.as_deref();
    let cur_line = if is_paused
        && story.paused_barrier_reached()
        && host_seek
            .paused_barrier
            .as_ref()
            .is_some_and(|b| b.target_script == target_script)
    {
        host_seek.paused_barrier.as_ref().map(|b| b.target_line)
    } else {
        story.current_line()
    };
    let in_call = story.has_active_calls();
    let same_top_script = cur_script == Some(target_script.as_str()) && !in_call;
    let blocked_by_ui = screen_state.is_some_and(|s| s.has_modal())
        || choice_state.is_some_and(|c| c.waiting.is_some());

    // Path A: Already settled on the exact requested line in the same top-level script.
    // Hold `Applying` for one `PostUpdate`/`Last` tick (`fast_jump_ack_frame = true`) so both
    // in-process viewport freeze and IPC runner status diff observe the transition before
    // resolving back to `Restarted` on the following frame.
    if same_top_script && cur_line == Some(target_line) && !blocked_by_ui {
        host_seek.current = None;
        host_seek.pending_exact_restore = None;
        host_seek.pending_step_lines = 0;
        host_seek.fast_jump_active = true;
        host_seek.fast_jump_ack_frame = true;
        host_seek.last_outcome = Some(SeekOutcome::Arrived);
        host_seek.paused_barrier = is_paused.then(|| PausedLineBarrier {
            target_script,
            target_line,
        });
        if is_paused {
            host_seek.arm_paused_settle();
        }
        status.control_request_id = request_id;
        status.seeking = false;
        status.seek_outcome = Some(SeekOutcome::Arrived);
        status.settling = true;
        status.restart = RestartState::Applying;
        status.diagnostics.clear();
        status.last_error = None;
        redraw.request();
        return true;
    }

    let cached_prior =
        cache.best_at_or_before(&target_script, target_line, runtime.replay.as_ref());

    // Path B: Forward incremental seek from current position without recompiling or resetting,
    // unless a closer cached checkpoint already exists ahead of `cur_line`.
    if same_top_script
        && !blocked_by_ui
        && let Some(cur_line) = cur_line
        && cur_line < target_line
        && cached_prior.is_none_or(|(cached_line, _)| cached_line <= cur_line)
    {
        host_seek.paused_barrier = is_paused.then(|| PausedLineBarrier {
            target_script: target_script.clone(),
            target_line,
        });
        if is_paused {
            host_seek.arm_paused_settle();
        }
        host_seek.current = Some(HostLineSeek::incremental(
            target_script,
            target_line,
            request.clone(),
        ));
        host_seek.pending_exact_restore = None;
        host_seek.pending_step_lines = 0;
        host_seek.fast_jump_active = true;
        host_seek.fast_jump_ack_frame = false;
        host_seek.last_outcome = None;
        status.control_request_id = request_id;
        status.seeking = true;
        status.seek_outcome = None;
        status.settling = true;
        status.restart = RestartState::Applying;
        status.diagnostics.clear();
        status.last_error = None;
        redraw.request();
        return true;
    }

    // Path C: Instant in-memory checkpoint restore (exact hit or closest prior checkpoint + short seek).
    if let Some((cached_line, checkpoint)) = cached_prior {
        if let Some(table) = stage_provenance {
            table.pending_restore = Some((*checkpoint.provenance).clone());
        }
        let save = checkpoint.materialize(cache);
        cache.pending_fallback = Some(request.clone());
        runtime.host_checkpoint_load_pending = Some(save);
        runtime.restore_pending = true;
        host_seek.paused_barrier = is_paused.then(|| PausedLineBarrier {
            target_script: target_script.clone(),
            target_line,
        });
        if is_paused {
            host_seek.arm_paused_settle();
        }
        if cached_line < target_line {
            host_seek.current = Some(HostLineSeek::incremental(
                target_script,
                target_line,
                request.clone(),
            ));
            host_seek.pending_exact_restore = None;
            host_seek.last_outcome = None;
            status.seek_outcome = None;
        } else {
            // Exact checkpoint hit: keep `current = None` (no forward line seek after restore),
            // but track async restoration under `pending_exact_restore`'s bounded deadline and
            // do NOT report `SeekOutcome::Arrived` until restoration actually completes!
            host_seek.current = None;
            host_seek.pending_exact_restore = Some(PendingExactRestore::new());
            host_seek.last_outcome = None;
            status.seek_outcome = None;
        }
        host_seek.pending_step_lines = 0;
        host_seek.fast_jump_active = true;
        host_seek.fast_jump_ack_frame = false;
        status.control_request_id = request_id;
        status.seeking = true;
        status.settling = true;
        status.restart = RestartState::Applying;
        status.diagnostics.clear();
        status.last_error = None;
        redraw.request();
        return true;
    }

    false
}

struct ReloadedWorldData {
    entry_script: String,
    frontend: PreparedFrontend,
    presentation: PresentationSettings,
    new_root: Option<PathBuf>,
    new_storage_root: Option<PathBuf>,
    new_overlay: Arc<VfsOverlay>,
}

#[allow(clippy::too_many_arguments)]
fn apply_compilation(
    result: PreparedRestart,
    ticket: (u64, u64),
    vfs: &mut VfsResource,
    runtime: &mut ScriptRuntimeState,
    queue: &mut PendingScriptCommands,
    status: &mut RuntimeControlStatus,
    host_seek: &mut HostSeekTarget,
    checkpoint_cache: &mut HostCheckpointCache,
    is_paused: bool,
) -> Option<ReloadedWorldData> {
    let project_epoch = ticket.0;
    match result {
        Ok(prepared) => {
            let entry_script = prepared.path.clone();
            let new_overlay = prepared.vfs.overlay();
            // P0-B: Immediately invalidate any in-flight save/checkpoint restore from an older
            // runtime generation so it can never block the new `Navigate` or wipe `PendingScriptCommands`.
            runtime.invalidate_pending_restores_for_host_transition();
            vfs.0 = prepared.vfs;
            checkpoint_cache.reset_for_vfs_with_digests(
                &vfs.0,
                project_epoch,
                Some(&prepared.path),
                prepared.source_digests,
            );
            queue.clear();
            host_seek.pending_step_lines = 0;
            host_seek.pending_exact_restore = None;
            if is_paused {
                host_seek.paused_barrier =
                    prepared.requested_target_line.map(|line| PausedLineBarrier {
                        target_script: prepared.path.clone(),
                        target_line: line,
                    });
                host_seek.current = prepared
                    .requested_target_line
                    .map(|line| HostLineSeek::new(prepared.path.clone(), line));
                host_seek.arm_paused_settle();
            } else {
                host_seek.paused_barrier = None;
                host_seek.clear_paused_settle();
                host_seek.current = prepared
                    .target_line
                    .filter(|&line| line > 1)
                    .map(|line| HostLineSeek::new(prepared.path.clone(), line));
            }
            host_seek.fallback_request = None;
            host_seek.fast_jump_active = false;
            host_seek.fast_jump_ack_frame = false;
            host_seek.last_outcome = if host_seek.is_active() {
                None
            } else if prepared.requested_target_line.is_some() {
                Some(SeekOutcome::Arrived)
            } else {
                None
            };
            status.seeking = host_seek.is_active();
            status.seek_outcome = host_seek.last_outcome;
            status.settling = true;
            queue.enqueue_host_navigation(
                ticket,
                ScriptCommand::Runtime(RuntimeCommand::Navigate {
                    request: NavigationRequest {
                        path: prepared.path,
                        kind: NavigationKind::Goto,
                        reset: NavigationReset::Session,
                        // A development restart uses normal on-demand asset
                        // loading; immutable archive manifests can be out of date.
                        preload: Some(false),
                        // Already root-relative, never relative to the story that
                        // happened to be playing when Restart was clicked.
                        origin: Some(String::new()),
                    },
                    program: Some(Box::new(prepared.program)),
                }),
            );
            status.restart = RestartState::Applying;
            status.diagnostics.clear();
            status.last_error = None;
            Some(ReloadedWorldData {
                entry_script,
                frontend: prepared.frontend,
                presentation: prepared.presentation,
                new_root: prepared.new_root,
                new_storage_root: prepared.new_storage_root,
                new_overlay,
            })
        }
        Err(failure) => {
            status.restart = RestartState::Failed;
            status.diagnostics = failure.diagnostics;
            status.last_error = Some(failure.rendered.clone());
            crate::script::emit_script_diagnostic(
                "failed to restart saved project:",
                &failure.rendered,
            );
            None
        }
    }
}

fn apply_reloaded_world(
    data: ReloadedWorldData,
    ctx: &mut ReloadWorldContext,
    status: &mut RuntimeControlStatus,
) {
    let ReloadedWorldData {
        entry_script: _,
        frontend: mut prepared,
        presentation,
        new_root,
        new_storage_root,
        new_overlay,
    } = data;

    #[cfg(not(target_os = "android"))]
    if let Some(dynamic) = &ctx.dynamic_root {
        dynamic.set_overlay(new_overlay);
    }
    #[cfg(target_os = "android")]
    let _ = new_overlay;
    let switched_project = new_root.is_some();
    if let Some(ref root) = new_root {
        #[cfg(not(target_os = "android"))]
        if let Some(dynamic) = &ctx.dynamic_root {
            dynamic.set(root.clone());
        }
        if let Some(config) = ctx.config.as_deref_mut() {
            config.asset_root = root.to_string_lossy().into_owned();
        }
    }
    let effective_storage_base = if let Some(storage_root) = new_storage_root {
        if let Some(config) = ctx.config.as_deref_mut() {
            config.storage_root = Some(storage_root.clone());
        }
        Some(storage_root)
    } else if switched_project {
        // When `storage_root` is `None` on a project switch, reset runtime storage to the new
        // project's default root (`<new_root>/saves`) instead of retaining the old project's storage!
        if let Some(config) = ctx.config.as_deref_mut() {
            config.storage_root = None;
        }
        new_root
    } else {
        None
    };
    if let Some(storage_base) = effective_storage_base {
        if let Some(preview_cache) = ctx.preview_cache.as_deref_mut() {
            preview_cache.clear();
        }
        let _ = std::fs::create_dir_all(&storage_base);
        crate::storage::set_storage_base_path(Some(storage_base));
        let namespace = ctx
            .config
            .as_deref()
            .map_or_else(|| "hiraku".to_string(), |c| c.storage_namespace.clone());
        crate::storage::initialize_runtime_storage_for_namespace(&namespace);
        if let Err(error) = crate::storage::profile::warm() {
            prepared
                .diagnostics
                .push(("failed to prepare profile document", error.to_string()));
        }
    }

    for (label, message) in prepared.diagnostics {
        crate::script::emit_script_diagnostic(label, &message);
        status.diagnostics.push(RuntimeDiagnostic {
            path: String::new(),
            span: None,
            line: None,
            column: None,
            message: format!("{label}: {message}"),
        });
    }

    let next_revision = ctx
        .localization
        .as_deref()
        .map_or(1, |current| current.revision.wrapping_add(1).max(1));
    prepared.localization.revision = next_revision;

    let mut next_settings = prepared.settings;
    if let Some(user_settings) = ctx.user_settings.as_deref_mut() {
        next_settings.display_available = user_settings.display_available;
        next_settings.touch_available = user_settings.touch_available;
        next_settings.speech_available = user_settings.speech_available;
        next_settings.host_display = user_settings.host_display;
        *user_settings = next_settings.clone();
    }

    if let Some(frontend) = ctx.frontend_state.as_deref_mut() {
        frontend.startup_script = prepared.startup;
        frontend.notice = None;
    }
    if let Some(models) = ctx.models.as_deref_mut() {
        models.set_preferences(&next_settings);
        models.set_localization(prepared.localization.clone());
        models.set_voice_characters(prepared.audio.voice_characters());
    }
    if let Some(deps) = ctx.dependencies.as_deref_mut() {
        deps.finish();
        let cpu_sources = prepared
            .characters
            .characters
            .values()
            .flat_map(|character| &character.parts)
            .filter(|part| part.pack_source)
            .map(|part| part.path.clone())
            .collect();
        deps.set_cpu_sources(cpu_sources);
    }

    let font_handles: Vec<Handle<Font>> = prepared
        .fonts
        .into_iter()
        .map(|path| {
            let handle = ctx.asset_server.load(path.clone());
            if switched_project {
                ctx.asset_server.reload(path);
            }
            handle
        })
        .collect();
    let new_fonts = UiFonts {
        regular: font_handles.first().cloned().unwrap_or_default(),
        _fonts: font_handles,
    };
    if let Some(ui_fonts) = ctx.ui_fonts.as_deref_mut() {
        *ui_fonts = new_fonts;
    } else {
        ctx.commands.insert_resource(new_fonts);
    }

    if let Some(textures) = ctx.textures.as_deref_mut() {
        *textures = prepared.textures;
    }
    if let Some(shaders) = ctx.shaders.as_deref_mut() {
        prepared.effects.register_shaders(shaders);
    }
    if let Some(effects) = ctx.effects.as_deref_mut() {
        *effects = prepared.effects;
    } else {
        ctx.commands.insert_resource(prepared.effects);
    }
    if let Some(audio) = ctx.audio.as_deref_mut() {
        *audio = prepared.audio;
    }
    if let Some(movies) = ctx.movies.as_deref_mut() {
        *movies = prepared.movies;
    }
    if let Some(terms) = ctx.terms.as_deref_mut() {
        *terms = prepared.terms;
    }
    if let Some(characters) = ctx.characters.as_deref_mut() {
        *characters = prepared.characters;
    }
    if let Some(localization) = ctx.localization.as_deref_mut() {
        *localization = prepared.localization;
    }
    if let Some(printer) = ctx.printer.as_deref_mut() {
        *printer = prepared.printer;
    }

    if let Some(blend_space) = &mut ctx.blend_space {
        blend_space.set_if_neq(presentation.blend_space);
    } else {
        ctx.commands.insert_resource(presentation.blend_space);
    }
    if let Some(rendering) = ctx.rendering.as_deref_mut() {
        *rendering = presentation.rendering;
    } else {
        ctx.commands.insert_resource(presentation.rendering);
    }
    if presentation.keyboard_focus {
        ctx.commands.insert_resource(crate::input::HirakuKeyboardFocus);
    }
    if let Some(navigation) = presentation.gamepad_navigation {
        ctx.commands.insert_resource(navigation);
    }
    if let Some([width, height]) = presentation.canvas_size
        && let (Some(canvas), Some(config), Some(images)) = (
            ctx.canvas.as_deref_mut(),
            ctx.config.as_deref_mut(),
            ctx.images.as_deref_mut(),
        )
    {
        let (four_three, render_scale) = ctx
            .user_settings
            .as_deref()
            .map_or((false, 1.0), |s| (s.four_three, s.render_scale));
        let max_dim = ctx.render_device.as_deref().map_or(
            HirakuCanvas::MAX_RENDER_DIMENSION,
            |device| {
                device
                    .limits()
                    .max_texture_dimension_2d
                    .min(HirakuCanvas::MAX_RENDER_DIMENSION)
            },
        );
        crate::render::camera::resize_stage_canvas(
            &mut ctx.commands,
            UVec2::new(width, height),
            four_three,
            render_scale,
            max_dim,
            canvas,
            ctx.extended.as_deref_mut(),
            ctx.design_size.as_deref_mut(),
            config,
            images,
            &mut ctx.world_cameras,
            &mut ctx.composite_cameras,
            &mut ctx.composite_sprites,
        );
    }
    if let Some(snap) = ctx.stage_snapshot.as_deref_mut() {
        snap.elements.clear();
        snap.camera_3d = None;
        snap.active_modal_ui = false;
        snap.has_interactive_screen = false;
        snap.has_editable_stage_elements = false;
        snap.revision = snap.revision.wrapping_add(1).max(1);
    }
}

#[allow(clippy::too_many_arguments)]
fn rollback_failed_switch(
    rb: SwitchRollbackSnapshot,
    vfs: &mut VfsResource,
    runtime: &mut ScriptRuntimeState,
    queue: Option<&mut PendingScriptCommands>,
    task: &mut RestartTask,
    status: &mut RuntimeControlStatus,
    host_seek: &mut HostSeekTarget,
    checkpoint_cache: &mut HostCheckpointCache,
    reload: &mut ReloadWorldContext,
) {
    let saved_error = status.last_error.clone();
    let saved_diags = status.diagnostics.clone();

    if let Some(queue) = queue {
        queue.clear();
    }
    runtime.restore_after_failed_switch(&rb.prev_runtime);

    let prev_root = rb.prev_vfs.root_path().to_path_buf();
    let prev_overlay = rb.prev_vfs.overlay();
    let restored_frontend = crate::scene::frontend::prepare_from_vfs_with_storage(
        &rb.prev_vfs,
        rb.prev_storage_root
            .as_deref()
            .or(Some(rb.prev_storage_base_path.as_path())),
    );
    let mut restored_presentation = rb.prev_vfs.presentation_settings().unwrap_or_default();
    if let Some(prev_sz) = rb.prev_canvas_size {
        restored_presentation.canvas_size = Some([prev_sz.x, prev_sz.y]);
    }
    let entry_script = restored_frontend.startup.clone();
    vfs.0 = rb.prev_vfs;
    task.committed_project_epoch = rb.prev_epoch;
    task.committed_storage_root.clone_from(&rb.prev_storage_root);
    task.uncommitted_rollback = None;

    apply_reloaded_world(
        ReloadedWorldData {
            entry_script,
            frontend: restored_frontend,
            presentation: restored_presentation,
            new_root: Some(prev_root),
            new_storage_root: rb.prev_storage_root.clone(),
            new_overlay: prev_overlay,
        },
        reload,
        status,
    );
    // Ensure exact previous storage base path is restored even when `prev_storage_root` was `None`.
    if rb.prev_storage_root.is_none() {
        crate::storage::set_storage_base_path(Some(rb.prev_storage_base_path));
        let namespace = reload
            .config
            .as_deref()
            .map_or_else(|| "hiraku".to_string(), |c| c.storage_namespace.clone());
        crate::storage::initialize_runtime_storage_for_namespace(&namespace);
        let _ = crate::storage::profile::warm();
    }

    checkpoint_cache.reset_for_vfs(&vfs.0, rb.prev_epoch, runtime.current_script.as_deref());
    host_seek.current = None;
    host_seek.pending_exact_restore = None;
    host_seek.paused_barrier = None;
    host_seek.pending_step_lines = 0;
    host_seek.clear_paused_settle();

    status.project_epoch = rb.prev_epoch;
    status.switch_pending = task.desired_project.is_some();
    status.switch_failed = !status.switch_pending;
    status.restart = RestartState::Failed;
    status.seeking = false;
    status.settling = false;
    status.last_error = saved_error;
    status.diagnostics = saved_diags;
}

#[allow(clippy::too_many_arguments)]
fn finalize_host_navigation(
    mut pending_nav: ResMut<PendingHostNavigationState>,
    mut queue: Option<ResMut<PendingScriptCommands>>,
    mut vfs: ResMut<VfsResource>,
    mut runtime: ResMut<ScriptRuntimeState>,
    mut task: ResMut<RestartTask>,
    mut status: ResMut<RuntimeControlStatus>,
    mut host_seek: ResMut<HostSeekTarget>,
    mut checkpoint_cache: ResMut<HostCheckpointCache>,
    mut switch_events: Option<MessageWriter<RuntimeProjectSwitchEvent>>,
    mut redraw: crate::redraw::Redraw,
    mut reload: ReloadWorldContext,
) {
    let Some(expected_ticket) = pending_nav.0.as_ref().map(|n| n.ticket) else {
        return;
    };

    // 1. Check whether a newer project switch epoch superseded this uncommitted navigation!
    if task.latest_target_epoch() > expected_ticket.0 {
        let superseded = pending_nav.0.take().expect("checked pending_nav");
        if let Some(q) = queue.as_deref_mut() {
            q.cancel_host_navigations();
        }
        if task.uncommitted_rollback.is_none() {
            task.uncommitted_rollback = superseded.rollback;
        }
        if superseded.switched
            && let Some(events) = switch_events.as_mut()
        {
            let active_root = task
                .uncommitted_rollback
                .as_ref()
                .map_or_else(|| vfs.0.root_path().to_path_buf(), |rb| rb.prev_vfs.root_path().to_path_buf());
            events.write(RuntimeProjectSwitchEvent::Failed {
                request_id: superseded.request_id,
                failed_project_epoch: superseded.target_project_epoch,
                active_project_epoch: task.committed_project_epoch,
                active_root,
                active_storage_root: task.committed_storage_root.clone(),
                error: format!(
                    "Project switch superseded by newer project epoch {}",
                    task.latest_target_epoch()
                ),
                diagnostics: Vec::new(),
            });
        }
        redraw.request();
        return;
    }

    // 2. Determine explicit installation or failure strictly from `(project_epoch, request_id)`
    // receipt — NEVER infer navigation completion from `status.restart != RestartState::Applying`!
    let nav_failure_error: Option<String> = if let Some(q) = queue.as_deref_mut() {
        match q.take_host_navigation_outcome(expected_ticket) {
            Some(Ok(())) => None,
            Some(Err(error)) => Some(error),
            None => {
                if let hiraku_storage::RuntimeStorageStatus::Failed(storage_err) =
                    hiraku_storage::runtime_status()
                {
                    q.cancel_host_navigations();
                    Some(format!("Persistent storage failed: {storage_err}"))
                } else if q.has_host_navigation_for(expected_ticket) {
                    // Navigation is STILL queued (e.g. awaiting `storage_ready()` or preload),
                    // even if a concurrent restart flipped `status.restart` to `Compiling`!
                    redraw.request();
                    return;
                } else {
                    Some(format!(
                        "Host navigation ({:?}) was dropped before installing StoryRuntime",
                        expected_ticket
                    ))
                }
            }
        }
    } else if status.restart == RestartState::Failed || runtime.is_failed() {
        Some(
            status
                .last_error
                .clone()
                .unwrap_or_else(|| "Runtime session failed".to_owned()),
        )
    } else if runtime.story().is_none() {
        redraw.request();
        return;
    } else {
        None
    };

    let nav = pending_nav.0.take().expect("checked pending_nav");

    if let Some(failure_msg) = nav_failure_error {
        status.restart = RestartState::Failed;
        if status.last_error.is_none() {
            status.last_error = Some(if failure_msg.is_empty() {
                format!("Failed to start runtime session for `{}`", nav.entry_script)
            } else {
                failure_msg
            });
        }
        status.control_request_id = nav.request_id;

        if nav.switched {
            if task
                .desired_project
                .as_ref()
                .is_some_and(|d| d.project_epoch <= nav.target_project_epoch)
            {
                task.desired_project = None;
            }
            if let Some(rb) = nav.rollback.or_else(|| task.uncommitted_rollback.take()) {
                rollback_failed_switch(
                    rb,
                    &mut vfs,
                    &mut runtime,
                    queue.as_deref_mut(),
                    &mut task,
                    &mut status,
                    &mut host_seek,
                    &mut checkpoint_cache,
                    &mut reload,
                );
            }
            if let Some(events) = switch_events.as_mut() {
                events.write(RuntimeProjectSwitchEvent::Failed {
                    request_id: nav.request_id,
                    failed_project_epoch: nav.target_project_epoch,
                    active_project_epoch: task.committed_project_epoch,
                    active_root: vfs.0.root_path().to_path_buf(),
                    active_storage_root: task.committed_storage_root.clone(),
                    error: status.last_error.clone().unwrap_or_default(),
                    diagnostics: status.diagnostics.clone(),
                });
            }
        } else {
            status.project_epoch = task.committed_project_epoch;
            status.seeking = false;
            status.settling = false;
            host_seek.current = None;
            host_seek.pending_exact_restore = None;
            host_seek.clear_paused_settle();
        }
    } else {
        // P0-A & P0-B: Only advance `committed_project_epoch` on an actual committed project switch,
        // and emit `RuntimeProjectSwitchEvent::Applied` strictly AFTER `Navigate` installed `StoryRuntime`!
        if nav.switched {
            task.committed_project_epoch = nav.target_project_epoch;
            task.committed_storage_root.clone_from(&nav.storage_root);
            task.uncommitted_rollback = None;
            if task
                .desired_project
                .as_ref()
                .is_some_and(|d| d.project_epoch <= nav.target_project_epoch)
            {
                task.desired_project = None;
            }
        }
        status.project_epoch = task.committed_project_epoch;
        status.expected_project_epoch = task.latest_target_epoch();
        status.switch_pending = task.desired_project.is_some();
        status.switch_failed = false;
        status.control_request_id = nav.request_id;
        checkpoint_cache.project_epoch = task.committed_project_epoch;

        if nav.switched
            && let Some(events) = switch_events.as_mut()
        {
            events.write(RuntimeProjectSwitchEvent::Applied {
                request_id: nav.request_id,
                project_epoch: task.committed_project_epoch,
                active_root: nav.active_root,
                storage_root: task.committed_storage_root.clone(),
                entry_script: nav.entry_script,
                canvas_size: nav.canvas_size,
            });
        }
    }
}

#[derive(SystemParam)]
struct PausedSettleProbe<'w, 's> {
    boot_state: Option<Res<'w, crate::BootRuntimeState>>,
    assets: Option<Res<'w, AssetServer>>,
    dependencies: Option<Res<'w, crate::dependencies::ScriptDependencies>>,
    pending_commands: Option<Res<'w, PendingScriptCommands>>,
    script_responses: Option<Res<'w, Messages<crate::script::story::ScriptResponseMessage>>>,
    ui_state: (
        Option<Res<'w, crate::ui::ScreenUiState>>,
        Option<Res<'w, crate::ui::OverlayUiState>>,
    ),
    anim_resources: (
        Option<Res<'w, crate::scene::PendingWaits>>,
        Option<Res<'w, crate::render::camera::CameraTweenState>>,
        Option<Res<'w, crate::scene::PendingMovieWaits>>,
    ),
    destination_readiness: crate::scene::composition::DestinationReadiness<'w, 's>,
    overlay_readiness: crate::scene::screen_ui::OverlayReadiness<'w, 's>,
    picture_ready_waits: Query<'w, 's, (), With<crate::scene::picture_ready::PictureReadyWait>>,
    transition_queries: (
        Query<'w, 's, (), With<crate::scene::VisualTween>>,
        Query<'w, 's, (), With<crate::scene::curtain::PendingCurtain>>,
        Query<'w, 's, (), With<crate::effect::transition::RuleTransitionPlayer>>,
    ),
    screen_fades: Query<
        'w,
        's,
        (
            Entity,
            &'static crate::scene::ui_visuals::ScreenFade,
            Option<&'static crate::scene::ui_visuals::FadeResult>,
            Option<&'static crate::scene::ui_visuals::ClosingOverlay>,
            Option<&'static crate::scene::ui_visuals::ContentTransition>,
        ),
    >,
}

impl PausedSettleProbe<'_, '_> {
    fn boot_in_progress(&self) -> bool {
        self.boot_state.as_deref().is_some_and(|b| !b.finished)
    }

    fn has_entering_screen_fades_waiting_on_assets(&self) -> bool {
        let (screen_state, overlays) = &self.ui_state;
        for (root, fade, result, closing_overlay, content) in &self.screen_fades {
            if result.is_some() || closing_overlay.is_some() || fade.entered() {
                continue;
            }
            if let Some(content) = content {
                if matches!(
                    self.overlay_readiness.images_readiness(&content.images),
                    crate::scene::screen_ui::AssetReadiness::Pending
                ) {
                    return true;
                }
                continue;
            }
            let is_overlay = overlays
                .as_deref()
                .is_some_and(|ov| ov.roots.values().any(|entity| *entity == root));
            if is_overlay {
                if matches!(
                    self.overlay_readiness.root_readiness(root),
                    crate::scene::screen_ui::AssetReadiness::Pending
                ) {
                    return true;
                }
            } else if screen_state
                .as_deref()
                .is_some_and(|s| s.active_root == Some(root) && s.is_transitioning())
            {
                return true;
            }
        }
        false
    }

    fn has_entering_screen_fades(&self) -> bool {
        let (screen_state, overlays) = &self.ui_state;
        for (root, fade, result, closing_overlay, content) in &self.screen_fades {
            if result.is_some() || closing_overlay.is_some() || fade.entered() {
                continue;
            }
            if content.is_some() {
                return true;
            }
            let is_overlay = overlays
                .as_deref()
                .is_some_and(|ov| ov.roots.values().any(|entity| *entity == root));
            if is_overlay
                || screen_state
                    .as_deref()
                    .is_some_and(|s| s.active_root == Some(root))
            {
                return true;
            }
        }
        false
    }

    fn pending_async_reason(
        &self,
        status: &RuntimeControlStatus,
        runtime: &ScriptRuntimeState,
    ) -> Option<&'static str> {
        if !status.ready {
            return Some("waiting_for_frontend");
        }
        if !crate::storage::storage_ready()
            && !matches!(
                hiraku_storage::runtime_status(),
                hiraku_storage::RuntimeStorageStatus::Failed(_)
            )
        {
            return Some("waiting_for_storage");
        }
        if self.boot_in_progress() {
            return Some("boot_in_progress");
        }
        match status.restart {
            RestartState::Compiling => return Some("compiling_project"),
            RestartState::Applying => return Some("applying_project"),
            _ => {}
        }
        if self.dependencies.as_deref().is_some_and(|d| d.loading) {
            return Some("loading_script_dependencies");
        }
        if self
            .pending_commands
            .as_deref()
            .is_some_and(|q| !q.is_settled())
        {
            return Some("draining_script_commands");
        }
        if self
            .script_responses
            .as_deref()
            .is_some_and(|msgs| !msgs.is_empty())
        {
            return Some("draining_script_responses");
        }
        if !runtime.is_failed() {
            if runtime.entry_capture_pending() {
                return Some("capturing_entry_baseline");
            }
            if !runtime.response_inbox.is_empty()
                || runtime
                    .story()
                    .is_some_and(crate::script::story::StoryRuntime::has_pending_async_or_step)
            {
                return Some("executing_startup_io");
            }
        }
        let (screen_state, overlays) = &self.ui_state;
        if screen_state.as_deref().is_some_and(|s| {
            s.is_transitioning()
                || !s.stale_roots.is_empty()
                || s.active_root.is_some_and(|root| {
                    matches!(
                        self.overlay_readiness.root_readiness(root),
                        crate::scene::screen_ui::AssetReadiness::Pending
                    )
                })
        }) || overlays.as_deref().is_some_and(|ov| {
            ov.roots.values().any(|&root| {
                matches!(
                    self.overlay_readiness.root_readiness(root),
                    crate::scene::screen_ui::AssetReadiness::Pending
                )
            })
        })
            || !self.picture_ready_waits.is_empty()
            || self.has_entering_screen_fades_waiting_on_assets()
        {
            return Some("waiting_for_gpu_upload");
        }
        if let Some(assets) = self.assets.as_deref()
            && !self.destination_readiness.is_ready(assets)
        {
            return Some("waiting_for_assets");
        }
        None
    }

    fn pending_transition_reason(
        &self,
        runtime: &ScriptRuntimeState,
        shared_state: Option<&crate::state::SceneSharedState>,
        pending_characters: Option<&crate::scene::PendingCharacterShows>,
    ) -> Option<&'static str> {
        if runtime.composition.active() {
            return Some("composition_reveal");
        }
        if pending_characters.is_some_and(|p| !p.items.is_empty()) {
            return Some("character_entrance");
        }
        if shared_state.is_some_and(|s| {
            s.0.pictures
                .values()
                .any(|p| p.fade.is_some() || p.motion.is_some())
        }) {
            return Some("picture_transition");
        }
        let (visual_tweens, pending_curtains, rule_transitions) = &self.transition_queries;
        if !visual_tweens.is_empty() {
            return Some("visual_tween");
        }
        if !pending_curtains.is_empty() {
            return Some("curtain_transition");
        }
        if !rule_transitions.is_empty() {
            return Some("rule_transition");
        }
        let (pending_waits, camera_tweens, movie_waits) = &self.anim_resources;
        if camera_tweens
            .as_deref()
            .is_some_and(|t| t.views.values().any(|v| v.active.is_some()))
        {
            return Some("camera_tween");
        }
        if self.has_entering_screen_fades() {
            return Some("screen_fade");
        }
        let story_at_rest = runtime.is_failed()
            || movie_waits
                .as_deref()
                .is_some_and(|m| m.is_waiting(runtime))
            || runtime.story().is_none_or(|story| {
                !story.has_executions()
                    || story.paused_barrier_reached()
                    || story.has_interactive_boundary()
            });
        let scaled_intro_wait = !story_at_rest
            && pending_waits
                .as_deref()
                .is_some_and(|w| !w.items.is_empty() && w.items.iter().all(|item| !item.unscaled));
        if scaled_intro_wait {
            return Some("scaled_intro_wait");
        }
        None
    }
}

fn report_current_script(
    mut runtime: ResMut<ScriptRuntimeState>,
    frontend: Option<Res<crate::scene::FrontendState>>,
    mut host_seek: Option<ResMut<HostSeekTarget>>,
    mut checkpoint_cache: Option<ResMut<HostCheckpointCache>>,
    (host_pause, scene_clock, pending_characters, shared_state): (
        Option<Res<crate::stage_inspect::HostPauseState>>,
        Option<Res<Time<crate::scene::clock::SceneClock>>>,
        Option<Res<crate::scene::PendingCharacterShows>>,
        Option<Res<crate::state::SceneSharedState>>,
    ),
    probe: PausedSettleProbe,
    mut status: ResMut<RuntimeControlStatus>,
    mut redraw: crate::redraw::Redraw,
) {
    let is_paused = is_host_paused(&host_pause, &scene_clock);
    if !is_paused
        && let Some(seek) = host_seek.as_deref_mut()
    {
        seek.paused_barrier = None;
        seek.pending_step_lines = 0;
        seek.clear_paused_settle();
        seek.settle_wait_reason = None;
    }
    if status.ready != frontend.is_some() {
        status.ready = frontend.is_some();
    }
    if status.current_script != runtime.current_script {
        status.current_script.clone_from(&runtime.current_script);
    }
    let line = if is_paused
        && let Some(barrier) = host_seek.as_deref().and_then(|s| s.paused_barrier.as_ref())
        && runtime.current_script.as_deref() == Some(barrier.target_script.as_str())
        && runtime
            .story()
            .is_some_and(|story| story.paused_barrier_reached())
    {
        Some(barrier.target_line)
    } else {
        runtime.story().and_then(|story| story.current_line())
    };
    if status.current_line != line {
        status.current_line = line;
    }
    // Evaluate bounded deadline & completion for any in-flight exact checkpoint restore before
    // computing `seeking` / `seek_outcome` so `SeekOutcome::Arrived` is reported ONLY once async
    // restoration completes (and wedged restores terminate with `SeekOutcome::TimedOut`).
    if let Some(seek) = host_seek.as_deref_mut()
        && let Some(exact) = seek.pending_exact_restore.as_mut()
    {
        let restore_busy =
            runtime.restore_pending || runtime.host_checkpoint_load_pending.is_some();
        if runtime.host_checkpoint_load_failed || runtime.is_failed() {
            seek.pending_exact_restore = None;
            if checkpoint_cache
                .as_deref()
                .is_none_or(|c| c.pending_fallback.is_none())
            {
                seek.last_outcome = Some(SeekOutcome::Failed);
            }
        } else if !restore_busy {
            seek.pending_exact_restore = None;
            seek.last_outcome = Some(SeekOutcome::Arrived);
        } else {
            let wall_timed_out = exact
                .started_at
                .checked_add(exact.timeout)
                .is_some_and(|dl| bevy::platform::time::Instant::now() >= dl);
            if wall_timed_out || exact.frames_remaining == 0 {
                seek.pending_exact_restore = None;
                runtime.invalidate_pending_restores_for_host_transition();
                if let Some(cache) = checkpoint_cache.as_deref_mut() {
                    cache.pending_fallback = None;
                }
                seek.last_outcome = Some(SeekOutcome::TimedOut);
            } else {
                exact.frames_remaining = exact.frames_remaining.saturating_sub(1);
                redraw.request();
            }
        }
    }

    let restore_in_flight = runtime.restore_pending
        || runtime.host_checkpoint_load_pending.is_some()
        || runtime.host_checkpoint_load_failed;
    let seeking = host_seek.as_deref().is_some_and(|h| {
        h.current.is_some() || h.pending_exact_restore.is_some() || h.fallback_request.is_some()
    }) || restore_in_flight;
    if status.seeking != seeking {
        status.seeking = seeking;
    }
    if let Some(seek) = host_seek.as_deref_mut() {
        if status.seek_outcome != seek.last_outcome {
            status.seek_outcome = seek.last_outcome;
        }
        // Surface terminal `TimedOut` / `Failed` seek outcomes onto `RestartState::Failed` +
        // `last_error` without masking `status.seek_outcome`.
        if !seeking
            && let Some(outcome @ (SeekOutcome::TimedOut | SeekOutcome::Failed)) = seek.last_outcome
            && status.restart != RestartState::Failed
        {
            seek.fast_jump_active = false;
            seek.fast_jump_ack_frame = false;
            status.restart = RestartState::Failed;
            if status.last_error.is_none() {
                status.last_error = Some(match outcome {
                    SeekOutcome::TimedOut => {
                        "Host seek timed out before reaching target line".to_owned()
                    }
                    SeekOutcome::Failed => {
                        "Host seek failed before reaching target line".to_owned()
                    }
                    _ => unreachable!(),
                });
            }
        }
    }

    let boot_in_progress = probe.boot_in_progress();
    if is_paused
        && let Some(seek) = host_seek.as_deref_mut()
        && !seek.initial_pause_armed
        && (!status.ready || boot_in_progress)
    {
        seek.initial_pause_armed = true;
        seek.arm_paused_settle();
    }

    if !seeking
        && is_paused
        && let Some(seek) = host_seek.as_deref_mut()
        && seek.settle_paused_transitions_frames > 0
    {
        let now = bevy::platform::time::Instant::now();
        let timed_out = seek.settle_deadline.is_some_and(|dl| now >= dl);

        if let Some(async_reason) = probe.pending_async_reason(&status, &runtime) {
            if timed_out {
                let reason = format!("timed_out:{async_reason}");
                seek.clear_paused_settle();
                seek.settle_wait_reason = Some(reason);
                if status.restart == RestartState::Applying {
                    status.restart = RestartState::Failed;
                    if status.last_error.is_none() {
                        status.last_error =
                            Some(format!("Paused runtime settle timed out ({async_reason})"));
                    }
                }
            } else {
                seek.settle_quiet_frames = 0;
                if seek.settle_wait_reason.as_deref() != Some(async_reason) {
                    seek.settle_wait_reason = Some(async_reason.to_owned());
                }
                redraw.request();
            }
        } else if let Some(trans_reason) = probe.pending_transition_reason(
            &runtime,
            shared_state.as_deref(),
            pending_characters.as_deref(),
        ) {
            if timed_out {
                let reason = format!("timed_out:{trans_reason}");
                seek.clear_paused_settle();
                seek.settle_wait_reason = Some(reason);
            } else {
                seek.settle_quiet_frames = 0;
                seek.settle_paused_transitions_frames =
                    seek.settle_paused_transitions_frames.saturating_sub(1);
                if seek.settle_paused_transitions_frames == 0 {
                    let reason = format!("transition_budget_exhausted:{trans_reason}");
                    seek.clear_paused_settle();
                    seek.settle_wait_reason = Some(reason);
                } else {
                    if seek.settle_wait_reason.as_deref() != Some(trans_reason) {
                        seek.settle_wait_reason = Some(trans_reason.to_owned());
                    }
                    redraw.request();
                }
            }
        } else {
            // Do NOT collapse `settle_paused_transitions_frames` via `.min(3)`! If new async work
            // or a transition spawns on the next frame, the full remaining transition budget stays
            // intact. Require 3 consecutive genuinely quiet frames before declaring quiescence.
            seek.settle_quiet_frames = seek.settle_quiet_frames.saturating_add(1);
            if seek.settle_quiet_frames >= 3 {
                seek.clear_paused_settle();
                seek.settle_wait_reason = None;
            } else {
                if seek.settle_wait_reason.as_deref() != Some("verifying_quiescence") {
                    seek.settle_wait_reason = Some("verifying_quiescence".to_owned());
                }
                redraw.request();
            }
        }
    }
    if !seeking
        && let Some(seek) = host_seek.as_deref_mut()
        && seek.fast_jump_active
    {
        if seek.fast_jump_ack_frame {
            seek.fast_jump_ack_frame = false;
            redraw.request();
        } else {
            seek.fast_jump_active = false;
            if status.restart == RestartState::Applying {
                status.restart = RestartState::Restarted;
            }
        }
    }

    let desired_wait_reason = if seeking {
        Some("seeking_target_line".to_owned())
    } else if is_paused {
        host_seek
            .as_deref()
            .and_then(|s| s.settle_wait_reason.clone())
    } else {
        None
    };
    if status.settle_wait_reason != desired_wait_reason {
        status.settle_wait_reason = desired_wait_reason;
    }

    let settling = !status.ready
        || boot_in_progress
        || seeking
        || matches!(status.restart, RestartState::Compiling | RestartState::Applying)
        || (is_paused
            && host_seek
                .as_deref()
                .is_some_and(|s| s.settle_paused_transitions_frames > 0));
    if status.settling != settling {
        status.settling = settling;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static STORAGE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Runs a test that calls `initialize_runtime_storage_for_namespace` (`hiraku_storage::initialize_runtime`)
    /// inside an isolated child test subprocess so flipping the process-global storage runtime
    /// singleton never alters unregistered `PlatformStorage` durability behavior in parallel unit tests.
    fn run_in_isolated_storage_child(test_fn_name: &str, body: impl FnOnce()) {
        const CHILD_ENV: &str = "HIRAKU_RUNTIME_CONTROL_STORAGE_CHILD";
        let rel_mod = module_path!()
            .split_once("::")
            .map_or(module_path!(), |(_, rest)| rest);
        let full_name = format!("{rel_mod}::{test_fn_name}");
        if std::env::var(CHILD_ENV).ok().as_deref() != Some(full_name.as_str()) {
            let output = std::process::Command::new(
                std::env::current_exe().expect("locate current test executable"),
            )
            .args(["--exact", &full_name, "--nocapture", "--test-threads=1"])
            .env(CHILD_ENV, &full_name)
            .output()
            .expect("spawn isolated storage test child");
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success() && stdout.contains("1 passed; 0 failed"),
                "isolated storage test `{full_name}` failed or did not execute (status={:?}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
                output.status.code(),
            );
            return;
        }
        let _storage_guard = STORAGE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_storage = crate::storage::storage_base_path();
        body();
        crate::storage::set_storage_base_path(Some(prev_storage));
    }

    #[test]
    fn embedded_exit_notifies_the_host_without_terminating_its_application() {
        fn emit(
            policy: Res<RuntimeExitPolicy>,
            mut requests: MessageWriter<RuntimeExitRequested>,
            mut exit: MessageWriter<AppExit>,
        ) {
            request_exit(&policy, None, &mut requests, &mut exit);
        }
        for policy in [
            RuntimeExitPolicy::ExitApplication,
            RuntimeExitPolicy::NotifyHost,
        ] {
            let mut app = App::new();
            app.insert_resource(policy)
                .add_message::<RuntimeExitRequested>()
                .add_message::<AppExit>()
                .add_systems(Update, emit);
            app.update();
            let mut requests = bevy::ecs::message::MessageCursor::<RuntimeExitRequested>::default();
            assert_eq!(
                requests
                    .read(app.world().resource::<Messages<RuntimeExitRequested>>())
                    .count(),
                1
            );
            let mut exits = bevy::ecs::message::MessageCursor::<AppExit>::default();
            assert_eq!(
                exits
                    .read(app.world().resource::<Messages<AppExit>>())
                    .count(),
                usize::from(policy == RuntimeExitPolicy::ExitApplication)
            );
        }
    }

    #[test]
    fn failed_restart_preserves_pending_game_commands() {
        let mut queue = PendingScriptCommands::default();
        queue.enqueue(ScriptCommand::Runtime(RuntimeCommand::Log("keep".into())));
        let before = format!("{queue:?}");
        let mut status = RuntimeControlStatus::default();
        let mut host_seek = HostSeekTarget::default();
        let mut checkpoint_cache = HostCheckpointCache::default();
        apply_compilation(
            Err(RestartFailure {
                rendered: "synthetic compile error".into(),
                diagnostics: vec![RuntimeDiagnostic {
                    path: "startup.hks".into(),
                    span: Some(0..3),
                    line: Some(1),
                    column: Some(1),
                    message: "synthetic compile error".into(),
                }],
            }),
            (1, 1),
            &mut VfsResource(HdpVfs::new("unused").into()),
            &mut ScriptRuntimeState::default(),
            &mut queue,
            &mut status,
            &mut host_seek,
            &mut checkpoint_cache,
            false,
        );
        assert_eq!(status.restart, RestartState::Failed);
        assert_eq!(status.diagnostics.len(), 1);
        assert_eq!(status.diagnostics[0].path, "startup.hks");
        assert_eq!(status.diagnostics[0].line, Some(1));
        assert_eq!(format!("{queue:?}"), before);
    }

    #[test]
    fn restart_target_is_root_relative_not_relative_to_the_current_scene() {
        let vfs = HdpVfs::new_with_config("unused", "settings.hson", "startup.hks");
        assert_eq!(vfs.resolve_path(Some(""), "startup.hks"), "startup.hks");
        assert_eq!(
            vfs.resolve_path(Some(""), "scripts/entry.hks"),
            "scripts/entry.hks"
        );
    }

    #[test]
    fn reported_path_only_marks_the_resource_changed_when_it_changes() {
        let mut app = App::new();
        app.init_resource::<ScriptRuntimeState>()
            .init_resource::<RuntimeControlStatus>()
            .add_systems(Update, report_current_script);
        app.world_mut()
            .resource_mut::<ScriptRuntimeState>()
            .current_script = Some("alice.hks".into());
        app.update();
        assert_eq!(
            app.world()
                .resource::<RuntimeControlStatus>()
                .current_script
                .as_deref(),
            Some("alice.hks")
        );
        app.update();
        assert!(!app.world().is_resource_changed::<RuntimeControlStatus>());
    }

    #[test]
    fn restart_compiles_updated_saved_sources_instead_of_reusing_a_linked_program() {
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root =
            Fixture(std::env::temp_dir().join(format!("hiraku-restart-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir(&root.0).expect("create isolated fixture");
        let source = root.0.join("startup.hks");
        let vfs = HdpVfs::new_with_config(&root.0, "settings.hson", "startup.hks");
        for message in ["alice", "bob"] {
            std::fs::write(&source, format!("log(\"{message}\")")).expect("write synthetic source");
            let (path, program, _) = compile_restart(&vfs).expect("compile saved source");
            assert_eq!(path, "startup.hks");
            let mut story = crate::script::story::StoryRuntime::new(program).expect("link source");
            assert!(matches!(story.step().expect("execute source"),
                Some(crate::script::story::StoryRuntimeEvent::Effect(crate::script::capabilities::StoryEffect::Log(value)))
                    if value == message));
        }
        std::fs::write(&source, "let broken =").expect("write incomplete source");
        let failed = compile_request(&vfs, RuntimeControl::RestartSavedProject);
        let err = failed.err().expect("broken source must fail");
        assert!(
            !err.diagnostics.is_empty(),
            "failed restart must expose structured diagnostics"
        );
        assert_eq!(err.diagnostics[0].path, "startup.hks");
        assert!(err.diagnostics[0].line.is_some());
    }

    #[test]
    fn switch_project_and_play_script_compile_isolated_roots_and_targets() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root_a = Fixture(std::env::temp_dir().join(format!("hiraku-sw-a-{}", uuid::Uuid::new_v4())));
        let root_b = Fixture(std::env::temp_dir().join(format!("hiraku-sw-b-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir_all(root_b.0.join("scripts")).expect("create fixture b");
        std::fs::create_dir_all(&root_a.0).expect("create fixture a");
        std::fs::write(root_a.0.join("startup.hks"), "log(\"from-a\")\n").unwrap();
        std::fs::write(
            root_b.0.join("settings.hson"),
            ".{ startup: \"boot.hks\", canvasSize: (2560, 1440) }\n",
        )
        .unwrap();
        std::fs::write(root_b.0.join("boot.hks"), "log(\"from-b-boot\")\n").unwrap();
        std::fs::write(root_b.0.join("scripts/scene.hks"), "log(\"from-b-scene\")\n").unwrap();

        let vfs_a = HdpVfs::new_with_config(&root_a.0, "settings.hson", "startup.hks");
        let temp_b = root_b.0.join("temp");
        let switched = compile_request(
            &vfs_a,
            RuntimeControl::SwitchProjectWithStorage {
                root: root_b.0.clone(),
                storage_root: Some(temp_b.clone()),
            },
        )
        .ok()
        .expect("switch project compile");
        assert_eq!(switched.path, "boot.hks");
        assert_eq!(switched.presentation.canvas_size, Some([2560, 1440]));
        assert_eq!(switched.new_root.as_deref(), Some(root_b.0.as_path()));
        assert_eq!(switched.new_storage_root.as_deref(), Some(temp_b.as_path()));
        let launch_cfg = RuntimeLaunchConfig::directory(root_b.0.to_string_lossy().into_owned())
            .with_storage_root(&temp_b);
        assert_eq!(launch_cfg.storage_root.as_deref(), Some(temp_b.as_path()));

        let direct = compile_request(
            &switched.vfs,
            RuntimeControl::PlayScript {
                path: "scripts/scene.hks".into(),
            },
        )
        .ok()
        .expect("play specific script");
        assert_eq!(direct.path, "scripts/scene.hks");
        let mut story = crate::script::story::StoryRuntime::new(direct.program).expect("link scene");
        assert!(matches!(
            story.step().expect("step scene"),
            Some(crate::script::story::StoryRuntimeEvent::Effect(
                crate::script::capabilities::StoryEffect::Log(msg)
            )) if msg == "from-b-scene"
        ));
    }

    #[test]
    fn restart_with_overlay_supports_virtual_files_redirects_and_deletions() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = Fixture(std::env::temp_dir().join(format!("hiraku-ov-{}", uuid::Uuid::new_v4())));
        let ext_dir = Fixture(std::env::temp_dir().join(format!("hiraku-ov-ext-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir_all(&root.0).unwrap();
        std::fs::create_dir_all(&ext_dir.0).unwrap();
        std::fs::write(root.0.join("startup.hks"), "log(\"disk-startup\")\n").unwrap();
        std::fs::write(root.0.join("obsolete.hks"), "log(\"obsolete\")\n").unwrap();
        let redirected_file = ext_dir.0.join("draft_redirect.hks");
        std::fs::write(&redirected_file, "log(\"from-redirect\")\n").unwrap();

        let vfs = HdpVfs::new_with_config(&root.0, "settings.hson", "startup.hks");
        let mut overlay = VfsOverlay::default();
        overlay.insert_text("scripts/new_folder/scene_1.hks", "log(\"from-virtual\")\n");
        overlay.redirect_file("scripts/redirected.hks", redirected_file);
        overlay.hide_path("obsolete.hks");

        // 1. Run a virtual script in a brand-new folder that does not exist on disk.
        let virtual_run = compile_request(
            &vfs,
            RuntimeControl::RestartWithOverlay {
                overlay: overlay.clone(),
                entry_script: Some("scripts/new_folder/scene_1.hks".into()),
            },
        )
        .ok()
        .expect("virtual overlay script should compile");
        assert!(!virtual_run.vfs.exists("obsolete.hks"));
        let mut story =
            crate::script::story::StoryRuntime::new(virtual_run.program).expect("link virtual");
        assert!(matches!(
            story.step().expect("step virtual"),
            Some(crate::script::story::StoryRuntimeEvent::Effect(
                crate::script::capabilities::StoryEffect::Log(msg)
            )) if msg == "from-virtual"
        ));

        // 2. Run a file-redirected script stored outside the project root.
        let redir_run = compile_request(
            &vfs,
            RuntimeControl::RestartWithOverlay {
                overlay,
                entry_script: Some("scripts/redirected.hks".into()),
            },
        )
        .ok()
        .expect("redirected overlay script should compile");
        let mut story =
            crate::script::story::StoryRuntime::new(redir_run.program).expect("link redirect");
        assert!(matches!(
            story.step().expect("step redirect"),
            Some(crate::script::story::StoryRuntimeEvent::Effect(
                crate::script::capabilities::StoryEffect::Log(msg)
            )) if msg == "from-redirect"
        ));
    }

    #[test]
    fn play_script_at_line_arms_host_seek_target_and_clears_for_line_one() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = Fixture(std::env::temp_dir().join(format!(
            "hiraku-seek-line-{}",
            uuid::Uuid::new_v4()
        )));
        std::fs::create_dir_all(&root.0).unwrap();
        std::fs::write(
            root.0.join("scene.hks"),
            "\"Line 1\"\n\"Line 2\"\n\"Line 3\"\n",
        )
        .unwrap();
        let vfs = HdpVfs::new_with_config(&root.0, "settings.hson", "scene.hks");
        let mut vfs_res = VfsResource(vfs.clone().into());
        let mut queue = PendingScriptCommands::default();
        let mut status = RuntimeControlStatus::default();
        let mut host_seek = HostSeekTarget::default();
        let mut checkpoint_cache = HostCheckpointCache::default();

        let prepared = compile_request(
            &vfs,
            RuntimeControl::PlayScriptAtLine {
                path: "scene.hks".into(),
                line: 3,
            },
        );
        assert!(
            apply_compilation(
                prepared,
                (1, 1),
                &mut vfs_res,
                &mut ScriptRuntimeState::default(),
                &mut queue,
                &mut status,
                &mut host_seek,
                &mut checkpoint_cache,
                false,
            )
            .is_some()
        );
        let seek = host_seek
            .current
            .as_ref()
            .expect("host seek should be armed for line 3");
        assert_eq!(seek.target_script, "scene.hks");
        assert_eq!(seek.target_line, 3);

        let prepared_line_1 = compile_request(
            &vfs,
            RuntimeControl::PlayScriptAtLine {
                path: "scene.hks".into(),
                line: 1,
            },
        );
        assert!(
            apply_compilation(
                prepared_line_1,
                (1, 2),
                &mut vfs_res,
                &mut ScriptRuntimeState::default(),
                &mut queue,
                &mut status,
                &mut host_seek,
                &mut checkpoint_cache,
                false,
            )
            .is_some()
        );
        assert!(
            host_seek.current.is_none(),
            "line 1 should not arm fast-forward seek"
        );
    }

    #[test]
    fn switch_project_with_storage_loads_target_user_settings_and_localization() {
        run_in_isolated_storage_child(
            "switch_project_with_storage_loads_target_user_settings_and_localization",
            || {
                switch_project_with_storage_loads_target_user_settings_and_localization_impl();
            },
        );
    }

    fn switch_project_with_storage_loads_target_user_settings_and_localization_impl() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root_a = Fixture(std::env::temp_dir().join(format!("hiraku-lang-a-{}", uuid::Uuid::new_v4())));
        let root_b = Fixture(std::env::temp_dir().join(format!("hiraku-lang-b-{}", uuid::Uuid::new_v4())));
        let temp_a = root_a.0.join("temp");
        let temp_b = root_b.0.join("temp");
        std::fs::create_dir_all(temp_a.join("config")).unwrap();
        std::fs::create_dir_all(temp_b.join("config")).unwrap();
        std::fs::write(root_a.0.join("startup.hks"), "log(\"standby\")\n").unwrap();
        std::fs::write(temp_a.join("config/hiraku.hson"), ".{ language: null, bgmVolume: 1.0 }\n").unwrap();

        std::fs::write(
            root_b.0.join("settings.hson"),
            ".{ startup: \"boot.hks\", localization: .{ original: \"ja\", languages: [.{ id: \"ja\", name: \"日本語\" }, .{ id: \"zh-CN\", name: \"简体中文\" }] }, userPreferences: .{ bgmVolume: 0.4 } }\n",
        )
        .unwrap();
        std::fs::write(root_b.0.join("boot.hks"), "log(\"target\")\n").unwrap();
        std::fs::write(root_b.0.join("localization.csv"), "id,original,zh-CN\ngreeting,こんにちは,你好\n").unwrap();
        std::fs::write(temp_b.join("config/hiraku.hson"), ".{ language: \"zh-CN\" }\n").unwrap();

        let previous_storage = crate::storage::storage_base_path();
        crate::storage::set_storage_base_path(Some(temp_a.clone()));

        let vfs_a = HdpVfs::new_with_config(&root_a.0, "settings.hson", "startup.hks");
        let switched = compile_request(
            &vfs_a,
            RuntimeControl::SwitchProjectWithStorage {
                root: root_b.0.clone(),
                storage_root: Some(temp_b.clone()),
            },
        )
        .ok()
        .expect("switch project with storage should compile");

        assert_eq!(switched.frontend.settings.language.as_deref(), Some("zh-CN"));
        assert!((switched.frontend.settings.bgm_volume - 0.4).abs() < 1e-6);
        assert_eq!(switched.frontend.localization.language(), "zh-CN");
        assert_eq!(switched.frontend.localization.translate(Some("greeting"), "こんにちは"), "你好");

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Font>()
            .init_resource::<crate::ui::UiModels>()
            .init_resource::<crate::localization::Localization>()
            .insert_resource(crate::storage::UserSettings {
                display_available: true,
                speech_available: true,
                language: None,
                ..Default::default()
            })
            .insert_resource(RuntimeControlStatus::default());

        let world_data = ReloadedWorldData {
            entry_script: switched.path,
            frontend: switched.frontend,
            presentation: switched.presentation,
            new_root: switched.new_root,
            new_storage_root: switched.new_storage_root,
            new_overlay: switched.vfs.overlay(),
        };
        let mut system_state =
            bevy::ecs::system::SystemState::<(ReloadWorldContext, ResMut<RuntimeControlStatus>)>::new(
                app.world_mut(),
            );
        {
            let (mut ctx, mut status) = system_state
                .get_mut(app.world_mut())
                .expect("reload world system params");
            apply_reloaded_world(world_data, &mut ctx, &mut status);
        }
        system_state.apply(app.world_mut());

        let settings = app.world().resource::<crate::storage::UserSettings>();
        assert_eq!(settings.language.as_deref(), Some("zh-CN"));
        assert!((settings.bgm_volume - 0.4).abs() < 1e-6);
        assert!(settings.display_available, "transient host capability must be preserved");
        assert!(settings.speech_available, "transient host capability must be preserved");

        let localization = app.world().resource::<crate::localization::Localization>();
        assert_eq!(localization.language(), "zh-CN");
        assert!(localization.revision >= 1);

        crate::storage::set_storage_base_path(Some(previous_storage));
    }

    fn make_stepped_runtime(script_name: &str, source: &str, waits_to_stop_at: usize) -> ScriptRuntimeState {
        let code = crate::script::story::compile_story_bytecode(script_name, source)
            .expect("compile test story");
        let mut story = crate::script::story::StoryRuntime::new(code).expect("story runtime");
        let mut seen_waits = 0usize;
        loop {
            match story.step().expect("step story") {
                Some(crate::script::story::StoryRuntimeEvent::Wait(_)) => {
                    seen_waits += 1;
                    if seen_waits >= waits_to_stop_at {
                        break;
                    }
                    story
                        .resume(hiraku_script::Value::Unit)
                        .expect("advance dialogue");
                }
                Some(_) => {}
                None => panic!("story ended before wait {waits_to_stop_at}"),
            }
        }
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(story);
        runtime.current_script = Some(script_name.into());
        runtime
    }

    fn make_cached_checkpoint(runtime: &ScriptRuntimeState) -> CachedJumpCheckpoint {
        let scene = crate::SceneSharedState::default();
        let event_count = runtime.story().map_or(0, |s| s.event_count());
        let anchor = runtime
            .replay
            .as_ref()
            .map(crate::script::replay::ReplayJournal::anchor);
        let save = crate::script::story::capture_runtime_save(runtime, &scene)
            .expect("capture runtime save");
        CachedJumpCheckpoint::new_for_test(Arc::new(save), event_count, anchor)
    }

    #[test]
    fn fast_line_jump_supports_noop_forward_seek_checkpoint_restore_and_invalidation() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = Fixture(std::env::temp_dir().join(format!(
            "hiraku-fast-jump-{}",
            uuid::Uuid::new_v4()
        )));
        std::fs::create_dir_all(&root.0).unwrap();
        let source = "\"Line 1\"\n\"Line 2\"\n\"Line 3\"\n\"Line 4\"\n";
        std::fs::write(root.0.join("scene.hks"), source).unwrap();

        let vfs = HdpVfs::new_with_config(&root.0, "settings.hson", "scene.hks");
        let mut cache = HostCheckpointCache::default();
        let mut host_seek = HostSeekTarget::default();
        let mut status = RuntimeControlStatus::default();
        let mut app = App::new();
        app.add_message::<bevy::window::RequestRedraw>();
        let mut redraw_state = bevy::ecs::system::SystemState::<crate::redraw::Redraw>::new(app.world_mut());

        // Seed runtime at line 2 and record checkpoint at line 1 and line 2.
        let rt_line1 = make_stepped_runtime("scene.hks", source, 1);
        assert_eq!(rt_line1.story().unwrap().current_line(), Some(1));
        cache.record(&vfs, "scene.hks", 1, make_cached_checkpoint(&rt_line1));

        let mut runtime = make_stepped_runtime("scene.hks", source, 2);
        assert_eq!(runtime.story().unwrap().current_line(), Some(2));
        cache.record(&vfs, "scene.hks", 2, make_cached_checkpoint(&runtime));

        // Path A: Jumping to current line (2 -> 2) is an instant no-op with 1 ack frame.
        {
            let mut redraw = redraw_state.get_mut(app.world_mut()).unwrap();
            let req = RuntimeControl::RestartWithOverlayAtLine {
                overlay: VfsOverlay::default(),
                entry_script: Some("scene.hks".into()),
                target_line: Some(2),
            };
            assert!(try_fast_line_jump(
                &req, 1, 0, &vfs, &mut runtime, None, None, &mut cache, &mut host_seek, &mut status, false, None, &mut redraw
            ));
        }
        assert!(host_seek.current.is_none());
        assert!(host_seek.fast_jump_active);
        assert!(host_seek.fast_jump_ack_frame);
        assert_eq!(status.restart, RestartState::Applying);
        assert!(runtime.host_checkpoint_load_pending.is_none());

        // Path B: Forward jump (2 -> 4) with no closer checkpoint ahead uses incremental seek.
        {
            let mut redraw = redraw_state.get_mut(app.world_mut()).unwrap();
            let req = RuntimeControl::RestartWithOverlayAtLine {
                overlay: VfsOverlay::default(),
                entry_script: Some("scene.hks".into()),
                target_line: Some(4),
            };
            assert!(try_fast_line_jump(
                &req, 2, 0, &vfs, &mut runtime, None, None, &mut cache, &mut host_seek, &mut status, false, None, &mut redraw
            ));
        }
        let seek = host_seek.current.as_ref().expect("incremental seek should be armed");
        assert_eq!(seek.target_script, "scene.hks");
        assert_eq!(seek.target_line, 4);
        assert!(seek.fallback.is_some(), "incremental seek should keep fallback request");
        assert!(runtime.host_checkpoint_load_pending.is_none());
        assert!(status.seeking);

        // If incremental seek exits script without reaching target, `finish(true)` queues fallback.
        assert!(host_seek.finish(true));
        assert!(host_seek.current.is_none());
        assert!(host_seek.fallback_request.is_some());
        host_seek.fallback_request = None;

        // Path C (exact hit): Move runtime to line 4 and jump backward to line 2.
        let mut runtime_l4 = make_stepped_runtime("scene.hks", source, 4);
        assert_eq!(runtime_l4.story().unwrap().current_line(), Some(4));
        cache.record(&vfs, "scene.hks", 4, make_cached_checkpoint(&runtime_l4));
        {
            let mut redraw = redraw_state.get_mut(app.world_mut()).unwrap();
            let req = RuntimeControl::RestartWithOverlayAtLine {
                overlay: VfsOverlay::default(),
                entry_script: Some("scene.hks".into()),
                target_line: Some(2),
            };
            assert!(try_fast_line_jump(
                &req, 3, 0, &vfs, &mut runtime_l4, None, None, &mut cache, &mut host_seek, &mut status, false, None, &mut redraw
            ));
        }
        assert!(runtime_l4.host_checkpoint_load_pending.is_some(), "should queue in-memory checkpoint load");
        assert!(runtime_l4.restore_pending);
        assert!(host_seek.current.is_none(), "exact line 2 hit needs no post-restore seek");

        // Path C (closest prior + short seek): Jump from line 4 to line 3 (only lines 1, 2, 4 cached).
        runtime_l4.host_checkpoint_load_pending = None;
        runtime_l4.restore_pending = false;
        {
            let mut redraw = redraw_state.get_mut(app.world_mut()).unwrap();
            let req = RuntimeControl::RestartWithOverlayAtLine {
                overlay: VfsOverlay::default(),
                entry_script: Some("scene.hks".into()),
                target_line: Some(3),
            };
            assert!(try_fast_line_jump(
                &req, 4, 0, &vfs, &mut runtime_l4, None, None, &mut cache, &mut host_seek, &mut status, false, None, &mut redraw
            ));
        }
        assert!(runtime_l4.host_checkpoint_load_pending.is_some());
        let post_seek = host_seek.current.as_ref().expect("should arm short seek from line 2 -> 3");
        assert_eq!(post_seek.target_line, 3);

        // Path C (forward jump into already-visited region): From line 1 -> 4 with line 4 cached.
        let mut runtime_l1 = make_stepped_runtime("scene.hks", source, 1);
        {
            let mut redraw = redraw_state.get_mut(app.world_mut()).unwrap();
            let req = RuntimeControl::RestartWithOverlayAtLine {
                overlay: VfsOverlay::default(),
                entry_script: Some("scene.hks".into()),
                target_line: Some(4),
            };
            assert!(try_fast_line_jump(
                &req, 5, 0, &vfs, &mut runtime_l1, None, None, &mut cache, &mut host_seek, &mut status, false, None, &mut redraw
            ));
        }
        assert!(
            runtime_l1.host_checkpoint_load_pending.is_some(),
            "cached checkpoint ahead of cur_line should restore directly instead of replaying from line 1"
        );
        assert!(host_seek.current.is_none());

        // Invalidation 1: Unsaved VfsOverlay edit forces full compile fallback.
        runtime_l4.host_checkpoint_load_pending = None;
        runtime_l4.restore_pending = false;
        let mut dirty_overlay = VfsOverlay::default();
        dirty_overlay.insert_text("scene.hks", "\"Edited\"\n");
        {
            let mut redraw = redraw_state.get_mut(app.world_mut()).unwrap();
            let req = RuntimeControl::RestartWithOverlayAtLine {
                overlay: dirty_overlay,
                entry_script: Some("scene.hks".into()),
                target_line: Some(2),
            };
            assert!(!try_fast_line_jump(
                &req, 6, 0, &vfs, &mut runtime_l4, None, None, &mut cache, &mut host_seek, &mut status, false, None, &mut redraw
            ));
        }

        // Invalidation 2: External disk modification forces full compile fallback.
        std::fs::write(root.0.join("scene.hks"), "\"Line 1 changed\"\n\"Line 2\"\n").unwrap();
        {
            let mut redraw = redraw_state.get_mut(app.world_mut()).unwrap();
            let req = RuntimeControl::RestartWithOverlayAtLine {
                overlay: VfsOverlay::default(),
                entry_script: Some("scene.hks".into()),
                target_line: Some(2),
            };
            assert!(!try_fast_line_jump(
                &req, 7, 0, &vfs, &mut runtime_l4, None, None, &mut cache, &mut host_seek, &mut status, false, None, &mut redraw
            ));
        }
    }

    #[test]
    fn report_current_script_holds_applying_for_one_ack_frame_then_restarts() {
        let mut app = App::new();
        app.add_message::<bevy::window::RequestRedraw>()
            .init_resource::<ScriptRuntimeState>()
            .insert_resource(HostSeekTarget {
                current: None,
                fallback_request: None,
                fast_jump_active: true,
                fast_jump_ack_frame: true,
                ..Default::default()
            })
            .insert_resource(RuntimeControlStatus {
                restart: RestartState::Applying,
                ..Default::default()
            })
            .add_systems(Update, report_current_script);

        app.update();
        assert_eq!(
            app.world().resource::<RuntimeControlStatus>().restart,
            RestartState::Applying,
            "first frame must preserve Applying for IPC/freeze observation"
        );
        assert!(!app.world().resource::<HostSeekTarget>().fast_jump_ack_frame);

        app.update();
        assert_eq!(
            app.world().resource::<RuntimeControlStatus>().restart,
            RestartState::Restarted,
            "second frame must resolve back to Restarted"
        );
        assert!(!app.world().resource::<HostSeekTarget>().fast_jump_active);
    }

    #[test]
    fn paused_boot_and_switch_hold_settling_across_async_pipeline_and_clear_on_play() {
        let mut app = App::new();
        app.add_message::<bevy::window::RequestRedraw>()
            .init_resource::<ScriptRuntimeState>()
            .insert_resource(crate::BootRuntimeState { finished: false })
            .insert_resource(crate::stage_inspect::HostPauseState { paused: true })
            .insert_resource({
                let mut clock = Time::<crate::scene::clock::SceneClock>::default();
                // Simulate an in-game modal/transition also marking SceneClock paused.
                clock.context_mut().paused = true;
                clock
            })
            .init_resource::<PendingScriptCommands>()
            .init_resource::<HostSeekTarget>()
            .init_resource::<RuntimeControlStatus>()
            .add_systems(Update, report_current_script);

        // 1. Before FrontendState is ready and while BootRuntimeState is unfinished,
        // `report_current_script` arms paused settling and keeps `status.settling == true`
        // without burning down `settle_paused_transitions_frames`.
        for _ in 0..12 {
            app.update();
        }
        assert!(app.world().resource::<RuntimeControlStatus>().settling);
        assert_eq!(
            app.world()
                .resource::<HostSeekTarget>()
                .settle_paused_transitions_frames,
            HostSeekTarget::PAUSED_TRANSITION_SETTLE_FRAMES,
            "transition budget must not burn down while boot compilation is still running"
        );

        // 2. Frontend becomes ready and boot finishes, but `entry_capture_pending()` is active
        // (and a UI command is still queued). Budget must remain intact and `settling` stay true.
        app.world_mut()
            .insert_resource(crate::scene::FrontendState::default());
        app.world_mut().resource_mut::<crate::BootRuntimeState>().finished = true;
        app.world_mut()
            .resource_mut::<ScriptRuntimeState>()
            .schedule_entry_capture("startup.hks".into());
        for _ in 0..10 {
            app.update();
        }
        assert!(app.world().resource::<RuntimeControlStatus>().ready);
        assert!(app.world().resource::<RuntimeControlStatus>().settling);
        assert_eq!(
            app.world()
                .resource::<HostSeekTarget>()
                .settle_paused_transitions_frames,
            HostSeekTarget::PAUSED_TRANSITION_SETTLE_FRAMES,
            "transition budget must not burn down while entry baseline capture is pending"
        );

        // 3. Clear entry capture and simulate an active visual tween: transition budget ticks
        // down one frame at a time while `settling` remains true.
        app.world_mut()
            .resource_mut::<ScriptRuntimeState>()
            .pending_entry_capture = None;
        let tween_entity = app
            .world_mut()
            .spawn(crate::scene::VisualTween {
                from_alpha: Some(0.0),
                to_alpha: Some(1.0),
                from_translation: None,
                to_translation: None,
                from_scale: None,
                to_scale: None,
                timer: Timer::from_seconds(0.5, TimerMode::Once),
                animation_id: None,
                despawn_on_finish: false,
            })
            .id();

        app.update();
        assert!(app.world().resource::<RuntimeControlStatus>().settling);
        assert_eq!(
            app.world()
                .resource::<HostSeekTarget>()
                .settle_paused_transitions_frames,
            HostSeekTarget::PAUSED_TRANSITION_SETTLE_FRAMES - 1
        );

        // 4. Once the visual tween completes and no async work remains, settling clamps cleanly
        // to <= 3 post-settle frames and resolves `status.settling` to `false`.
        app.world_mut().entity_mut(tween_entity).despawn();
        for _ in 0..4 {
            app.update();
        }
        assert!(!app.world().resource::<RuntimeControlStatus>().settling);
        assert_eq!(
            app.world()
                .resource::<HostSeekTarget>()
                .settle_paused_transitions_frames,
            0
        );

        // 5. Re-arm a paused barrier + settle budget, then unpause `HostPauseState` while
        // `SceneClock.context().paused` is STILL `true` (e.g. clicking Play on a modal title screen).
        // Authoritative `HostPauseState { paused: false }` must clear the barrier immediately.
        {
            let mut seek = app.world_mut().resource_mut::<HostSeekTarget>();
            seek.paused_barrier = Some(PausedLineBarrier {
                target_script: "startup.hks".into(),
                target_line: 10,
            });
            seek.arm_paused_settle();
        }
        app.world_mut()
            .resource_mut::<crate::stage_inspect::HostPauseState>()
            .paused = false;
        app.update();
        let seek = app.world().resource::<HostSeekTarget>();
        assert!(
            seek.paused_barrier.is_none(),
            "clicking Play while a modal pauses SceneClock must still clear PausedLineBarrier"
        );
        assert_eq!(seek.settle_paused_transitions_frames, 0);
        assert!(!app.world().resource::<RuntimeControlStatus>().settling);
    }

    #[test]
    fn switch_project_coalesced_or_buffered_before_frontend_preserves_new_root() {
        run_in_isolated_storage_child(
            "switch_project_coalesced_or_buffered_before_frontend_preserves_new_root",
            || {
                switch_project_coalesced_or_buffered_before_frontend_preserves_new_root_impl();
            },
        );
    }

    fn switch_project_coalesced_or_buffered_before_frontend_preserves_new_root_impl() {
        let prev_storage = crate::storage::storage_base_path();
        let base_dir = std::env::temp_dir().join(format!(
            "hiraku_switch_coalesce_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base_dir);
        let proj_a = base_dir.join("proj_a");
        let proj_b = base_dir.join("proj_b");
        let storage_b = base_dir.join("storage_b");
        std::fs::create_dir_all(&proj_a).unwrap();
        std::fs::create_dir_all(&proj_b).unwrap();
        std::fs::write(
            proj_a.join("settings.hson"),
            ".{ startup: \"startup.hks\", canvasSize: (1280, 720) }\n",
        )
        .unwrap();
        std::fs::write(proj_a.join("startup.hks"), "log(\"standby\")\n").unwrap();
        std::fs::write(
            proj_b.join("settings.hson"),
            ".{ startup: \"boot.hks\", canvasSize: (1920, 1080) }\n",
        )
        .unwrap();
        std::fs::write(proj_b.join("boot.hks"), "\"Narrator\": \"Hello from B\"\n").unwrap();

        // Part A: Coalescing `SwitchProjectWithStorage(proj_b)` + `RestartSavedProject` in the same
        // `RestartTask` batch must rebase onto `proj_b` and preserve `(new_root, new_storage_root)`.
        let vfs_a = HdpVfs::new_with_config(&proj_a, "settings.hson", "startup.hks");
        let mut task = RestartTask::default();
        task.enqueue(RuntimeControl::SwitchProjectWithStorage {
            root: proj_b.clone(),
            storage_root: Some(storage_b.clone()),
        });
        task.enqueue(RuntimeControl::RestartSavedProject);
        let req = task.queued.take().unwrap().control;
        let switch = task
            .desired_project
            .as_ref()
            .map(|d| (d.root.clone(), d.storage_root.clone()));
        let prepared = match compile_request_with_switch(&vfs_a, req, switch) {
            Ok(data) => data,
            Err(err) => panic!("expected compile_request_with_switch to succeed: {}", err.rendered),
        };
        assert_eq!(prepared.path, "boot.hks");
        assert_eq!(prepared.new_root.as_deref(), Some(proj_b.as_path()));
        assert_eq!(prepared.new_storage_root.as_deref(), Some(storage_b.as_path()));

        // Part B: Sending `SwitchProjectWithStorage` 4 frames BEFORE `FrontendState` is inserted
        // must survive Bevy's 2-frame `Messages<RuntimeControl>` expiry and apply once ready.
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Font>()
            .init_asset::<Image>()
            .init_asset::<Shader>()
            .add_message::<RuntimeControl>()
            .add_message::<bevy::window::RequestRedraw>()
            .insert_resource(VfsResource(Arc::new(vfs_a)))
            .init_resource::<RestartTask>()
            .init_resource::<RuntimeControlStatus>()
            .init_resource::<HostSeekTarget>()
            .init_resource::<HostCheckpointCache>()
            .init_resource::<ScriptRuntimeState>()
            .init_resource::<PendingScriptCommands>()
            .init_resource::<crate::BootRuntimeState>()
            .add_systems(Update, process_control);

        app.world_mut().write_message(RuntimeControl::SwitchProjectWithStorage {
            root: proj_b.clone(),
            storage_root: Some(storage_b.clone()),
        });
        // Run 4 frames without `FrontendState` (exceeding 2-frame `Messages<T>` lifetime!).
        for _ in 0..4 {
            app.update();
        }
        assert!(app.world().resource::<RuntimeControlStatus>().settling);
        assert!(app.world().resource::< crate::BootRuntimeState >().finished);

        // Now insert `FrontendState` and drive until async compile applies `proj_b`.
        app.world_mut()
            .insert_resource(crate::scene::FrontendState::default());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.world().resource::<VfsResource>().0.root_path() != proj_b.as_path() {
            assert!(
                std::time::Instant::now() < deadline,
                "buffered SwitchProjectWithStorage did not apply after FrontendState initialized"
            );
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(
            app.world().resource::<FrontendState>().startup_script,
            "boot.hks"
        );

        crate::storage::set_storage_base_path(Some(prev_storage));
        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[derive(Resource, Default)]
    struct ForceTestNavigationFailure(bool);

    fn drive_test_host_navigation(
        vfs: Res<VfsResource>,
        force_fail: Option<Res<ForceTestNavigationFailure>>,
        mut queue: ResMut<PendingScriptCommands>,
        mut runtime: ResMut<ScriptRuntimeState>,
        mut status: ResMut<RuntimeControlStatus>,
    ) {
        while let Some((ticket, request, program)) = queue.pop_host_navigation_for_test() {
            let resolved_path = vfs
                .0
                .resolve_path(runtime.current_script.as_deref(), &request.path);
            if force_fail.as_deref().is_some_and(|f| f.0) {
                let msg = format!("forced test navigation failure for `{resolved_path}`");
                if let Some(ticket) = ticket {
                    queue.record_host_navigation_failed(ticket, msg.clone());
                }
                status.restart = RestartState::Failed;
                status.last_error = Some(msg.clone());
                status.diagnostics.push(RuntimeDiagnostic {
                    path: resolved_path,
                    span: None,
                    line: None,
                    column: None,
                    message: msg,
                });
                continue;
            }
            match crate::script::story::StoryRuntime::new_with_modules(
                program,
                vfs.0.custom_modules(),
            ) {
                Ok(story) => {
                    runtime.start_story(story);
                    runtime.current_script = Some(resolved_path);
                    status.restart = RestartState::Restarted;
                    if let Some(ticket) = ticket {
                        queue.record_host_navigation_installed(ticket);
                    }
                }
                Err(err) => {
                    let msg = err.to_string();
                    if let Some(ticket) = ticket {
                        queue.record_host_navigation_failed(ticket, msg.clone());
                    }
                    status.restart = RestartState::Failed;
                    status.last_error = Some(msg.clone());
                    status.diagnostics.push(RuntimeDiagnostic {
                        path: resolved_path,
                        span: None,
                        line: None,
                        column: None,
                        message: msg,
                    });
                }
            }
        }
    }

    #[test]
    fn switch_then_restart_while_compile_in_flight() {
        run_in_isolated_storage_child("switch_then_restart_while_compile_in_flight", || {
            switch_then_restart_while_compile_in_flight_impl();
        });
    }

    fn switch_then_restart_while_compile_in_flight_impl() {
        let prev_storage = crate::storage::storage_base_path();

        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let base = Fixture(
            std::env::temp_dir().join(format!("hiraku-p01-inflight-{}", uuid::Uuid::new_v4())),
        );
        let proj_a = base.0.join("proj_a");
        let storage_a = base.0.join("storage_a");
        let proj_b = base.0.join("proj_b");
        let storage_b = base.0.join("storage_b");
        std::fs::create_dir_all(&proj_a).unwrap();
        std::fs::create_dir_all(&storage_a).unwrap();
        std::fs::create_dir_all(proj_b.join("scripts")).unwrap();
        std::fs::create_dir_all(&storage_b).unwrap();

        std::fs::write(
            proj_a.join("settings.hson"),
            ".{ startup: \"startup.hks\", canvasSize: (1280, 720) }\n",
        )
        .unwrap();
        std::fs::write(proj_a.join("startup.hks"), "\"From Project A\"\n").unwrap();

        std::fs::write(
            proj_b.join("settings.hson"),
            ".{ startup: \"boot.hks\", canvasSize: (1920, 1080) }\n",
        )
        .unwrap();
        std::fs::write(proj_b.join("boot.hks"), "\"From Project B boot\"\n").unwrap();
        std::fs::write(
            proj_b.join("scripts/scene.hks"),
            "\"Line 1 B\"\n\"Line 2 B\"\n",
        )
        .unwrap();

        let vfs_a = HdpVfs::new_with_config(&proj_a, "settings.hson", "startup.hks");
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Font>()
            .init_asset::<Image>()
            .init_asset::<Shader>()
            .add_message::<RuntimeControl>()
            .add_message::<TaggedRuntimeControl>()
            .add_message::<RuntimeStepFrame>()
            .add_message::<RuntimeProjectSwitchEvent>()
            .add_message::<bevy::window::RequestRedraw>()
            .insert_resource(VfsResource(Arc::new(vfs_a.clone())))
            .insert_resource(
                RuntimeLaunchConfig::directory(proj_a.to_string_lossy().into_owned())
                    .with_storage_root(&storage_a),
            )
            .insert_resource(FrontendState {
                startup_script: "startup.hks".into(),
                ..Default::default()
            })
            .init_resource::<RestartTask>()
            .init_resource::<RuntimeControlStatus>()
            .init_resource::<HostSeekTarget>()
            .init_resource::<HostCheckpointCache>()
            .init_resource::<ScriptRuntimeState>()
            .init_resource::<PendingScriptCommands>()
            .init_resource::<PendingHostNavigationState>()
            .insert_resource(crate::BootRuntimeState { finished: true })
            .add_systems(
                Update,
                (
                    process_control,
                    drive_test_host_navigation,
                    finalize_host_navigation,
                )
                    .chain(),
            );

        // Deterministically hold Project B's initial switch compile in flight (`task.running.is_some()`)
        // while `VfsResource` is still committed to Project A!
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        {
            let mut task = app.world_mut().resource_mut::<RestartTask>();
            assert!(task.enqueue_tagged(
                Some(1),
                Some(2),
                RuntimeControl::SwitchProjectWithStorage {
                    root: proj_b.clone(),
                    storage_root: Some(storage_b.clone()),
                },
            ));
            let queued = task.queued.take().expect("queued switch");
            let desired_switch = task.desired_project.clone();
            let vfs_snap = vfs_a.clone();
            let sw_worker = desired_switch
                .as_ref()
                .map(|sw| (sw.root.clone(), sw.storage_root.clone()));
            task.running = Some(RunningCompile {
                request_id: queued.request_id,
                project_epoch: queued.project_epoch,
                desired_switch,
                task: StorageTask::spawn(async move {
                    let _ = release_rx.recv();
                    Ok(compile_request_with_switch(&vfs_snap, queued.control, sw_worker))
                }),
            });
        }

        // Before Project B's compile finishes (`VfsResource` is STILL `proj_a`), a subsequent
        // `RestartWithOverlayAtLine` arrives for Project B!
        let mut overlay_b = VfsOverlay::default();
        overlay_b.insert_text(
            "scripts/scene.hks",
            "\"Edited B Line 1\"\n\"Edited B Line 2\"\n",
        );
        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 2,
            project_epoch: Some(2),
            control: RuntimeControl::RestartWithOverlayAtLine {
                overlay: overlay_b,
                entry_script: Some("scripts/scene.hks".into()),
                target_line: Some(2),
            },
        });
        app.update();

        // Compile #1 is still in flight; `VfsResource` is still `proj_a`, AND `desired_project`
        // MUST still be preserved on `RestartTask`!
        assert_eq!(
            app.world().resource::<VfsResource>().0.root_path(),
            proj_a.as_path()
        );
        assert!(app.world().resource::<RestartTask>().running.is_some());
        assert!(app.world().resource::<RestartTask>().queued.is_some());
        assert_eq!(
            app.world()
                .resource::<RestartTask>()
                .desired_project
                .as_ref()
                .map(|d| d.root.as_path()),
            Some(proj_b.as_path()),
            "desired_project must remain preserved while initial switch compile is in flight"
        );

        // Release compile #1 so `process_control` supersedes it with compile #2 (inheriting `proj_b` + `storage_b`).
        let _ = release_tx.send(());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.world().resource::<RestartTask>().running.is_some()
            || app.world().resource::<RestartTask>().has_pending()
            || app.world().resource::<PendingHostNavigationState>().0.is_some()
        {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for superseding compile to commit Project B"
            );
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        assert_eq!(
            app.world().resource::<VfsResource>().0.root_path(),
            proj_b.as_path(),
            "superseding RestartWithOverlayAtLine must NOT lose the uncommitted switch to Project B"
        );
        assert_eq!(
            String::from_utf8(
                app.world()
                    .resource::<VfsResource>()
                    .0
                    .read_bytes("scripts/scene.hks")
                    .unwrap()
            )
            .unwrap(),
            "\"Edited B Line 1\"\n\"Edited B Line 2\"\n"
        );
        assert_eq!(
            app.world()
                .resource::<RuntimeLaunchConfig>()
                .storage_root
                .as_deref(),
            Some(storage_b.as_path())
        );
        assert_eq!(
            app.world().resource::<FrontendState>().startup_script,
            "boot.hks"
        );
        let status = app.world().resource::<RuntimeControlStatus>();
        assert_eq!(status.project_epoch, 2);
        assert_eq!(status.control_request_id, 2);
        assert_eq!(
            app.world()
                .resource::<HostSeekTarget>()
                .current
                .as_ref()
                .map(|s| (s.target_script.as_str(), s.target_line)),
            Some(("scripts/scene.hks", 2))
        );

        let mut cursor = bevy::ecs::message::MessageCursor::<RuntimeProjectSwitchEvent>::default();
        let events: Vec<_> = cursor
            .read(app.world().resource::<Messages<RuntimeProjectSwitchEvent>>())
            .cloned()
            .collect();
        assert!(
            events.iter().any(|ev| matches!(
                ev,
                RuntimeProjectSwitchEvent::Applied {
                    request_id: 2,
                    project_epoch: 2,
                    active_root,
                    storage_root: Some(st_root),
                    entry_script,
                    ..
                } if active_root == &proj_b && st_root == &storage_b && entry_script == "scripts/scene.hks"
            )),
            "expected RuntimeProjectSwitchEvent::Applied for Project B, got {events:?}"
        );

        crate::storage::set_storage_base_path(Some(prev_storage));
    }

    #[test]
    fn switch_then_old_preview_arrives() {
        run_in_isolated_storage_child("switch_then_old_preview_arrives", || {
            switch_then_old_preview_arrives_impl();
        });
    }

    fn switch_then_old_preview_arrives_impl() {
        let prev_storage = crate::storage::storage_base_path();

        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let base = Fixture(
            std::env::temp_dir().join(format!("hiraku-p01-oldprev-{}", uuid::Uuid::new_v4())),
        );
        let proj_a = base.0.join("proj_a");
        let proj_b = base.0.join("proj_b");
        let storage_b = base.0.join("storage_b");
        std::fs::create_dir_all(&proj_a).unwrap();
        std::fs::create_dir_all(&proj_b).unwrap();
        std::fs::create_dir_all(&storage_b).unwrap();

        std::fs::write(proj_a.join("startup.hks"), "\"Old Project A\"\n").unwrap();
        std::fs::write(
            proj_b.join("settings.hson"),
            ".{ startup: \"boot.hks\", canvasSize: (1920, 1080) }\n",
        )
        .unwrap();
        std::fs::write(proj_b.join("boot.hks"), "\"New Project B\"\n").unwrap();

        let vfs_a = HdpVfs::new_with_config(&proj_a, "settings.hson", "startup.hks");
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Font>()
            .init_asset::<Image>()
            .init_asset::<Shader>()
            .add_message::<RuntimeControl>()
            .add_message::<TaggedRuntimeControl>()
            .add_message::<RuntimeStepFrame>()
            .add_message::<RuntimeProjectSwitchEvent>()
            .add_message::<bevy::window::RequestRedraw>()
            .insert_resource(VfsResource(Arc::new(vfs_a.clone())))
            .insert_resource(RuntimeLaunchConfig::directory(
                proj_a.to_string_lossy().into_owned(),
            ))
            .insert_resource(FrontendState {
                startup_script: "startup.hks".into(),
                ..Default::default()
            })
            .init_resource::<RestartTask>()
            .init_resource::<RuntimeControlStatus>()
            .init_resource::<HostSeekTarget>()
            .init_resource::<HostCheckpointCache>()
            .init_resource::<ScriptRuntimeState>()
            .init_resource::<PendingScriptCommands>()
            .init_resource::<PendingHostNavigationState>()
            .insert_resource(crate::BootRuntimeState { finished: true })
            .add_systems(
                Update,
                (
                    process_control,
                    drive_test_host_navigation,
                    finalize_host_navigation,
                )
                    .chain(),
            );

        // Hold Project B switch (`project_epoch = 2`) in flight while a stale preview from
        // Project A (`project_epoch = 1`) arrives!
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        {
            let mut task = app.world_mut().resource_mut::<RestartTask>();
            assert!(task.enqueue_tagged(
                Some(10),
                Some(2),
                RuntimeControl::SwitchProjectWithStorage {
                    root: proj_b.clone(),
                    storage_root: Some(storage_b.clone()),
                },
            ));
            let queued = task.queued.take().expect("queued switch");
            let desired_switch = task.desired_project.clone();
            let vfs_snap = vfs_a.clone();
            let sw_worker = desired_switch
                .as_ref()
                .map(|sw| (sw.root.clone(), sw.storage_root.clone()));
            task.running = Some(RunningCompile {
                request_id: queued.request_id,
                project_epoch: queued.project_epoch,
                desired_switch,
                task: StorageTask::spawn(async move {
                    let _ = release_rx.recv();
                    Ok(compile_request_with_switch(&vfs_snap, queued.control, sw_worker))
                }),
            });
        }

        let mut stale_overlay_a = VfsOverlay::default();
        stale_overlay_a.insert_text("startup.hks", "\"Stale Project A Draft\"\n");
        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 11,
            project_epoch: Some(1),
            control: RuntimeControl::RestartWithOverlay {
                overlay: stale_overlay_a.clone(),
                entry_script: Some("startup.hks".into()),
            },
        });
        app.update();

        // Stale epoch-1 preview MUST be rejected while epoch-2 switch is in flight.
        assert!(
            app.world().resource::<RestartTask>().queued.is_none(),
            "stale project_epoch=1 preview must not queue over target project_epoch=2"
        );

        let _ = release_tx.send(());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.world().resource::<RestartTask>().running.is_some()
            || app.world().resource::<PendingHostNavigationState>().0.is_some()
        {
            assert!(std::time::Instant::now() < deadline);
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        // Send another late stale epoch-1 preview AFTER Project B has committed.
        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 12,
            project_epoch: Some(1),
            control: RuntimeControl::RestartWithOverlay {
                overlay: stale_overlay_a,
                entry_script: Some("startup.hks".into()),
            },
        });
        app.update();

        assert!(!app.world().resource::<RestartTask>().has_pending());
        assert!(app.world().resource::<RestartTask>().running.is_none());
        assert_eq!(
            app.world().resource::<VfsResource>().0.root_path(),
            proj_b.as_path()
        );
        assert!(
            app.world().resource::<VfsResource>().0.overlay().is_empty(),
            "stale Project A overlay must never contaminate Project B"
        );
        assert_eq!(
            app.world().resource::<FrontendState>().startup_script,
            "boot.hks"
        );
        assert_eq!(app.world().resource::<RuntimeControlStatus>().project_epoch, 2);
        assert_eq!(
            app.world()
                .resource::<RuntimeControlStatus>()
                .control_request_id,
            10
        );

        // P0-A: Attempt a switch to broken Project C (`project_epoch = 3`). After it fails and
        // clears `desired_project` (leaving `committed_project_epoch == 2` on Project B), a delayed
        // non-switch control carrying the orphaned future `project_epoch = Some(3)` MUST be rejected!
        let proj_c_broken = base.0.join("proj_c_broken");
        std::fs::create_dir_all(&proj_c_broken).unwrap();
        std::fs::write(proj_c_broken.join("startup.hks"), "let syntax_err =\n").unwrap();
        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 13,
            project_epoch: Some(3),
            control: RuntimeControl::SwitchProject(proj_c_broken),
        });
        let fail_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            app.update();
            if app.world().resource::<RuntimeControlStatus>().control_request_id == 13 {
                break;
            }
            assert!(std::time::Instant::now() < fail_deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(
            app.world().resource::<RuntimeControlStatus>().restart,
            RestartState::Failed
        );
        assert_eq!(app.world().resource::<RuntimeControlStatus>().project_epoch, 2);
        assert_eq!(
            app.world().resource::<RestartTask>().committed_project_epoch,
            2
        );
        assert!(app.world().resource::<RestartTask>().desired_project.is_none());

        let mut orphan_overlay = VfsOverlay::default();
        orphan_overlay.insert_text("boot.hks", "\"Orphan epoch-3 control\"\n");
        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 14,
            project_epoch: Some(3),
            control: RuntimeControl::RestartWithOverlay {
                overlay: orphan_overlay,
                entry_script: Some("boot.hks".into()),
            },
        });
        app.update();

        assert!(
            !app.world().resource::<RestartTask>().has_pending()
                && app.world().resource::<RestartTask>().running.is_none(),
            "delayed post-failure non-switch control with orphaned future epoch=3 must be rejected"
        );
        assert_eq!(
            app.world().resource::<RestartTask>().committed_project_epoch,
            2
        );
        assert_eq!(app.world().resource::<RuntimeControlStatus>().project_epoch, 2);
        assert!(app.world().resource::<VfsResource>().0.overlay().is_empty());

        crate::storage::set_storage_base_path(Some(prev_storage));
    }

    #[test]
    fn switch_project_while_restore_pending_invalidates_old_restore_and_rolls_back_on_navigation_failure()
    {
        run_in_isolated_storage_child(
            "switch_project_while_restore_pending_invalidates_old_restore_and_rolls_back_on_navigation_failure",
            || {
                switch_project_while_restore_pending_invalidates_old_restore_and_rolls_back_on_navigation_failure_impl();
            },
        );
    }

    fn switch_project_while_restore_pending_invalidates_old_restore_and_rolls_back_on_navigation_failure_impl()
    {
        let prev_storage = crate::storage::storage_base_path();

        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let base = Fixture(
            std::env::temp_dir().join(format!("hiraku-p0b-restore-{}", uuid::Uuid::new_v4())),
        );
        let proj_a = base.0.join("proj_a");
        let storage_a = base.0.join("storage_a");
        let proj_b = base.0.join("proj_b");
        let proj_c = base.0.join("proj_c");
        let storage_c = base.0.join("storage_c");
        std::fs::create_dir_all(&proj_a).unwrap();
        std::fs::create_dir_all(&storage_a).unwrap();
        std::fs::create_dir_all(&proj_b).unwrap();
        std::fs::create_dir_all(&proj_c).unwrap();
        std::fs::create_dir_all(&storage_c).unwrap();

        std::fs::write(proj_a.join("startup.hks"), "\"Project A line\"\n").unwrap();
        std::fs::write(
            proj_b.join("settings.hson"),
            ".{ startup: \"boot_b.hks\", canvasSize: (1920, 1080) }\n",
        )
        .unwrap();
        std::fs::write(proj_b.join("boot_b.hks"), "\"Project B line\"\n").unwrap();
        std::fs::write(
            proj_c.join("settings.hson"),
            ".{ startup: \"boot_c.hks\", canvasSize: (1600, 900) }\n",
        )
        .unwrap();
        std::fs::write(proj_c.join("boot_c.hks"), "\"Project C line\"\n").unwrap();

        crate::storage::set_storage_base_path(Some(storage_a.clone()));
        let vfs_a = HdpVfs::new_with_config(&proj_a, "settings.hson", "startup.hks");
        let mut rt_a = make_stepped_runtime("startup.hks", "\"Project A line\"\n", 1);
        let old_save = crate::script::story::capture_runtime_save(
            &rt_a,
            &crate::SceneSharedState::default(),
        )
        .unwrap();
        let gen_before_switch = rt_a.generation();
        // Simulate an in-flight checkpoint/save restore on Project A when `SwitchProject(proj_b)` arrives!
        rt_a.restore_pending = true;
        rt_a.host_checkpoint_load_pending = Some(old_save);

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Font>()
            .init_asset::<Image>()
            .init_asset::<Shader>()
            .add_message::<RuntimeControl>()
            .add_message::<TaggedRuntimeControl>()
            .add_message::<RuntimeStepFrame>()
            .add_message::<RuntimeProjectSwitchEvent>()
            .add_message::<bevy::window::RequestRedraw>()
            .insert_resource(VfsResource(Arc::new(vfs_a)))
            .insert_resource(
                RuntimeLaunchConfig::directory(proj_a.to_string_lossy().into_owned())
                    .with_storage_root(&storage_a),
            )
            .insert_resource(FrontendState {
                startup_script: "startup.hks".into(),
                ..Default::default()
            })
            .init_resource::<RestartTask>()
            .init_resource::<RuntimeControlStatus>()
            .init_resource::<HostSeekTarget>()
            .init_resource::<HostCheckpointCache>()
            .insert_resource(rt_a)
            .init_resource::<PendingScriptCommands>()
            .init_resource::<PendingHostNavigationState>()
            .init_resource::<ForceTestNavigationFailure>()
            .insert_resource(crate::BootRuntimeState { finished: true })
            .add_systems(
                Update,
                (
                    process_control,
                    drive_test_host_navigation,
                    finalize_host_navigation,
                )
                    .chain(),
            );

        // 1. Switch to `proj_b` with `storage_root: None` (`RuntimeControl::SwitchProject`).
        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 21,
            project_epoch: Some(2),
            control: RuntimeControl::SwitchProject(proj_b.clone()),
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            app.update();
            if app.world().resource::<RuntimeControlStatus>().control_request_id == 21 {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        let rt_b = app.world().resource::<ScriptRuntimeState>();
        assert_ne!(
            rt_b.generation(),
            gen_before_switch,
            "switching projects must bump ScriptRuntimeState.generation to fence old async restores"
        );
        assert!(!rt_b.restore_pending);
        assert!(rt_b.host_checkpoint_load_pending.is_none());
        assert_eq!(rt_b.current_script.as_deref(), Some("boot_b.hks"));
        assert!(rt_b.story().is_some(), "StoryRuntime for Project B must be installed");
        assert_eq!(
            crate::storage::storage_base_path(),
            proj_b,
            "SwitchProject(proj_b) with storage_root=None must reset storage_base_path to proj_b (<proj_b>/saves)"
        );
        assert_eq!(
            app.world().resource::<RuntimeLaunchConfig>().storage_root,
            None
        );
        assert_eq!(app.world().resource::<RuntimeControlStatus>().project_epoch, 2);
        let mut cursor = bevy::ecs::message::MessageCursor::<RuntimeProjectSwitchEvent>::default();
        let step1_events: Vec<_> = cursor
            .read(app.world().resource::<Messages<RuntimeProjectSwitchEvent>>())
            .cloned()
            .collect();
        assert!(
            step1_events.iter().any(|ev| matches!(
                ev,
                RuntimeProjectSwitchEvent::Applied {
                    request_id: 21,
                    project_epoch: 2,
                    active_root,
                    ..
                } if active_root == &proj_b
            )),
            "expected Applied for proj_b right after navigation commit: {step1_events:?}"
        );

        // 2. Now force session navigation (`start_story`) to FAIL during switch to `proj_c` (`epoch = 3`).
        // Compilation of `proj_c` succeeds, `apply_compilation` + `apply_reloaded_world` run, and
        // `finalize_host_navigation` MUST roll back VFS, storage, frontend, and epoch back to `proj_b`!
        app.world_mut()
            .resource_mut::<ForceTestNavigationFailure>()
            .0 = true;
        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 22,
            project_epoch: Some(3),
            control: RuntimeControl::SwitchProjectWithStorage {
                root: proj_c.clone(),
                storage_root: Some(storage_c),
            },
        });
        let rb_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            app.update();
            if app.world().resource::<RuntimeControlStatus>().control_request_id == 22 {
                break;
            }
            assert!(std::time::Instant::now() < rb_deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        assert_eq!(
            app.world().resource::<VfsResource>().0.root_path(),
            proj_b.as_path(),
            "navigation failure must roll VfsResource back to Project B"
        );
        assert_eq!(
            crate::storage::storage_base_path(),
            proj_b,
            "navigation failure must roll storage_base_path back to Project B"
        );
        assert_eq!(
            app.world().resource::<RuntimeLaunchConfig>().storage_root,
            None
        );
        assert_eq!(
            app.world().resource::<FrontendState>().startup_script,
            "boot_b.hks"
        );
        let st_rb = app.world().resource::<RuntimeControlStatus>();
        assert_eq!(st_rb.project_epoch, 2);
        assert_eq!(st_rb.restart, RestartState::Failed);
        assert!(
            st_rb
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("forced test navigation failure"))
        );

        let events: Vec<_> = cursor
            .read(app.world().resource::<Messages<RuntimeProjectSwitchEvent>>())
            .cloned()
            .collect();
        assert!(
            events.iter().any(|ev| matches!(
                ev,
                RuntimeProjectSwitchEvent::Failed {
                    request_id: 22,
                    failed_project_epoch: 3,
                    active_project_epoch: 2,
                    active_root,
                    ..
                } if active_root == &proj_b
            )),
            "expected Failed rollback event for proj_c -> proj_b: {events:?}"
        );
        assert!(
            !events.iter().any(|ev| matches!(
                ev,
                RuntimeProjectSwitchEvent::Applied {
                    project_epoch: 3,
                    ..
                }
            )),
            "failed navigation must NEVER emit RuntimeProjectSwitchEvent::Applied"
        );

        crate::storage::set_storage_base_path(Some(prev_storage));
    }

    #[test]
    fn seek_after_branch_change_rejects_future_checkpoint() {
        use crate::scene::DialogueHistoryState;
        use crate::script::replay::{InputKind, ReplayJournal, ReplayPoint};
        use crate::state::{DialogueSnapshot, StoredValue};

        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = Fixture(
            std::env::temp_dir().join(format!("hiraku-branch-cp-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir_all(root.0.join("helpers")).unwrap();
        std::fs::write(
            root.0.join("settings.hson"),
            ".{ startup: \"branch.hks\", canvasSize: (1280, 720) }\n",
        )
        .unwrap();
        let script_src = "\"Intro\"\n\"Choice line\"\n\"Branch B line\"\n\"Later line\"\n";
        std::fs::write(root.0.join("branch.hks"), script_src).unwrap();
        std::fs::write(root.0.join("other.hks"), "\"Other scene\"\n").unwrap();
        std::fs::write(
            root.0.join("helpers/math.hks"),
            "global fn bonus() -> Int { 10 }\n",
        )
        .unwrap();

        let vfs = HdpVfs::new_with_config(&root.0, "settings.hson", "branch.hks");
        let mut cache = HostCheckpointCache::default();
        cache.reset_for_vfs(&vfs, 1, Some("branch.hks"));

        let choice_pt = ReplayPoint {
            script: "branch.hks".into(),
            signature: "choice_route".into(),
        };

        // 1. Pre-choice checkpoint at line 1 (event_count = 1).
        let mut rt_pre = make_stepped_runtime("branch.hks", script_src, 1);
        let mut journal_pre = ReplayJournal::new("branch.hks".into(), 777);
        journal_pre.complete = true;
        journal_pre
            .dialogue(&ReplayPoint {
                script: "branch.hks".into(),
                signature: "line_1".into(),
            })
            .unwrap();
        rt_pre.replay = Some(journal_pre.clone());
        let mut cp_pre = make_cached_checkpoint(&rt_pre);
        cp_pre.event_count = 1;
        cp_pre.replay_anchor = Some(journal_pre.anchor());
        cache.record_for_epoch(&vfs, 1, "branch.hks", 1, Some(&journal_pre), cp_pre);

        // 2. Branch A (`Choice(0)`) executes forward to line 4 (event_count = 4) and caches line 4.
        let mut rt_branch_a = make_stepped_runtime("branch.hks", script_src, 4);
        let mut journal_a = journal_pre.clone();
        journal_a.input(InputKind::Choice, choice_pt.clone(), StoredValue::Int(0));
        rt_branch_a.replay = Some(journal_a.clone());
        let mut cp_branch_a = make_cached_checkpoint(&rt_branch_a);
        cp_branch_a.event_count = 4;
        cp_branch_a.replay_anchor = Some(journal_a.anchor());
        cache.record_for_epoch(&vfs, 1, "branch.hks", 4, Some(&journal_a), cp_branch_a);

        assert_eq!(
            cache
                .best_at_or_before("branch.hks", 4, Some(&journal_a))
                .map(|(line, _)| line),
            Some(4),
            "Branch A timeline must hit cached line 4 checkpoint"
        );

        // Even BEFORE explicit rollback truncation, querying with divergent Branch B replay journal
        // (`Choice(1)`) must reject line 4's Branch A checkpoint via cryptographic ReplayAnchor prefix check!
        let mut journal_b = journal_pre.clone();
        journal_b.input(InputKind::Choice, choice_pt, StoredValue::Int(1));
        assert_eq!(
            cache
                .best_at_or_before("branch.hks", 4, Some(&journal_b))
                .map(|(line, _)| line),
            Some(1),
            "diverged ReplayJournal (Choice(1) vs Choice(0)) must never match Branch A's line 4 checkpoint"
        );

        // 3. User rolls back in-memory (`finish_load(..., is_host_jump: false, from_memory_history: true)`)
        // to the pre-choice state (`event_count = 1`) and proceeds down Branch B to line 3.
        let mut rt_rolled_back = make_stepped_runtime("branch.hks", script_src, 1);
        rt_rolled_back.replay = Some(journal_pre.clone());
        cache.on_runtime_load(&rt_rolled_back, false, true);

        // Future checkpoint at line 4 MUST be purged, while ancestor checkpoint at line 1 survives
        // on the newly forked `execution_lineage`!
        assert_eq!(
            cache
                .best_at_or_before("branch.hks", 4, Some(&journal_b))
                .map(|(line, _)| line),
            Some(1),
            "in-memory rollback must purge future Branch A checkpoint at line 4 while keeping ancestor line 1"
        );

        // 4. Cross-script re-entry (`branch.hks` -> `other.hks` -> `branch.hks`) bumps `script_visit`
        // so re-entering `branch.hks` at line 1 does not reuse earlier visit's higher-line checkpoints.
        let mut rt_b_l3 = make_stepped_runtime("branch.hks", script_src, 3);
        rt_b_l3.replay = Some(journal_b.clone());
        let mut cp_b_l3 = make_cached_checkpoint(&rt_b_l3);
        cp_b_l3.event_count = 3;
        cp_b_l3.replay_anchor = Some(journal_b.anchor());
        cache.record_for_epoch(&vfs, 1, "branch.hks", 3, Some(&journal_b), cp_b_l3);
        assert_eq!(
            cache
                .best_at_or_before("branch.hks", 4, Some(&journal_b))
                .map(|(line, _)| line),
            Some(3)
        );

        let rt_other = make_stepped_runtime("other.hks", "\"Other scene\"\n", 1);
        let mut cp_other = make_cached_checkpoint(&rt_other);
        cp_other.event_count = 5;
        cache.record_for_epoch(&vfs, 1, "other.hks", 1, None, cp_other);

        let mut cp_reenter = make_cached_checkpoint(&rt_pre);
        cp_reenter.event_count = 6;
        cp_reenter.replay_anchor = Some(journal_b.anchor());
        cache.record_for_epoch(&vfs, 1, "branch.hks", 1, Some(&journal_b), cp_reenter);
        assert_eq!(
            cache
                .best_at_or_before("branch.hks", 4, Some(&journal_b))
                .map(|(line, _)| line),
            Some(1),
            "re-entering branch.hks on a new script_visit must not match prior visit's line 3 checkpoint"
        );

        // 5. §5.2: Same-byte-length edit to an unvisited helper `.hks` file (and `settings.hson`)
        // MUST invalidate `HostCheckpointCache::is_fresh` via `blake3` content digests!
        assert!(cache.is_fresh(&vfs, 1, &VfsOverlay::default(), "branch.hks"));
        std::fs::write(
            root.0.join("helpers/math.hks"),
            "global fn bonus() -> Int { 99 }\n",
        )
        .unwrap();
        assert!(
            !cache.is_fresh(&vfs, 1, &VfsOverlay::default(), "branch.hks"),
            "same-size edit to helper .hks must invalidate checkpoint cache"
        );
        std::fs::write(
            root.0.join("helpers/math.hks"),
            "global fn bonus() -> Int { 10 }\n",
        )
        .unwrap();
        assert!(cache.is_fresh(&vfs, 1, &VfsOverlay::default(), "branch.hks"));
        std::fs::write(
            root.0.join("settings.hson"),
            ".{ startup: \"branch.hks\", canvasSize: (1600, 900) }\n",
        )
        .unwrap();
        assert!(
            !cache.is_fresh(&vfs, 1, &VfsOverlay::default(), "branch.hks"),
            "edit to settings.hson must invalidate checkpoint cache"
        );

        // 6. §5.5: Sequential `record_from_history` deduplicates `HistoryRecord`s in O(N) shared storage.
        cache.reset_for_vfs(&vfs, 2, Some("branch.hks"));
        let base_save = Arc::new(
            crate::script::story::capture_runtime_save(&rt_pre, &crate::SceneSharedState::default())
                .unwrap(),
        );
        let mut history = DialogueHistoryState::default();
        for i in 1..=16usize {
            history.push(DialogueSnapshot {
                speaker: "Narrator".into(),
                text: format!("Utterance {i}"),
                ..Default::default()
            });
            cache.record_from_history(
                &vfs,
                "branch.hks",
                i,
                i as u64,
                None,
                Arc::clone(&base_save),
                &history.entries,
                &history.records,
                &[],
                BTreeMap::new(),
            );
        }
        assert_eq!(
            cache.shared_history_records.len(),
            16,
            "16 sequential checkpoints must share 16 unique HistoryRecords instead of O(N^2) copies"
        );
        let (_, cp16) = cache.best_at_or_before("branch.hks", 16, None).unwrap();
        let materialized = cp16.materialize(&cache);
        assert_eq!(materialized.dialogue_history.len(), 16);
        assert_eq!(materialized.history_records.len(), 16);
        assert_eq!(materialized.dialogue_history[15].text, "Utterance 16");

        // 7. `.hiraku/bytecode.bhson` creation/modification invalidates `HostCheckpointCache::is_fresh`.
        assert!(cache.is_fresh(&vfs, 2, &VfsOverlay::default(), "branch.hks"));
        std::fs::create_dir_all(root.0.join(".hiraku")).unwrap();
        std::fs::write(root.0.join(".hiraku/bytecode.bhson"), b"bundle-v1").unwrap();
        assert!(
            !cache.is_fresh(&vfs, 2, &VfsOverlay::default(), "branch.hks"),
            "adding or modifying .hiraku/bytecode.bhson must invalidate checkpoint cache"
        );

        // 8. Seek-point cursor rebasing past 64 seek points preserves exact per-checkpoint
        // `HistoryRecord.checkpoint` links for BOTH early and late checkpoints!
        cache.reset_for_vfs(&vfs, 3, Some("branch.hks"));
        let mut rebased_history = DialogueHistoryState::default();
        let mut seek_points_window: Vec<Arc<crate::state::SaveGameData>> = Vec::new();
        for i in 1..=70usize {
            let step_arc = Arc::new((*base_save).clone());
            if seek_points_window.len() >= 64 {
                let evicted = seek_points_window.remove(0);
                for rec in &mut rebased_history.records {
                    if rec
                        .checkpoint
                        .as_ref()
                        .is_some_and(|cp| Arc::ptr_eq(cp, &evicted))
                    {
                        rec.checkpoint = None;
                    }
                }
            }
            seek_points_window.push(Arc::clone(&step_arc));
            rebased_history.push(DialogueSnapshot {
                speaker: "Narrator".into(),
                text: format!("Step {i}"),
                ..Default::default()
            });
            rebased_history.records.last_mut().unwrap().checkpoint = Some(Arc::clone(&step_arc));
            cache.record_from_history(
                &vfs,
                "branch.hks",
                i,
                i as u64,
                None,
                step_arc,
                &rebased_history.entries,
                &rebased_history.records,
                &seek_points_window,
                BTreeMap::new(),
            );
        }
        let (_, cp10) = cache.best_at_or_before("branch.hks", 10, None).unwrap();
        let mat10 = cp10.materialize(&cache);
        assert_eq!(mat10.history_records.len(), 10);
        assert!(
            mat10.history_records[0].checkpoint.is_some(),
            "checkpoint #10 must preserve its original HistoryRecord #1 checkpoint link even after step #70 evicted it"
        );
        let (_, cp70) = cache.best_at_or_before("branch.hks", 70, None).unwrap();
        let mat70 = cp70.materialize(&cache);
        assert_eq!(mat70.history_records.len(), 70);
        assert!(
            mat70.history_records[0].checkpoint.is_none(),
            "checkpoint #70 must reflect rebased None link on evicted record #1"
        );
        assert!(mat70.history_records[69].checkpoint.is_some());

        // External disk save load (`from_memory_history: false`) clears all cached checkpoints.
        cache.on_runtime_load(&rt_pre, false, false);
        assert!(cache.best_at_or_before("branch.hks", 16, None).is_none());
    }

    #[test]
    fn paused_settle_monotonic_timeout_seek_outcomes_and_step_frame_barrier() {
        // 1. §5.3: Shared `HostSeekTarget::evaluate_step` records every terminal `SeekOutcome`.
        let rt_l1 = make_stepped_runtime("scene.hks", "\"L1\"\n\"L2\"\n\"L3\"\n", 1);

        let mut seek = HostSeekTarget {
            current: Some(HostLineSeek::new("scene.hks".into(), 3)),
            ..Default::default()
        };
        assert_eq!(
            seek.evaluate_step(true, false, Some(&rt_l1), true, true, false, true),
            HostSeekStep::Finished(SeekOutcome::BlockedByChoice)
        );
        assert_eq!(seek.last_outcome, Some(SeekOutcome::BlockedByChoice));

        seek.current = Some(HostLineSeek::new("scene.hks".into(), 3));
        assert_eq!(
            seek.evaluate_step(true, false, Some(&rt_l1), false, false, true, true),
            HostSeekStep::Finished(SeekOutcome::BlockedByModal)
        );
        assert_eq!(seek.last_outcome, Some(SeekOutcome::BlockedByModal));

        let mut timed_out_seek = HostLineSeek::new("scene.hks".into(), 3);
        timed_out_seek.frames_remaining = 0;
        seek.current = Some(timed_out_seek);
        assert_eq!(
            seek.evaluate_step(true, false, Some(&rt_l1), true, false, false, true),
            HostSeekStep::Finished(SeekOutcome::TimedOut)
        );
        assert_eq!(seek.last_outcome, Some(SeekOutcome::TimedOut));

        // Readiness wall-clock timeout: even when `dependencies_loading == true` (or `!storage_ready`),
        // an expired monotonic `timeout` MUST terminate the seek with `SeekOutcome::TimedOut`!
        let mut hung_deps_seek = HostLineSeek::new("scene.hks".into(), 3);
        hung_deps_seek.timeout = std::time::Duration::ZERO;
        seek.current = Some(hung_deps_seek);
        assert_eq!(
            seek.evaluate_step(true, true, Some(&rt_l1), true, false, false, true),
            HostSeekStep::Finished(SeekOutcome::TimedOut)
        );
        assert_eq!(seek.last_outcome, Some(SeekOutcome::TimedOut));

        let mut left_seek = HostLineSeek::new("scene.hks".into(), 3);
        left_seek.seen_target_script = true;
        let rt_other = make_stepped_runtime("other.hks", "\"Other\"\n", 1);
        seek.current = Some(left_seek);
        assert_eq!(
            seek.evaluate_step(true, false, Some(&rt_other), true, false, false, true),
            HostSeekStep::Finished(SeekOutcome::Unreachable)
        );
        assert_eq!(seek.last_outcome, Some(SeekOutcome::Unreachable));

        let rt_l3 = make_stepped_runtime("scene.hks", "\"L1\"\n\"L2\"\n\"L3\"\n", 3);
        seek.current = Some(HostLineSeek::new("scene.hks".into(), 3));
        assert_eq!(
            seek.evaluate_step(true, false, Some(&rt_l3), true, false, false, true),
            HostSeekStep::Finished(SeekOutcome::Arrived)
        );
        assert_eq!(seek.last_outcome, Some(SeekOutcome::Arrived));

        // 2. §3.4: `RuntimeStepFrame` advances past a reached `paused_line_barrier` predictably,
        // and multiple queued `RuntimeStepFrame` messages preserve every step across frames.
        let code = crate::script::story::compile_story_bytecode(
            "step.hks",
            "log(\"a\")\nlog(\"b\")\nlog(\"c\")\nlog(\"d\")\n",
        )
        .unwrap();
        let mut story = crate::script::story::StoryRuntime::new(code).unwrap();
        story.sync_paused_line_barrier(Some(("step.hks", 2)));
        assert!(matches!(
            story.step().unwrap(),
            Some(crate::script::story::StoryRuntimeEvent::Effect(
                crate::script::capabilities::StoryEffect::Log(ref s)
            )) if s == "a"
        ));
        assert!(matches!(
            story.step().unwrap(),
            Some(crate::script::story::StoryRuntimeEvent::Effect(
                crate::script::capabilities::StoryEffect::Log(ref s)
            )) if s == "b"
        ));
        assert!(story.step().unwrap().is_none());
        assert!(story.paused_barrier_reached());

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Font>()
            .init_asset::<Image>()
            .init_asset::<Shader>()
            .add_message::<RuntimeControl>()
            .add_message::<TaggedRuntimeControl>()
            .add_message::<RuntimeStepFrame>()
            .add_message::<RuntimeProjectSwitchEvent>()
            .add_message::<bevy::window::RequestRedraw>()
            .insert_resource(VfsResource(Arc::new(HdpVfs::new("unused"))))
            .insert_resource(FrontendState::default())
            .insert_resource(crate::BootRuntimeState { finished: true })
            .insert_resource(crate::stage_inspect::HostPauseState { paused: true })
            .init_resource::<RestartTask>()
            .init_resource::<RuntimeControlStatus>()
            .insert_resource(HostSeekTarget {
                paused_barrier: Some(PausedLineBarrier {
                    target_script: "step.hks".into(),
                    target_line: 2,
                }),
                initial_pause_armed: true,
                ..Default::default()
            })
            .init_resource::<HostCheckpointCache>()
            .insert_resource({
                let mut rt = ScriptRuntimeState::default();
                rt.start_story(story);
                rt.current_script = Some("step.hks".into());
                rt
            })
            .init_resource::<PendingScriptCommands>()
            .add_systems(Update, (process_control, report_current_script).chain());

        app.world_mut().write_message(RuntimeStepFrame);
        app.world_mut().write_message(RuntimeStepFrame);
        app.update();

        let rt_after = app.world().resource::<ScriptRuntimeState>();
        assert!(
            !rt_after.story().unwrap().paused_barrier_reached(),
            "first RuntimeStepFrame must release the reached line-2 barrier and advance to line 3"
        );
        assert_eq!(
            app.world()
                .resource::<HostSeekTarget>()
                .paused_barrier
                .as_ref()
                .map(|b| b.target_line),
            Some(3)
        );
        assert_eq!(
            app.world().resource::<HostSeekTarget>().pending_step_lines,
            1,
            "second RuntimeStepFrame in the same batch must remain queued until line 3 reaches its barrier"
        );
        // Step story to reach line 3 barrier, then run next frame -> consumes queued step #2 (line 4)!
        {
            let mut rt_mut = app.world_mut().resource_mut::<ScriptRuntimeState>();
            let st = rt_mut.story_mut().unwrap();
            let _ = st.step().unwrap();
            assert!(st.step().unwrap().is_none());
            assert!(st.paused_barrier_reached());
        }
        app.update();
        assert_eq!(
            app.world()
                .resource::<HostSeekTarget>()
                .paused_barrier
                .as_ref()
                .map(|b| b.target_line),
            Some(4),
            "queued second RuntimeStepFrame must advance barrier to line 4 on the next frame"
        );
        assert_eq!(app.world().resource::<HostSeekTarget>().pending_step_lines, 0);

        // 3. §3.2: PausedSettleProbe preserves full transition budget across a transient quiet frame
        // (no `.min(3)` collapse!) AND terminates cleanly with `timed_out:...` on monotonic deadline.
        {
            let mut hs = app.world_mut().resource_mut::<HostSeekTarget>();
            hs.settle_timeout = std::time::Duration::from_secs(30);
            hs.arm_paused_settle();
        }
        // Frame 1: quiet (settle_quiet_frames = 1, budget MUST still be 180, NOT collapsed to 3!).
        app.update();
        assert_eq!(
            app.world()
                .resource::<HostSeekTarget>()
                .settle_paused_transitions_frames,
            HostSeekTarget::PAUSED_TRANSITION_SETTLE_FRAMES
        );
        assert_eq!(
            app.world()
                .resource::<RuntimeControlStatus>()
                .settle_wait_reason
                .as_deref(),
            Some("verifying_quiescence")
        );

        // Frame 2: late visual tween spawns -> quiet counter resets to 0 and full 180-frame budget applies!
        let _tween = app
            .world_mut()
            .spawn(crate::scene::VisualTween {
                from_alpha: Some(0.0),
                to_alpha: Some(1.0),
                from_translation: None,
                to_translation: None,
                from_scale: None,
                to_scale: None,
                timer: Timer::from_seconds(2.0, TimerMode::Once),
                animation_id: None,
                despawn_on_finish: false,
            })
            .id();
        app.update();
        assert_eq!(
            app.world()
                .resource::<HostSeekTarget>()
                .settle_paused_transitions_frames,
            HostSeekTarget::PAUSED_TRANSITION_SETTLE_FRAMES - 1,
            "transient quiet frame must NOT collapse transition budget to 3 frames"
        );
        assert_eq!(
            app.world()
                .resource::<RuntimeControlStatus>()
                .settle_wait_reason
                .as_deref(),
            Some("visual_tween")
        );

        // Expire monotonic deadline -> settling clears immediately with explicit `timed_out:visual_tween`!
        app.world_mut()
            .resource_mut::<HostSeekTarget>()
            .settle_deadline = Some(bevy::platform::time::Instant::now());
        app.update();
        let st_timeout = app.world().resource::<RuntimeControlStatus>();
        assert!(!st_timeout.settling);
        assert_eq!(
            st_timeout.settle_wait_reason.as_deref(),
            Some("timed_out:visual_tween")
        );
    }

    #[derive(Resource, Default)]
    struct HeldStorageActivity {
        hold_for_epoch: Option<u64>,
        held: Vec<hiraku_storage::RuntimeActivity>,
    }

    fn arm_storage_activity_before_command_dispatch(
        mut gate: ResMut<HeldStorageActivity>,
        pending_nav: Res<PendingHostNavigationState>,
    ) {
        let Some(target_ep) = gate.hold_for_epoch else {
            return;
        };
        if pending_nav
            .0
            .as_ref()
            .is_some_and(|nav| nav.target_project_epoch == target_ep)
            && crate::storage::storage_ready()
        {
            gate.held.push(
                hiraku_storage::begin_runtime_activity().expect("begin test storage activity"),
            );
        }
    }

    fn setup_production_navigation_test_app(
        proj_a: &std::path::Path,
        storage_a: &std::path::Path,
        vfs_a: HdpVfs,
        rt_a: ScriptRuntimeState,
        gate: HeldStorageActivity,
    ) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Font>()
            .init_asset::<Image>()
            .init_asset::<Shader>()
            .init_asset::<Mesh>()
            .init_asset::<crate::render::character_part::AlphaMaskMaterial>()
            .init_asset::<crate::render::character_part::MultiplyMaterial>()
            .init_asset::<crate::render::world_sprite::WorldSpriteMaterial>()
            .add_message::<AppExit>()
            .add_message::<RuntimeControl>()
            .add_message::<TaggedRuntimeControl>()
            .add_message::<RuntimeStepFrame>()
            .add_message::<RuntimeProjectSwitchEvent>()
            .add_message::<RuntimeExitRequested>()
            .add_message::<bevy::window::RequestRedraw>()
            .insert_resource(VfsResource(Arc::new(vfs_a)))
            .insert_resource(
                RuntimeLaunchConfig::directory(proj_a.to_string_lossy().into_owned())
                    .with_storage_root(storage_a),
            )
            .insert_resource(FrontendState {
                startup_script: "startup.hks".into(),
                ..Default::default()
            })
            .insert_resource(HirakuCanvas::new(
                Handle::default(),
                UVec2::new(1280, 720),
            ))
            .insert_resource(UiFonts {
                regular: Handle::default(),
                _fonts: Vec::new(),
            })
            .init_resource::<crate::BlendSpace>()
            .init_resource::<crate::scene::UiStyle>()
            .init_resource::<crate::scene::DialogueState>()
            .init_resource::<crate::scene::DialogueHistoryState>()
            .init_resource::<crate::scene::SceneChoiceState>()
            .init_resource::<crate::ui::ScreenUiState>()
            .init_resource::<crate::ui::OverlayUiState>()
            .init_resource::<crate::scene::AnimationState>()
            .init_resource::<crate::scene::PendingAnimationCancels>()
            .init_resource::<hiraku_video::VideoPlayer>()
            .init_resource::<crate::scene::PendingMovieWaits>()
            .init_resource::<crate::scene::save_preview::SavePreview>()
            .init_resource::<CharacterCatalog>()
            .init_resource::<crate::dependencies::ScriptDependencies>()
            .init_resource::<RuntimeExitPolicy>()
            .init_resource::<crate::state::SceneSharedState>()
            .init_resource::<crate::storage::UserSettings>()
            .init_resource::<crate::scene::StageState>()
            .init_resource::<crate::render::camera::CameraState>()
            .init_resource::<crate::render::camera::CameraTweenState>()
            .init_resource::<crate::render::camera::CameraShakeState>()
            .init_resource::<crate::scene::VoiceState>()
            .init_resource::<crate::scene::PendingCharacterShows>()
            .init_resource::<crate::scene::PendingWaits>()
            .init_resource::<RestartTask>()
            .init_resource::<RuntimeControlStatus>()
            .init_resource::<HostSeekTarget>()
            .init_resource::<HostCheckpointCache>()
            .insert_resource(rt_a)
            .init_resource::<PendingScriptCommands>()
            .init_resource::<PendingHostNavigationState>()
            .insert_resource(crate::BootRuntimeState { finished: true })
            .insert_resource(gate)
            .add_systems(First, crate::storage::poll_runtime_storage)
            .add_systems(
                Update,
                (
                    process_control,
                    arm_storage_activity_before_command_dispatch,
                    process_script_commands,
                    finalize_host_navigation,
                )
                    .chain(),
            );
        app
    }

    #[test]
    fn switch_deferred_navigation_with_concurrent_restart_waits_for_story_install() {
        run_in_isolated_storage_child(
            "switch_deferred_navigation_with_concurrent_restart_waits_for_story_install",
            switch_deferred_navigation_with_concurrent_restart_waits_for_story_install_impl,
        );
    }

    fn switch_deferred_navigation_with_concurrent_restart_waits_for_story_install_impl() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let base = Fixture(
            std::env::temp_dir().join(format!("hiraku-p0b-deferred-{}", uuid::Uuid::new_v4())),
        );
        let proj_a = base.0.join("proj_a");
        let storage_a = base.0.join("storage_a");
        let proj_b = base.0.join("proj_b");
        let storage_b = base.0.join("storage_b");
        std::fs::create_dir_all(&proj_a).unwrap();
        std::fs::create_dir_all(&storage_a).unwrap();
        std::fs::create_dir_all(&proj_b).unwrap();
        std::fs::create_dir_all(&storage_b).unwrap();

        std::fs::write(proj_a.join("settings.hson"), ".{ startup: \"startup.hks\" }\n").unwrap();
        std::fs::write(proj_a.join("startup.hks"), "\"Project A line 1\"\n").unwrap();
        std::fs::write(proj_b.join("settings.hson"), ".{ startup: \"boot_b.hks\" }\n").unwrap();
        std::fs::write(proj_b.join("boot_b.hks"), "\"Project B saved\"\n").unwrap();

        crate::storage::set_storage_base_path(Some(storage_a.clone()));
        crate::storage::initialize_runtime_storage_for_namespace("hiraku-p0b-init");
        let ready_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !crate::storage::storage_ready() {
            assert!(std::time::Instant::now() < ready_deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        let vfs_a = HdpVfs::new_with_config(&proj_a, "settings.hson", "startup.hks");
        let prog_a = crate::script::project::compile_story_program(&vfs_a, "startup.hks").unwrap();
        let mut rt_a = ScriptRuntimeState::default();
        rt_a.start_story(crate::script::story::StoryRuntime::new(prog_a).unwrap());
        rt_a.current_script = Some("startup.hks".into());

        let mut app = setup_production_navigation_test_app(
            &proj_a,
            &storage_a,
            vfs_a,
            rt_a,
            HeldStorageActivity {
                hold_for_epoch: Some(2),
                held: Vec::new(),
            },
        );

        // 1. Dispatch project switch to Project B (`request_id = 1, project_epoch = 2`).
        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 1,
            project_epoch: Some(2),
            control: RuntimeControl::SwitchProjectWithStorage {
                root: proj_b.clone(),
                storage_root: Some(storage_b.clone()),
            },
        });
        let queue_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !app
            .world()
            .resource::<PendingScriptCommands>()
            .has_host_navigation()
        {
            assert!(std::time::Instant::now() < queue_deadline);
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        // B compiled and queued `Navigate` in `PendingScriptCommands`, which deferred at the
        // production `!storage_ready()` check in `process_script_commands`!
        let mut cursor = bevy::ecs::message::MessageCursor::<RuntimeProjectSwitchEvent>::default();
        assert!(
            cursor
                .read(app.world().resource::<Messages<RuntimeProjectSwitchEvent>>())
                .next()
                .is_none(),
            "Applied must NOT emit while B's Navigate is still deferred on !storage_ready()"
        );
        assert_eq!(app.world().resource::<RuntimeControlStatus>().project_epoch, 1);

        // 2. While B's `Navigate` is STILL queued on `!storage_ready()`, send a concurrent restart
        // in Project B (`request_id = 2, project_epoch = 2`), flipping `status.restart` to `Compiling`!
        let mut overlay = VfsOverlay::default();
        overlay.insert_text("boot_b.hks", "\"Project B overlay\"\n\"Line 2\"\n");
        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 2,
            project_epoch: Some(2),
            control: RuntimeControl::RestartWithOverlay {
                overlay,
                entry_script: Some("boot_b.hks".into()),
            },
        });

        // Tick multiple frames so the concurrent restart enters `Compiling` and replaces B's queued
        // `Navigate(2, 1)` with `Navigate(2, 2)` while storage is STILL pending!
        for _ in 0..8 {
            app.update();
            assert!(
                cursor
                    .read(app.world().resource::<Messages<RuntimeProjectSwitchEvent>>())
                    .next()
                    .is_none(),
                "P0-B regression: finalize_host_navigation MUST NEVER emit Applied when concurrent restart changes status.restart away from Applying while storage is still not ready!"
            );
            assert_eq!(
                app.world().resource::<RuntimeControlStatus>().project_epoch,
                1,
                "committed project_epoch must remain 1 until B's StoryRuntime actually installs"
            );
            assert_eq!(
                app.world()
                    .resource::<ScriptRuntimeState>()
                    .current_script
                    .as_deref(),
                Some("startup.hks"),
                "Project B's StoryRuntime is not installed yet while storage is blocked"
            );
            std::thread::sleep(std::time::Duration::from_millis(3));
        }

        // Wait until request 2's compile has finished and queued `Navigate(2, 2)` (still blocked on storage).
        let req2_queue_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !app
            .world()
            .resource::<PendingScriptCommands>()
            .has_host_navigation_for((2, 2))
        {
            assert!(std::time::Instant::now() < req2_queue_deadline);
            app.update();
            assert!(
                cursor
                    .read(app.world().resource::<Messages<RuntimeProjectSwitchEvent>>())
                    .next()
                    .is_none()
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        // 3. Now release storage (`hold_for_epoch = None` -> `RuntimeStorageStatus::Ready`) and
        // verify `Applied` emits strictly AFTER `process_script_commands` installs Project B's `StoryRuntime`!
        {
            let mut gate = app.world_mut().resource_mut::<HeldStorageActivity>();
            gate.hold_for_epoch = None;
            gate.held.clear();
        }
        let apply_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut applied_events = Vec::new();
        while applied_events.is_empty() {
            assert!(std::time::Instant::now() < apply_deadline);
            app.update();
            applied_events.extend(
                cursor
                    .read(app.world().resource::<Messages<RuntimeProjectSwitchEvent>>())
                    .cloned(),
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        assert_eq!(applied_events.len(), 1);
        assert!(
            matches!(
                &applied_events[0],
                RuntimeProjectSwitchEvent::Applied {
                    request_id: 2,
                    project_epoch: 2,
                    active_root,
                    entry_script,
                    ..
                } if active_root == &proj_b && entry_script == "boot_b.hks"
            ),
            "expected single Applied event for superseding request 2 after B's story installed, got {applied_events:?}"
        );
        let rt_done = app.world().resource::<ScriptRuntimeState>();
        assert!(rt_done.story().is_some());
        assert_eq!(rt_done.current_script.as_deref(), Some("boot_b.hks"));
        assert_eq!(app.world().resource::<RuntimeControlStatus>().project_epoch, 2);
        assert_eq!(
            app.world().resource::<RuntimeControlStatus>().control_request_id,
            2
        );

        // 4. Cross-project supersession while deferred: switch to `proj_a` (`epoch = 3, req = 3`),
        // hold storage pending for epoch 3, then supersede with broken `proj_broken` (`epoch = 4, req = 4`)
        // before epoch 3 installs! Verify epoch 3 emits terminal `Failed` (superseded) and epoch 4's
        // compile failure rolls all the way back to committed Project B (`epoch = 2`)!
        let proj_broken = base.0.join("proj_broken");
        std::fs::create_dir_all(&proj_broken).unwrap();
        std::fs::write(
            proj_broken.join("settings.hson"),
            ".{ startup: \"broken.hks\" }\n",
        )
        .unwrap();
        std::fs::write(proj_broken.join("broken.hks"), "syntax error @@@@\n").unwrap();

        app.world_mut()
            .resource_mut::<HeldStorageActivity>()
            .hold_for_epoch = Some(3);
        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 3,
            project_epoch: Some(3),
            control: RuntimeControl::SwitchProjectWithStorage {
                root: proj_a.clone(),
                storage_root: Some(storage_a.clone()),
            },
        });
        let ep3_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !app
            .world()
            .resource::<PendingScriptCommands>()
            .has_host_navigation_for((3, 3))
        {
            assert!(std::time::Instant::now() < ep3_deadline);
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        // Release storage right as superseding switch to broken epoch 4 arrives!
        {
            let mut gate = app.world_mut().resource_mut::<HeldStorageActivity>();
            gate.hold_for_epoch = None;
            gate.held.clear();
        }
        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 4,
            project_epoch: Some(4),
            control: RuntimeControl::SwitchProject(proj_broken),
        });
        let ep4_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut step4_events = Vec::new();
        while app.world().resource::<RuntimeControlStatus>().control_request_id != 4 {
            assert!(std::time::Instant::now() < ep4_deadline);
            app.update();
            step4_events.extend(
                cursor
                    .read(app.world().resource::<Messages<RuntimeProjectSwitchEvent>>())
                    .cloned(),
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        step4_events.extend(
            cursor
                .read(app.world().resource::<Messages<RuntimeProjectSwitchEvent>>())
                .cloned(),
        );

        assert!(
            !step4_events
                .iter()
                .any(|ev| matches!(ev, RuntimeProjectSwitchEvent::Applied { .. })),
            "superseded uncommitted epoch 3 must NEVER emit Applied: {step4_events:?}"
        );
        assert!(
            step4_events.iter().any(|ev| matches!(
                ev,
                RuntimeProjectSwitchEvent::Failed {
                    request_id: 3,
                    failed_project_epoch: 3,
                    active_project_epoch: 2,
                    ..
                }
            )),
            "superseded uncommitted epoch 3 must emit terminal Failed: {step4_events:?}"
        );
        assert!(
            step4_events.iter().any(|ev| matches!(
                ev,
                RuntimeProjectSwitchEvent::Failed {
                    request_id: 4,
                    failed_project_epoch: 4,
                    active_project_epoch: 2,
                    active_root,
                    ..
                } if active_root == &proj_b
            )),
            "failed superseding epoch 4 must roll all the way back to committed Project B (epoch 2): {step4_events:?}"
        );
        assert_eq!(
            app.world().resource::<VfsResource>().0.root_path(),
            proj_b.as_path()
        );
        assert_eq!(app.world().resource::<RuntimeControlStatus>().project_epoch, 2);
    }

    #[test]
    fn switch_deferred_navigation_fails_and_rolls_back_on_storage_failure() {
        run_in_isolated_storage_child(
            "switch_deferred_navigation_fails_and_rolls_back_on_storage_failure",
            switch_deferred_navigation_fails_and_rolls_back_on_storage_failure_impl,
        );
    }

    fn switch_deferred_navigation_fails_and_rolls_back_on_storage_failure_impl() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let base = Fixture(
            std::env::temp_dir().join(format!("hiraku-p0b-storage-fail-{}", uuid::Uuid::new_v4())),
        );
        let proj_a = base.0.join("proj_a");
        let storage_a = base.0.join("storage_a");
        let proj_b = base.0.join("proj_b");
        let storage_b = base.0.join("storage_b");
        std::fs::create_dir_all(&proj_a).unwrap();
        std::fs::create_dir_all(&storage_a).unwrap();
        std::fs::create_dir_all(&proj_b).unwrap();
        std::fs::create_dir_all(&storage_b).unwrap();

        std::fs::write(proj_a.join("settings.hson"), ".{ startup: \"startup.hks\" }\n").unwrap();
        std::fs::write(proj_a.join("startup.hks"), "\"Project A live\"\n").unwrap();
        std::fs::write(proj_b.join("settings.hson"), ".{ startup: \"boot_b.hks\" }\n").unwrap();
        std::fs::write(proj_b.join("boot_b.hks"), "\"Project B\"\n").unwrap();

        crate::storage::set_storage_base_path(Some(storage_a.clone()));
        crate::storage::initialize_runtime_storage_for_namespace("hiraku-p0b-fail-init");
        let ready_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !crate::storage::storage_ready() {
            assert!(std::time::Instant::now() < ready_deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        let vfs_a = HdpVfs::new_with_config(&proj_a, "settings.hson", "startup.hks");
        let prog_a = crate::script::project::compile_story_program(&vfs_a, "startup.hks").unwrap();
        let mut rt_a = ScriptRuntimeState::default();
        rt_a.start_story(crate::script::story::StoryRuntime::new(prog_a).unwrap());
        rt_a.current_script = Some("startup.hks".into());
        rt_a.schedule_entry_capture("startup.hks".into());
        let gen_a = rt_a.generation();

        let mut app = setup_production_navigation_test_app(
            &proj_a,
            &storage_a,
            vfs_a,
            rt_a,
            HeldStorageActivity {
                hold_for_epoch: Some(2),
                held: Vec::new(),
            },
        );

        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 11,
            project_epoch: Some(2),
            control: RuntimeControl::SwitchProjectWithStorage {
                root: proj_b.clone(),
                storage_root: Some(storage_b),
            },
        });
        let queue_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !app
            .world()
            .resource::<PendingScriptCommands>()
            .has_host_navigation()
        {
            assert!(std::time::Instant::now() < queue_deadline);
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        // Transition `hiraku_storage` into real `RuntimeStorageStatus::Failed(...)` by pointing a
        // `BufferedStorage` root under a regular file and submitting a write!
        {
            let mut gate = app.world_mut().resource_mut::<HeldStorageActivity>();
            gate.hold_for_epoch = None;
            gate.held.clear();
        }
        let blocking_file = base.0.join("not_a_directory_file");
        std::fs::write(&blocking_file, b"regular file").unwrap();
        let failing_store = hiraku_storage::BufferedStorage::new(
            blocking_file.join("saves"),
            "hiraku.fail",
            "sav",
        );
        hiraku_storage::initialize_runtime("hiraku-p0b-fail-trigger", vec![failing_store.clone()]);
        let _ = failing_store.enqueue_write("probe", b"fail");
        let status_fail_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !matches!(
            hiraku_storage::runtime_status(),
            hiraku_storage::RuntimeStorageStatus::Failed(_)
        ) {
            assert!(std::time::Instant::now() < status_fail_deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        let mut cursor = bevy::ecs::message::MessageCursor::<RuntimeProjectSwitchEvent>::default();
        let fail_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut switch_events = Vec::new();
        while switch_events.is_empty() {
            assert!(std::time::Instant::now() < fail_deadline);
            app.update();
            switch_events.extend(
                cursor
                    .read(app.world().resource::<Messages<RuntimeProjectSwitchEvent>>())
                    .cloned(),
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        assert_eq!(switch_events.len(), 1);
        assert!(
            matches!(
                &switch_events[0],
                RuntimeProjectSwitchEvent::Failed {
                    request_id: 11,
                    failed_project_epoch: 2,
                    active_project_epoch: 1,
                    active_root,
                    error,
                    ..
                } if active_root == &proj_a && error.contains("storage")
            ),
            "storage initialization failure must emit terminal ProjectSwitchFailed and roll back to Project A, got {switch_events:?}"
        );
        assert!(
            !app.world()
                .resource::<PendingScriptCommands>()
                .has_host_navigation(),
            "failed deferred navigation must be purged from PendingScriptCommands on rollback"
        );
        assert_eq!(
            app.world().resource::<VfsResource>().0.root_path(),
            proj_a.as_path()
        );
        let rt_restored = app.world().resource::<ScriptRuntimeState>();
        assert!(rt_restored.story().is_some());
        assert_eq!(rt_restored.current_script.as_deref(), Some("startup.hks"));
        assert_eq!(
            rt_restored.generation(),
            gen_a,
            "mutable ScriptRuntimeState rollback must restore Project A's session generation and entry capture"
        );
        assert!(rt_restored.entry_capture_pending());
        let st = app.world().resource::<RuntimeControlStatus>();
        assert_eq!(st.project_epoch, 1);
        assert!(st.switch_failed);
        assert_eq!(st.restart, RestartState::Failed);
    }

    #[test]
    fn exact_checkpoint_restore_waits_for_completion_and_bounds_stuck_restore_timeout() {
        let root = std::env::temp_dir().join(format!("hiraku-exact-restore-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let source = "\"Line 1\"\n\"Line 2\"\n\"Line 3\"\n";
        std::fs::write(root.join("scene.hks"), source).unwrap();
        let vfs = HdpVfs::new_with_config(&root, "settings.hson", "scene.hks");

        let mut cache = HostCheckpointCache::default();
        cache.reset_for_vfs(&vfs, 1, Some("scene.hks"));
        let rt_l2 = make_stepped_runtime("scene.hks", source, 2);
        cache.record_for_epoch(&vfs, 1, "scene.hks", 2, None, make_cached_checkpoint(&rt_l2));

        let runtime_l3 = make_stepped_runtime("scene.hks", source, 3);
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Font>()
            .init_asset::<Image>()
            .init_asset::<Shader>()
            .add_message::<bevy::window::RequestRedraw>()
            .insert_resource(FrontendState::default())
            .insert_resource(crate::BootRuntimeState { finished: true })
            .insert_resource(runtime_l3)
            .insert_resource(cache)
            .init_resource::<HostSeekTarget>()
            .insert_resource(RuntimeControlStatus {
                project_epoch: 1,
                expected_project_epoch: 1,
                ready: true,
                ..Default::default()
            })
            .add_systems(Update, report_current_script);

        // 1. Trigger exact checkpoint hit (`target_line = 2 == cached_line`): `seek_outcome` MUST
        // stay `None` while `restore_pending` is true, becoming `Some(SeekOutcome::Arrived)` ONLY
        // after async restoration completes!
        {
            let mut redraw_state: bevy::ecs::system::SystemState<crate::redraw::Redraw> =
                bevy::ecs::system::SystemState::new(app.world_mut());
            let mut world_rt = app
                .world_mut()
                .remove_resource::<ScriptRuntimeState>()
                .unwrap();
            let mut world_cache = app
                .world_mut()
                .remove_resource::<HostCheckpointCache>()
                .unwrap();
            let mut world_seek = app
                .world_mut()
                .remove_resource::<HostSeekTarget>()
                .unwrap();
            let mut world_status = app
                .world_mut()
                .remove_resource::<RuntimeControlStatus>()
                .unwrap();
            {
                let mut redraw = redraw_state.get_mut(app.world_mut()).unwrap();
                let req = RuntimeControl::PlayScriptAtLine {
                    path: "scene.hks".into(),
                    line: 2,
                };
                assert!(try_fast_line_jump(
                    &req,
                    7,
                    1,
                    &vfs,
                    &mut world_rt,
                    None,
                    None,
                    &mut world_cache,
                    &mut world_seek,
                    &mut world_status,
                    false,
                    None,
                    &mut redraw,
                ));
            }
            assert!(world_seek.current.is_none());
            assert!(world_seek.pending_exact_restore.is_some());
            assert_eq!(
                world_status.seek_outcome, None,
                "exact checkpoint restore must NOT report Arrived before async restore completes"
            );
            app.world_mut().insert_resource(world_rt);
            app.world_mut().insert_resource(world_cache);
            app.world_mut().insert_resource(world_seek);
            app.world_mut().insert_resource(world_status);
        }

        app.update();
        assert!(app.world().resource::<RuntimeControlStatus>().seeking);
        assert_eq!(app.world().resource::<RuntimeControlStatus>().seek_outcome, None);

        // Simulate async restore completion in `runtime_menu`.
        {
            let mut rt = app.world_mut().resource_mut::<ScriptRuntimeState>();
            rt.host_checkpoint_load_pending = None;
            rt.restore_pending = false;
        }
        app.update();
        assert!(!app.world().resource::<RuntimeControlStatus>().seeking);
        assert_eq!(
            app.world().resource::<RuntimeControlStatus>().seek_outcome,
            Some(SeekOutcome::Arrived)
        );

        // 2. Now simulate a wedged exact checkpoint restore whose deadline expires: must cancel
        // the stuck restore and report `SeekOutcome::TimedOut` + `RestartState::Failed`!
        {
            let mut rt = app.world_mut().resource_mut::<ScriptRuntimeState>();
            rt.restore_pending = true;
            let mut seek = app.world_mut().resource_mut::<HostSeekTarget>();
            seek.last_outcome = None;
            seek.pending_exact_restore = Some(PendingExactRestore {
                started_at: bevy::platform::time::Instant::now(),
                timeout: std::time::Duration::ZERO,
                frames_remaining: 0,
            });
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.restart = RestartState::Applying;
            st.seek_outcome = None;
            st.last_error = None;
        }
        app.update();

        let rt_after = app.world().resource::<ScriptRuntimeState>();
        assert!(
            !rt_after.restore_pending,
            "expired exact-restore deadline must cancel wedged restore_pending"
        );
        let st_after = app.world().resource::<RuntimeControlStatus>();
        assert!(!st_after.seeking);
        assert_eq!(st_after.seek_outcome, Some(SeekOutcome::TimedOut));
        assert_eq!(st_after.restart, RestartState::Failed);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compile_snapshot_hashes_exact_compiled_bytes_under_concurrent_disk_mutation() {
        let root = std::env::temp_dir().join(format!("hiraku-single-snap-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("settings.hson"), ".{ startup: \"entry.hks\" }\n").unwrap();
        std::fs::write(root.join("entry.hks"), "\"Version 1\"\n").unwrap();

        let vfs = HdpVfs::new_with_config(&root, "settings.hson", "entry.hks");
        let (entry_path, snapshot) = vfs.capture_compile_snapshot(None).unwrap();
        assert_eq!(entry_path, "entry.hks");
        let snap_digests = snapshot.source_digests();

        // Mutate BOTH `settings.hson` and `entry.hks` on disk BEFORE seeding/compiling from `snapshot`!
        std::fs::write(root.join("settings.hson"), ".{ startup: \"missing.hks\" }\n").unwrap();
        std::fs::write(root.join("entry.hks"), "syntax error @@@@\n").unwrap();

        vfs.scripts.seed_from_compile_snapshot(&snapshot).unwrap();
        let pinned_vfs = vfs.with_pinned_settings_bytes(snapshot.settings_bytes.clone());
        let compiled = crate::script::project::compile_story_program_detailed(&pinned_vfs, &entry_path);
        assert!(
            compiled.is_ok(),
            "compilation must consume the exact immutable VfsCompileSnapshot bytes rather than re-reading mutated disk files"
        );

        let mut cache = HostCheckpointCache::default();
        cache.reset_for_vfs_with_digests(&vfs, 1, Some(&entry_path), snap_digests);
        assert!(
            !cache.is_fresh(&vfs, 1, &VfsOverlay::default(), &entry_path),
            "HostCheckpointCache::is_fresh must detect that live disk diverged from the compiled snapshot's digests"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn project_switch_overlay_reload_and_failed_switch_rollback_update_blend_space() {
        run_in_isolated_storage_child(
            "project_switch_overlay_reload_and_failed_switch_rollback_update_blend_space",
            project_switch_overlay_reload_and_failed_switch_rollback_update_blend_space_impl,
        );
    }

    fn project_switch_overlay_reload_and_failed_switch_rollback_update_blend_space_impl() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let base = Fixture(
            std::env::temp_dir().join(format!("hiraku-blend-switch-{}", uuid::Uuid::new_v4())),
        );
        let proj_linear = base.0.join("proj_linear");
        let storage_linear = base.0.join("storage_linear");
        let proj_srgb = base.0.join("proj_srgb");
        let storage_srgb = base.0.join("storage_srgb");
        let proj_invalid = base.0.join("proj_invalid");
        std::fs::create_dir_all(&proj_linear).unwrap();
        std::fs::create_dir_all(&storage_linear).unwrap();
        std::fs::create_dir_all(&proj_srgb).unwrap();
        std::fs::create_dir_all(&storage_srgb).unwrap();
        std::fs::create_dir_all(&proj_invalid).unwrap();

        std::fs::write(
            proj_linear.join("settings.hson"),
            ".{ startup: \"startup.hks\" }\n",
        )
        .unwrap();
        std::fs::write(proj_linear.join("startup.hks"), "\"Linear project\"\n").unwrap();

        std::fs::write(
            proj_srgb.join("settings.hson"),
            ".{ startup: \"boot_srgb.hks\", blendSpace: .srgb }\n",
        )
        .unwrap();
        std::fs::write(proj_srgb.join("boot_srgb.hks"), "\"sRGB project\"\n").unwrap();

        std::fs::write(
            proj_invalid.join("settings.hson"),
            ".{ startup: \"broken.hks\", blendSpace: .linear }\n",
        )
        .unwrap();
        std::fs::write(proj_invalid.join("broken.hks"), "syntax error @@@@\n").unwrap();

        crate::storage::set_storage_base_path(Some(storage_linear.clone()));
        crate::storage::initialize_runtime_storage_for_namespace("hiraku-blend-switch-init");
        let ready_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !crate::storage::storage_ready() {
            assert!(std::time::Instant::now() < ready_deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        let vfs_a = HdpVfs::new_with_config(&proj_linear, "settings.hson", "startup.hks");
        let prog_a = crate::script::project::compile_story_program(&vfs_a, "startup.hks").unwrap();
        let mut rt_a = ScriptRuntimeState::default();
        rt_a.start_story(crate::script::story::StoryRuntime::new(prog_a).unwrap());
        rt_a.current_script = Some("startup.hks".into());

        let mut app = setup_production_navigation_test_app(
            &proj_linear,
            &storage_linear,
            vfs_a,
            rt_a,
            HeldStorageActivity::default(),
        );
        assert_eq!(*app.world().resource::<crate::BlendSpace>(), crate::BlendSpace::Linear);

        let pump_until_request = |app: &mut App, req_id: u64, expected_state: RestartState| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                app.update();
                let st = app.world().resource::<RuntimeControlStatus>();
                if st.control_request_id == req_id && st.restart == expected_state {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for req {req_id} -> {expected_state:?}; got {st:?}"
                );
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };

        // 1. Switch from linear project to sRGB project -> BlendSpace::Srgb
        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 1,
            project_epoch: Some(2),
            control: RuntimeControl::SwitchProjectWithStorage {
                root: proj_srgb.clone(),
                storage_root: Some(storage_srgb),
            },
        });
        pump_until_request(&mut app, 1, RestartState::Restarted);
        assert_eq!(*app.world().resource::<crate::BlendSpace>(), crate::BlendSpace::Srgb);

        // 2. Unsaved settings.hson overlay editing `blendSpace: .linear` -> BlendSpace::Linear
        let mut overlay = VfsOverlay::default();
        overlay.insert_text(
            "settings.hson",
            ".{ startup: \"boot_srgb.hks\", blendSpace: .linear }\n",
        );
        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 2,
            project_epoch: Some(2),
            control: RuntimeControl::RestartWithOverlay {
                overlay,
                entry_script: None,
            },
        });
        pump_until_request(&mut app, 2, RestartState::Restarted);
        assert_eq!(*app.world().resource::<crate::BlendSpace>(), crate::BlendSpace::Linear);

        // 3. RestartSavedProject drops unsaved overlay -> restores disk BlendSpace::Srgb
        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 3,
            project_epoch: Some(2),
            control: RuntimeControl::RestartSavedProject,
        });
        pump_until_request(&mut app, 3, RestartState::Restarted);
        assert_eq!(*app.world().resource::<crate::BlendSpace>(), crate::BlendSpace::Srgb);

        // 4. Failed project switch to broken linear project MUST preserve committed BlendSpace::Srgb!
        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 4,
            project_epoch: Some(3),
            control: RuntimeControl::SwitchProject(proj_invalid),
        });
        pump_until_request(&mut app, 4, RestartState::Failed);
        assert_eq!(*app.world().resource::<crate::BlendSpace>(), crate::BlendSpace::Srgb);

        // 5. Switch back to linear project -> BlendSpace::Linear
        app.world_mut().write_message(TaggedRuntimeControl {
            request_id: 5,
            project_epoch: Some(4),
            control: RuntimeControl::SwitchProjectWithStorage {
                root: proj_linear,
                storage_root: Some(storage_linear),
            },
        });
        pump_until_request(&mut app, 5, RestartState::Restarted);
        assert_eq!(*app.world().resource::<crate::BlendSpace>(), crate::BlendSpace::Linear);
    }

    #[test]
    fn host_checkpoint_cache_monotonic_forward_recording_and_branch_divergence() {
        use crate::script::replay::{InputKind, ReplayJournal, ReplayPoint};
        use crate::state::{SaveGameData, StoredValue};

        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = Fixture(
            std::env::temp_dir().join(format!("hiraku-cp-monotonic-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir_all(&root.0).unwrap();
        std::fs::write(root.0.join("settings.hson"), ".{ startup: \"long.hks\" }\n").unwrap();
        std::fs::write(root.0.join("long.hks"), "\"Line 1\"\n").unwrap();

        let vfs = HdpVfs::new_with_config(&root.0, "settings.hson", "long.hks");
        let mut cache = HostCheckpointCache::default();
        cache.reset_for_vfs(&vfs, 1, Some("long.hks"));

        let mut journal = ReplayJournal::new("long.hks".into(), 12345);
        journal.complete = true;

        // Monotonically record 300 lines (exceeding MAX_HOST_CHECKPOINTS = 256).
        let mut saved_at_260 = None;
        for line in 1..=300usize {
            journal
                .dialogue(&ReplayPoint {
                    script: "long.hks".into(),
                    signature: format!("line_{line}"),
                })
                .unwrap();
            let mut save = SaveGameData::default();
            save.replay = Some(journal.clone());
            let cp = CachedJumpCheckpoint::new_for_test(
                Arc::new(save),
                line as u64,
                Some(journal.anchor()),
            );
            cache.record_for_epoch(&vfs, 1, "long.hks", line, Some(&journal), cp);
            if line == 260 {
                saved_at_260 = Some(journal.clone());
            }
        }

        assert!(cache.lineage_chain_verified);
        assert_eq!(cache.max_recorded_event_count, 300);
        assert_eq!(cache.entries.len(), MAX_HOST_CHECKPOINTS);
        // Line 300 is hit cleanly on the live journal.
        assert_eq!(
            cache
                .best_at_or_before("long.hks", 300, Some(&journal))
                .map(|(l, _)| l),
            Some(300)
        );
        // Evicted line 10 is no longer present; line 260 is present.
        assert_eq!(
            cache
                .best_at_or_before("long.hks", 260, Some(&journal))
                .map(|(l, _)| l),
            Some(260)
        );

        // Diverge after line 260 (take an alternate choice at event 261) and record line 261:
        // must immediately purge lines 261..=300 while keeping surviving ancestors <= 260!
        let mut branch_b = saved_at_260.expect("journal at 260");
        branch_b.input(
            InputKind::Choice,
            ReplayPoint {
                script: "long.hks".into(),
                signature: "branch_choice".into(),
            },
            StoredValue::Int(1),
        );
        let mut save_b = SaveGameData::default();
        save_b.replay = Some(branch_b.clone());
        let cp_b = CachedJumpCheckpoint::new_for_test(
            Arc::new(save_b),
            261,
            Some(branch_b.anchor()),
        );
        cache.record_for_epoch(&vfs, 1, "long.hks", 261, Some(&branch_b), cp_b);

        assert_eq!(
            cache
                .best_at_or_before("long.hks", 300, Some(&branch_b))
                .map(|(l, _)| l),
            Some(261),
            "diverged branch B must purge old lines 262..=300 and match new line 261"
        );
        assert_eq!(
            cache
                .best_at_or_before("long.hks", 260, Some(&branch_b))
                .map(|(l, _)| l),
            Some(260),
            "common ancestor line 260 must survive divergence"
        );
        // Continuing monotonically forward on branch B re-enables O(1) fast-path extension.
        branch_b
            .dialogue(&ReplayPoint {
                script: "long.hks".into(),
                signature: "line_262_b".into(),
            })
            .unwrap();
        let mut save_b2 = SaveGameData::default();
        save_b2.replay = Some(branch_b.clone());
        let cp_b2 = CachedJumpCheckpoint::new_for_test(
            Arc::new(save_b2),
            262,
            Some(branch_b.anchor()),
        );
        cache.record_for_epoch(&vfs, 1, "long.hks", 262, Some(&branch_b), cp_b2);
        assert_eq!(cache.max_recorded_event_count, 262);
        assert_eq!(
            cache
                .best_at_or_before("long.hks", 300, Some(&branch_b))
                .map(|(l, _)| l),
            Some(262)
        );
    }
}
