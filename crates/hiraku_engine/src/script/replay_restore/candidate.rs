use std::collections::BTreeMap;
use std::sync::Arc;

use hiraku_script::Value;

use crate::{
    scene::composition::CompositionCommand,
    script::{
        capabilities::{StoryEffect, StoryWait},
        entry_baseline::ScriptEntryBaseline,
        navigation::{NavigationKind, NavigationRequest, NavigationReset, resolve_navigation_path},
        project::Widening,
        replay::{InputKind, ReplayCursor, ReplayJournal, ReplayPoint, ReplayProgress, boundary},
        story::{
            ScriptBootstrap, StoryProgram, StoryRuntime, StoryRuntimeEvent, canvas_size_from_vfs,
            compile_story_program, restore_dialogue_mount,
        },
        story_runtime::StoryRuntimeError,
        stored_value_to_hks,
        ui::{UiContext, UiPayload},
        ui_vm::validate_ui_project_entry,
    },
    state::{MountedUiOverlay, StoredValue},
    storage::UserSettings,
    vfs::VfsResource,
};

use super::{
    divergence::{DivergenceReason, RecoveryMode, RecoveryOutcome, ReplayOrigin, SafeReplayPosition},
    history::{PreparedHistory, RecoveryHistory, SavedHistorySource},
    presentation::{Presentation, RecoveredPresentation, RecoveryAssets},
};

const MAX_REPLAY_ITERATIONS: usize = 1_000_000;
const MAX_IDLE_STEPS: usize = 128;

type PendingUi<'a> = Option<(String, &'a [UiPayload])>;

/// Coherent output produced by a completed replay recovery run.
pub(crate) struct PreparedRecovery {
    pub(crate) bootstrap: ScriptBootstrap,
    pub(crate) program: StoryProgram,
    pub(crate) presentation: RecoveredPresentation,
    pub(crate) history: PreparedHistory,
    pub(crate) outcome: RecoveryOutcome,
}

/// Internal result of running a single isolated `ReplayCandidate`.
pub(super) enum CandidateRun {
    /// Candidate reached the exact destination or released cleanly in place.
    Ready(PreparedRecovery),
    /// Candidate encountered a dirty/unsafe divergence and must be discarded
    /// and re-run deterministically from the same origin up to `target` (or
    /// restarted at the pristine entry if `target` is `None`).
    Rewind {
        target: Option<SafeReplayPosition>,
        reason: DivergenceReason,
    },
}

/// Single unified replay candidate used for both `ScriptEntry` local replay and
/// `SessionEntry` full replay.
pub(super) struct ReplayCandidate {
    pub(super) origin: ReplayOrigin,
    pub(super) story: StoryRuntime,
    pub(super) path: String,
    pub(super) entry_baseline: Option<Arc<ScriptEntryBaseline>>,
    pub(super) start_event_index: usize,
    pub(super) presentation: Presentation,
    pub(super) history: RecoveryHistory,
    pub(super) ui_registry: BTreeMap<String, String>,
    pub(super) mounted_ui_overlays: BTreeMap<String, MountedUiOverlay>,
    pub(super) composition_held: bool,
    pub(super) last_safe_boundary: Option<SafeReplayPosition>,
    pub(super) legacy_run_start: Option<SafeReplayPosition>,
    pub(super) boundary_ordinal: usize,
}

impl ReplayCandidate {
    /// Constructs a local replay candidate seeded from a validated
    /// `ScriptEntryBaseline`, retrying `Widening::Libraries` and
    /// `Widening::Full` whenever `StoryEntryImportError::needs_wider_program()`
    /// is true.
    pub(super) fn from_entry(
        vfs: &VfsResource,
        baseline: &Arc<ScriptEntryBaseline>,
        journal: &ReplayJournal,
        settings: &UserSettings,
        saved_history: SavedHistorySource<'_>,
        preferred_program: Option<&StoryProgram>,
    ) -> Result<Self, String> {
        baseline.validate()?;
        // Verify anchor integrity before doing compilation or import work.
        journal
            .playback_from(&baseline.replay_start)
            .map_err(|error| error.to_string())?;
        let start_event_index = usize::try_from(baseline.replay_start.event_index)
            .map_err(|_| "baseline replay event index overflow".to_string())?;

        let canvas_size = canvas_size_from_vfs(&vfs.0);
        let entry_path = &baseline.entry_script;
        let initial_program = compile_story_program(&vfs.0, entry_path).or_else(|error| {
            preferred_program
                .and_then(|p| p.for_path(entry_path))
                .ok_or(error)
        })?;
        let mut story = StoryRuntime::from_entry_snapshot(
            initial_program,
            &baseline.session,
            canvas_size,
        );
        let libraries = baseline.library_paths();
        let mut stage = None;
        while let Err(error) = &story
            && error.needs_wider_program()
            && let Some(wider) = Widening::next(stage)
        {
            let wider_program = wider.compile(&vfs.0, entry_path, &libraries)?;
            story = StoryRuntime::from_entry_snapshot(
                wider_program,
                &baseline.session,
                canvas_size,
            );
            stage = Some(wider);
        }
        let mut story = story.map_err(|error| error.to_string())?;
        story.set_screen_effects(settings.screen_effects);
        story
            .set_globals(crate::script::capabilities::engine_globals(settings))
            .map_err(|error| error.to_string())?;

        let presentation = Presentation::from_baseline(baseline);
        let history = RecoveryHistory::from_baseline(baseline, saved_history);
        let ui_registry = baseline.ui_registry.clone();
        let mounted_ui_overlays = baseline.mounted_ui_overlays.clone();
        story.synchronize_input_mode(&presentation.scene.input_mode);
        story.synchronize_ui_roles(&ui_registry);

        Ok(Self {
            origin: ReplayOrigin::ScriptEntry,
            story,
            path: entry_path.clone(),
            entry_baseline: Some(baseline.clone()),
            start_event_index,
            presentation,
            history,
            ui_registry,
            mounted_ui_overlays,
            composition_held: false,
            last_safe_boundary: None,
            legacy_run_start: None,
            boundary_ordinal: 0,
        })
    }

    /// Constructs a full replay candidate starting from `journal.entry_script`.
    pub(super) fn from_session(
        vfs: &VfsResource,
        journal: &ReplayJournal,
        settings: &UserSettings,
        preferred_program: Option<&StoryProgram>,
        fallback_ui_registry: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        journal.playback().map_err(|error| error.to_string())?;
        let entry_path = journal.entry_script.clone();
        let program = compile_story_program(&vfs.0, &entry_path).or_else(|error| {
            preferred_program
                .and_then(|p| p.for_path(&entry_path))
                .ok_or(error)
        })?;
        let mut story = StoryRuntime::new_with_modules(program, vfs.0.custom_modules())
            .map_err(|error| error.to_string())?;
        story.set_canvas_size(canvas_size_from_vfs(&vfs.0));
        story.set_screen_effects(settings.screen_effects);
        story
            .set_globals(crate::script::capabilities::engine_globals(settings))
            .map_err(|error| error.to_string())?;

        // Retain the saved UI registry as a compatibility fallback for
        // session-reset saves; registrations encountered during replay replace
        // it. Mounted presentation is rebuilt from scratch.
        let ui_registry = fallback_ui_registry.clone();
        story.synchronize_ui_roles(&ui_registry);

        Ok(Self {
            origin: ReplayOrigin::SessionEntry,
            story,
            path: entry_path,
            entry_baseline: None,
            start_event_index: 0,
            presentation: Presentation::empty(),
            history: RecoveryHistory::empty(),
            ui_registry,
            mounted_ui_overlays: BTreeMap::new(),
            composition_held: false,
            last_safe_boundary: None,
            legacy_run_start: None,
            boundary_ordinal: 0,
        })
    }

    /// Runs the unified replay loop until completion, soft-release, rewind
    /// request, or hard error.
    ///
    /// When `stop_at` is `Some((target, reason))`, the candidate runs
    /// deterministically up to `target` and releases right before answering it
    /// with `reason`.
    pub(super) fn run(
        mut self,
        vfs: &VfsResource,
        journal: &ReplayJournal,
        settings: &UserSettings,
        mode: RecoveryMode,
        stop_at: Option<(&SafeReplayPosition, DivergenceReason)>,
    ) -> Result<CandidateRun, String> {
        let mut cursor = match &self.entry_baseline {
            Some(baseline) => journal
                .playback_from(&baseline.replay_start)
                .map_err(|error| error.to_string())?,
            None => journal.playback().map_err(|error| error.to_string())?,
        };
        let mut assets = RecoveryAssets::new(vfs);
        let mut dialogue = String::new();
        let mut idle_steps = 0usize;

        for _ in 0..MAX_REPLAY_ITERATIONS {
            self.story.replay_inputs(cursor.native_inputs());
            let event = match self.story.step() {
                Ok(event) => event,
                Err(error) => {
                    return self.handle_step_error(error, mode);
                }
            };
            // Drain frozen text records before presentation/history processes
            // the step's event so localized backlog entries preserve templates.
            self.history.push_text_records(self.story.take_text_records());
            if let Some(current) = self.story.current_script() {
                self.path = current.to_owned();
            }

            let (inputs, unrecordable) = self.story.take_native_trace();
            if unrecordable {
                let reason = DivergenceReason::NativeDiverged(
                    "native input cannot be restored deterministically".into(),
                );
                return self.rewind_or_err(mode, reason, "native input cannot be restored deterministically");
            }
            for (point, value) in inputs {
                let recorded = match cursor.peek_input(InputKind::Native, &point) {
                    Ok(recorded) => recorded,
                    Err(error) => {
                        let msg = error.to_string();
                        return self.rewind_or_err(
                            mode,
                            DivergenceReason::NativeDiverged(msg.clone()),
                            &msg,
                        );
                    }
                };
                if recorded != value {
                    let msg = "recorded native input changed during replay";
                    return self.rewind_or_err(
                        mode,
                        DivergenceReason::NativeDiverged(msg.into()),
                        msg,
                    );
                }
                cursor.commit_input();
            }

            let Some(mut event) = event else {
                idle_steps += 1;
                if idle_steps >= MAX_IDLE_STEPS {
                    let msg = "deterministic replay stalled before an external boundary";
                    return self.rewind_or_err(mode, DivergenceReason::ReplayStalled, msg);
                }
                continue;
            };
            idle_steps = 0;

            if let StoryRuntimeEvent::Effect(effect) | StoryRuntimeEvent::TaskEffect { effect, .. } =
                &event
            {
                let effect_path = match &event {
                    StoryRuntimeEvent::TaskEffect { instance, .. } => {
                        self.story.effect_origin(*instance).unwrap_or(&self.path)
                    }
                    _ => &self.path,
                };
                if let Err(error) =
                    self.presentation
                        .record(effect.clone(), effect_path, &mut assets, &mut self.history)
                {
                    return self.rewind_or_err(
                        mode,
                        DivergenceReason::RuntimeError(error.clone()),
                        &error,
                    );
                }
                match effect {
                    StoryEffect::Composition(command) => {
                        self.composition_held = matches!(command, CompositionCommand::Capture);
                    }
                    StoryEffect::SetUiRole { role, component } => match component {
                        Some(component) => {
                            self.ui_registry
                                .insert(role.as_key().into(), component.as_ref().clone());
                        }
                        None => {
                            self.ui_registry.remove(role.as_key());
                        }
                    },
                    StoryEffect::Say { .. }
                    | StoryEffect::PresentDialogue { .. }
                    | StoryEffect::ContinueDialogue { .. }
                    | StoryEffect::ShowPrinter
                        if matches!(event, StoryRuntimeEvent::Effect(_)) =>
                    {
                        if let Some(component) = self.ui_registry.get("dialogue") {
                            restore_dialogue_mount(&mut self.mounted_ui_overlays, component)?;
                        }
                    }
                    StoryEffect::MountUiOverlay {
                        name,
                        component,
                        arguments,
                        lifetime: None,
                    } => {
                        let encoded = arguments
                            .iter()
                            .map(|value| self.story.encode_ui_payload(value))
                            .collect::<Result<Vec<_>, _>>()
                            .map_err(|error| error.to_string());
                        let encoded = match encoded {
                            Ok(encoded) => encoded,
                            Err(error) => {
                                return self.rewind_or_err(
                                    mode,
                                    DivergenceReason::RuntimeError(error.clone()),
                                    &error,
                                );
                            }
                        };
                        self.mounted_ui_overlays.insert(
                            name.clone(),
                            MountedUiOverlay {
                                component: component.as_ref().clone(),
                                arguments: encoded,
                            },
                        );
                    }
                    StoryEffect::MountUiOverlay {
                        name,
                        lifetime: Some(_),
                        ..
                    }
                    | StoryEffect::UnmountUiOverlay { name, .. } => {
                        self.mounted_ui_overlays.remove(name);
                    }
                    _ => (),
                }
            }

            // A recorded deadline replaces this host wait, not its response.
            if self.story.replay_deadline_due() {
                continue;
            }

            if let Some(point) = boundary(&self.path, &mut dialogue, &event)? {
                let current_ordinal = self.boundary_ordinal;
                self.boundary_ordinal = self.boundary_ordinal.saturating_add(1);
                let current_pos = SafeReplayPosition {
                    event_index: cursor.verified_event_end(),
                    boundary_ordinal: current_ordinal,
                    boundary: point.clone(),
                };

                // Recorded answers can advance without rendering. Only a renderable
                // interaction can become a rewind target or a live destination.
                let boundary_ui = self.validate_boundary_ui(vfs, &event);

                // If this is a deterministic rewind pass, stop right before
                // answering the target safe boundary.
                if let Some((target, reason)) = &stop_at {
                    if current_ordinal == target.boundary_ordinal
                        && current_pos.event_index == target.event_index
                        && current_pos.boundary == target.boundary
                    {
                        let origin = self.origin;
                        return self.release_at_boundary(
                            &cursor,
                            journal,
                            boundary_ui?,
                            point,
                            RecoveryOutcome::Released {
                                origin,
                                reason: reason.clone(),
                            },
                        );
                    }
                    if current_ordinal > target.boundary_ordinal {
                        return Err("rewind pass overshot its target safe boundary".into());
                    }
                }

                let release_safe = boundary_ui.is_ok()
                    && !self.composition_held
                    && !self.presentation.has_unreconstructable_movies()
                    && self.story.at_snapshot_boundary();
                if matches!(event, StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance))
                    && cursor.next_is_legacy_dialogue_run()
                    && release_safe
                {
                    self.legacy_run_start = Some(current_pos.clone());
                }
                if release_safe
                    && !cursor.is_in_legacy_dialogue_run()
                    && matches!(
                        event,
                        StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)
                            | StoryRuntimeEvent::Choice { .. }
                            | StoryRuntimeEvent::OpenUi { .. }
                    )
                {
                    self.last_safe_boundary = Some(current_pos);
                }

                // 1. Journal exhausted: verify exact destination or soft-release.
                if cursor.exhausted() {
                    match cursor.finish(&point) {
                        Ok(()) => {
                            let pending_ui = match boundary_ui {
                                Ok(ui) => ui,
                                Err(err) => {
                                    return self.rewind_or_err(
                                        mode,
                                        DivergenceReason::MissingUi(err.clone()),
                                        &err,
                                    );
                                }
                            };
                            if self.composition_held {
                                let msg = "the replay destination is inside a frozen stage composition";
                                return self.rewind_or_err(
                                    mode,
                                    DivergenceReason::FrozenComposition,
                                    msg,
                                );
                            }
                            if self.presentation.has_unreconstructable_movies() {
                                let msg = "the replay destination has an active movie whose frame cannot be reconstructed";
                                return self.rewind_or_err(
                                    mode,
                                    DivergenceReason::UnsupportedMovie,
                                    msg,
                                );
                            }
                            let origin = self.origin;
                            return self.release_at_boundary(
                                &cursor,
                                journal,
                                pending_ui,
                                point,
                                RecoveryOutcome::Replayed { origin },
                            );
                        }
                        Err(error) => {
                            if mode == RecoveryMode::Strict {
                                return Err(error.to_string());
                            }
                            let reason = match &event {
                                StoryRuntimeEvent::RandomInt { .. } => {
                                    DivergenceReason::RandomBoundsChanged
                                }
                                _ => DivergenceReason::DestinationChanged,
                            };
                            return self.soft_release_or_rewind(
                                &cursor,
                                journal,
                                boundary_ui,
                                point,
                                reason,
                            );
                        }
                    }
                }

                // 2. Recorded UI navigation at this boundary.
                if cursor.next_kind() == Some(&InputKind::Navigation) {
                    let peeked = cursor.peek_input(InputKind::Navigation, &point);
                    match peeked {
                        Ok(StoredValue::String(request_str)) => {
                            match hiraku_script::hson::from_str::<NavigationRequest>(&request_str) {
                                Ok(request) => {
                                    if matches!(
                                        event,
                                        StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)
                                            | StoryRuntimeEvent::Choice { .. }
                                    ) {
                                        self.history.consume_settled_markers();
                                    }
                                    cursor.commit_input();
                                    event =
                                        StoryRuntimeEvent::Effect(StoryEffect::Navigate(request));
                                    // Fall through to navigation handler below.
                                }
                                Err(error) => {
                                    if mode == RecoveryMode::Strict {
                                        return Err(error.to_string());
                                    }
                                    return self.soft_release_or_rewind(
                                        &cursor,
                                        journal,
                                        boundary_ui,
                                        point,
                                        DivergenceReason::NavigationChanged,
                                    );
                                }
                            }
                        }
                        Ok(_) => {
                            if mode == RecoveryMode::Strict {
                                return Err("invalid recorded UI navigation".into());
                            }
                            return self.soft_release_or_rewind(
                                &cursor,
                                journal,
                                boundary_ui,
                                point,
                                DivergenceReason::NavigationChanged,
                            );
                        }
                        Err(error) => {
                            if mode == RecoveryMode::Strict {
                                return Err(error.to_string());
                            }
                            return self.soft_release_or_rewind(
                                &cursor,
                                journal,
                                boundary_ui,
                                point,
                                DivergenceReason::NavigationChanged,
                            );
                        }
                    }
                } else {
                    // 3. Normal interaction / random boundary: two-phase peek + validate BEFORE resume + commit!
                    match &event {
                        StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance) => {
                            match cursor.peek_dialogue(&point) {
                                Ok(pending) => {
                                    if !self.story.accepts_boundary_response(&Value::Unit) {
                                        let msg = "story refused dialogue advance response";
                                        return self.rewind_or_err(
                                            mode,
                                            DivergenceReason::RuntimeError(msg.into()),
                                            msg,
                                        );
                                    }
                                    if let Err(error) = self.story.resume(Value::Unit) {
                                        let msg = error.to_string();
                                        return self.rewind_or_err(
                                            mode,
                                            DivergenceReason::RuntimeError(msg.clone()),
                                            &msg,
                                        );
                                    }
                                    self.presentation
                                        .advance_dialogue(assets.clear_on_advance(), &mut self.story);
                                    self.history.consume_settled_markers();
                                    cursor.commit_dialogue(pending);
                                    if !cursor.is_in_legacy_dialogue_run() {
                                        self.legacy_run_start = None;
                                    }
                                    continue;
                                }
                                Err(error) => {
                                    if mode == RecoveryMode::Strict {
                                        return Err(error.to_string());
                                    }
                                    if cursor.is_in_legacy_dialogue_run() {
                                        let target = self
                                            .legacy_run_start
                                            .take()
                                            .or_else(|| self.last_safe_boundary.take());
                                        return Ok(CandidateRun::Rewind {
                                            target,
                                            reason: DivergenceReason::LegacyDialogueRunChanged,
                                        });
                                    }
                                    return self.soft_release_or_rewind(
                                        &cursor,
                                        journal,
                                        boundary_ui,
                                        point,
                                        DivergenceReason::DialogueChanged,
                                    );
                                }
                            }
                        }
                        StoryRuntimeEvent::Choice { .. } => {
                            match cursor.peek_input(InputKind::Choice, &point) {
                                Ok(stored) => {
                                    let value = stored_value_to_hks(stored);
                                    if !self.story.accepts_choice_response(&value) {
                                        if mode == RecoveryMode::Strict {
                                            return Err(
                                                "recorded choice selection is no longer valid"
                                                    .into(),
                                            );
                                        }
                                        return self.soft_release_or_rewind(
                                            &cursor,
                                            journal,
                                            boundary_ui,
                                            point,
                                            DivergenceReason::ChoiceChanged,
                                        );
                                    }
                                    if let Err(error) = self.story.resume(value) {
                                        let msg = error.to_string();
                                        return self.rewind_or_err(
                                            mode,
                                            DivergenceReason::RuntimeError(msg.clone()),
                                            &msg,
                                        );
                                    }
                                    self.history.consume_settled_markers();
                                    cursor.commit_input();
                                    continue;
                                }
                                Err(error) => {
                                    if mode == RecoveryMode::Strict {
                                        return Err(error.to_string());
                                    }
                                    return self.soft_release_or_rewind(
                                        &cursor,
                                        journal,
                                        boundary_ui,
                                        point,
                                        DivergenceReason::ChoiceChanged,
                                    );
                                }
                            }
                        }
                        StoryRuntimeEvent::OpenUi { target, origin, .. } => {
                            let role_ok = target
                                .resolve(&self.ui_registry, origin.as_deref())
                                .is_ok();
                            match cursor.peek_input(InputKind::UiResult, &point) {
                                Ok(stored) => {
                                    let decoded = UiPayload::from_replay(stored)
                                        .and_then(|payload| self.story.decode_ui_payload(&payload));
                                    match decoded {
                                        Ok(value)
                                            if role_ok
                                                && self.story.accepts_boundary_response(&value) =>
                                        {
                                            if let Err(error) = self.story.resume(value) {
                                                let msg = error.to_string();
                                                return self.rewind_or_err(
                                                    mode,
                                                    DivergenceReason::RuntimeError(msg.clone()),
                                                    &msg,
                                                );
                                            }
                                            cursor.commit_input();
                                            continue;
                                        }
                                        Ok(_) | Err(_) => {
                                            if mode == RecoveryMode::Strict {
                                                return Err(
                                                    "recorded UI result no longer matches component"
                                                        .into(),
                                                );
                                            }
                                            return self.soft_release_or_rewind(
                                                &cursor,
                                                journal,
                                                boundary_ui,
                                                point,
                                                DivergenceReason::UiChanged,
                                            );
                                        }
                                    }
                                }
                                Err(error) => {
                                    if mode == RecoveryMode::Strict {
                                        return Err(error.to_string());
                                    }
                                    return self.soft_release_or_rewind(
                                        &cursor,
                                        journal,
                                        boundary_ui,
                                        point,
                                        DivergenceReason::UiChanged,
                                    );
                                }
                            }
                        }
                        StoryRuntimeEvent::RandomInt { .. } => {
                            match cursor.peek_input(InputKind::Random, &point) {
                                Ok(stored) => {
                                    let value = stored_value_to_hks(stored);
                                    if self.story.accepts_boundary_response(&value) {
                                        if let Err(error) = self.story.resume(value) {
                                            let msg = error.to_string();
                                            return self.rewind_or_err(
                                                mode,
                                                DivergenceReason::RuntimeError(msg.clone()),
                                                &msg,
                                            );
                                        }
                                        cursor.commit_input();
                                        continue;
                                    }
                                    if mode == RecoveryMode::Strict {
                                        return Err(
                                            "recorded random draw is outside current bounds".into(),
                                        );
                                    }
                                    return self.soft_release_or_rewind(
                                        &cursor,
                                        journal,
                                        boundary_ui,
                                        point,
                                        DivergenceReason::RandomBoundsChanged,
                                    );
                                }
                                Err(error) => {
                                    if mode == RecoveryMode::Strict {
                                        return Err(error.to_string());
                                    }
                                    return self.soft_release_or_rewind(
                                        &cursor,
                                        journal,
                                        boundary_ui,
                                        point,
                                        DivergenceReason::RandomBoundsChanged,
                                    );
                                }
                            }
                        }
                        _ => return Err("unsupported replay boundary".into()),
                    }
                }
            }

            // 4. Non-boundary runtime events and navigation.
            match event {
                StoryRuntimeEvent::CancelEffect {
                    effect: StoryEffect::Composition(_),
                    ..
                } => {
                    self.composition_held = false;
                }
                StoryRuntimeEvent::CancelEffect {
                    instance,
                    effect:
                        StoryEffect::PlaySfxChannel {
                            channel,
                            looped: true,
                            ..
                        },
                    ..
                } => {
                    if self
                        .presentation
                        .story_loops_mut()
                        .get(&channel)
                        .is_some_and(|sound| sound.owner == instance)
                    {
                        self.presentation.story_loops_mut().remove(&channel);
                    }
                }
                StoryRuntimeEvent::CancelEffect {
                    effect: StoryEffect::MovieBackground { operation, .. },
                    ..
                } => {
                    self.presentation.record_movie_stopped(Some(operation));
                }
                StoryRuntimeEvent::TaskEffect {
                    instance,
                    effect:
                        StoryEffect::PlaySfxChannel {
                            channel,
                            path,
                            volume,
                            looped,
                            ..
                        },
                    ..
                } => {
                    // Missing task SFX completes without replacing the current
                    // channel, just as at live ingress. Never decode historical audio.
                    let sfx_exists = assets.audio()?.resolve_sfx(&path).is_some();
                    if sfx_exists {
                        if let Some(old) = self.presentation.story_loops_mut().remove(&channel) {
                            self.story
                                .complete_task_effect(old.owner)
                                .map_err(|error| error.to_string())?;
                        }
                        self.presentation.clear_named_music(&channel);
                        if looped {
                            self.presentation.story_loops_mut().insert(
                                channel,
                                crate::scene::story_loops::LoopSnapshot::playing(
                                    path, instance, volume,
                                ),
                            );
                            // A loop remains an outstanding, cancellable operation.
                            continue;
                        }
                    }
                    self.story
                        .complete_task_effect(instance)
                        .map_err(|error| error.to_string())?;
                }
                StoryRuntimeEvent::TaskEffect {
                    instance,
                    effect: StoryEffect::StopSfxChannel { channel, .. },
                    ..
                } => {
                    if let Some(old) = self.presentation.story_loops_mut().remove(&channel) {
                        self.story
                            .complete_task_effect(old.owner)
                            .map_err(|error| error.to_string())?;
                    }
                    self.presentation.clear_named_music(&channel);
                    self.story
                        .complete_task_effect(instance)
                        .map_err(|error| error.to_string())?;
                }
                StoryRuntimeEvent::TaskEffect {
                    instance,
                    effect: StoryEffect::SetSfxChannelVolume { channel, volume, .. },
                    ..
                } => {
                    if let Some(sound) = self.presentation.story_loops_mut().get_mut(&channel) {
                        sound.volume = volume;
                    }
                    self.presentation.set_named_music_volume(&channel, volume);
                    self.story
                        .complete_task_effect(instance)
                        .map_err(|error| error.to_string())?;
                }
                StoryRuntimeEvent::TaskEffect { instance, .. } => {
                    self.story
                        .complete_task_effect(instance)
                        .map_err(|error| error.to_string())?;
                }
                StoryRuntimeEvent::Wait(_) => {
                    self.story
                        .resume(Value::Unit)
                        .map_err(|error| error.to_string())?;
                }
                StoryRuntimeEvent::Effect(StoryEffect::Navigate(request)) => {
                    if let Some(run) =
                        self.handle_navigation(vfs, &cursor, journal, settings, mode, request)?
                    {
                        return Ok(run);
                    }
                }
                StoryRuntimeEvent::Completed(_) => {
                    let msg = "story completed before the saved destination";
                    return self.rewind_or_err(
                        mode,
                        DivergenceReason::EarlyTermination(msg.into()),
                        msg,
                    );
                }
                StoryRuntimeEvent::Effect(StoryEffect::Exit) => {
                    let msg = "story exited before the saved destination";
                    return self.rewind_or_err(
                        mode,
                        DivergenceReason::EarlyTermination(msg.into()),
                        msg,
                    );
                }
                _ => (),
            }
        }

        let msg = "deterministic replay exceeded its execution budget";
        self.rewind_or_err(mode, DivergenceReason::ExecutionBudgetExceeded, msg)
    }

    /// Finalizes a pristine entry restart without executing any instructions
    /// of the modified script, truncating the journal to `self.start_event_index`
    /// and clearing the destination.
    pub(super) fn finalize_entry_restart(
        mut self,
        journal: &ReplayJournal,
        reason: DivergenceReason,
    ) -> Result<PreparedRecovery, String> {
        if !self.story.at_snapshot_boundary() {
            return Err("entry restart candidate is not at a clean snapshot boundary".into());
        }
        self.presentation.disable_playback_automation();
        self.story.finish_replay();
        let rebuilt_journal = ReplayProgress::at(self.start_event_index, None)
            .build_journal(journal)
            .map_err(|error| error.to_string())?;
        let startup_script = self
            .story
            .entry_path()
            .ok_or("story has no entry path")?
            .to_owned();
        let snapshot = self.story.snapshot().map_err(|error| error.to_string())?;
        let program = self.story.entry_program();
        let bootstrap = ScriptBootstrap {
            replay: Some(rebuilt_journal),
            requires_exit_checkpoint: false,
            startup_script,
            values: BTreeMap::new(),
            snapshot: Some(snapshot),
            pending_ui_screen: None,
            pending_ui_arguments: Vec::new(),
            ui_registry: self.ui_registry,
            mounted_ui_overlays: self.mounted_ui_overlays,
            entry_baseline: self.entry_baseline,
        };
        Ok(PreparedRecovery {
            bootstrap,
            program,
            presentation: self.presentation.finish(),
            history: self.history.finish(),
            outcome: RecoveryOutcome::RestartedEntry { reason },
        })
    }

    fn validate_boundary_ui<'a>(
        &self,
        vfs: &VfsResource,
        event: &'a StoryRuntimeEvent,
    ) -> Result<PendingUi<'a>, String> {
        let validate = |component: &str| -> Result<(), String> {
            let globals = self.story.export_globals().map_err(|error| error.to_string())?;
            let values = crate::script::hks_globals_to_stored(&globals)
                .map_err(|error| error.to_string())?;
            validate_ui_project_entry(&vfs.0, component, &UiContext::new(values))
                .map_err(|error| error.to_string())
        };
        match event {
            StoryRuntimeEvent::Choice { .. } => {
                let component = self
                    .ui_registry
                    .get("choice")
                    .ok_or("UI role `choice` has no binding")?;
                validate(component)?;
                Ok(None)
            }
            StoryRuntimeEvent::OpenUi {
                target,
                origin,
                arguments,
            } => {
                let component = target.resolve(&self.ui_registry, origin.as_deref())?;
                validate(&component)?;
                Ok(Some((component, arguments)))
            }
            _ => Ok(None),
        }
    }

    fn handle_step_error(
        self,
        error: StoryRuntimeError,
        mode: RecoveryMode,
    ) -> Result<CandidateRun, String> {
        let detail = error.to_string();
        if mode == RecoveryMode::Strict {
            return Err(detail);
        }
        let reason = match &error {
            StoryRuntimeError::ReplayDivergence(msg) => DivergenceReason::DeadlineDiverged(msg.clone()),
            _ if error.is_replay_divergence() => DivergenceReason::NativeDiverged(detail.clone()),
            _ => DivergenceReason::RuntimeError(detail.clone()),
        };
        Ok(CandidateRun::Rewind {
            target: self.last_safe_boundary,
            reason,
        })
    }

    fn rewind_or_err(
        self,
        mode: RecoveryMode,
        reason: DivergenceReason,
        strict_message: &str,
    ) -> Result<CandidateRun, String> {
        if mode == RecoveryMode::Strict {
            return Err(strict_message.to_owned());
        }
        Ok(CandidateRun::Rewind {
            target: self.last_safe_boundary,
            reason,
        })
    }

    fn soft_release_or_rewind(
        mut self,
        cursor: &ReplayCursor<'_>,
        journal: &ReplayJournal,
        boundary_ui: Result<PendingUi<'_>, String>,
        point: ReplayPoint,
        reason: DivergenceReason,
    ) -> Result<CandidateRun, String> {
        let pending_ui = match boundary_ui {
            Ok(ui) => ui,
            Err(err) => {
                return Ok(CandidateRun::Rewind {
                    target: self.legacy_run_start.take().or(self.last_safe_boundary),
                    reason: DivergenceReason::MissingUi(err),
                });
            }
        };
        // Never release mid-legacy-dialogue-run regardless of what divergent
        // boundary was encountered (Choice, OpenUi, RandomInt, Navigation, etc.):
        // intermediate advances inside a compressed run are unverified.
        if cursor.is_in_legacy_dialogue_run() {
            let target = self
                .legacy_run_start
                .take()
                .or_else(|| self.last_safe_boundary.take());
            return Ok(CandidateRun::Rewind {
                target,
                reason: DivergenceReason::LegacyDialogueRunChanged,
            });
        }
        if self.composition_held
            || self.presentation.has_unreconstructable_movies()
            || !self.story.at_snapshot_boundary()
        {
            let fallback_reason = if self.composition_held {
                DivergenceReason::FrozenComposition
            } else if self.presentation.has_unreconstructable_movies() {
                DivergenceReason::UnsupportedMovie
            } else {
                reason
            };
            return Ok(CandidateRun::Rewind {
                target: self.last_safe_boundary,
                reason: fallback_reason,
            });
        }
        let origin = self.origin;
        self.release_at_boundary(
            cursor,
            journal,
            pending_ui,
            point,
            RecoveryOutcome::Released { origin, reason },
        )
    }

    fn release_at_boundary(
        mut self,
        cursor: &ReplayCursor<'_>,
        journal: &ReplayJournal,
        pending_ui: PendingUi<'_>,
        point: ReplayPoint,
        outcome: RecoveryOutcome,
    ) -> Result<CandidateRun, String> {
        if cursor.is_in_legacy_dialogue_run() {
            return Err("cannot release inside an unverified legacy dialogue run".into());
        }
        if self.composition_held {
            return Err("the replay destination is inside a frozen stage composition".into());
        }
        if self.presentation.has_unreconstructable_movies() {
            return Err(
                "the replay destination has an active movie whose frame cannot be reconstructed"
                    .into(),
            );
        }
        if !self.story.at_snapshot_boundary() {
            return Err("candidate is not at a clean snapshot boundary".into());
        }
        let (pending_ui_screen, pending_ui_arguments) = match pending_ui {
            Some((screen, arguments)) => (Some(screen), arguments.to_vec()),
            None => (None, Vec::new()),
        };

        // On any soft-release, disable latched playback automation so the
        // player observes the recovered interaction instead of auto-skipping.
        if matches!(outcome, RecoveryOutcome::Released { .. }) {
            self.presentation.disable_playback_automation();
        }

        self.story.finish_replay();
        let rebuilt_journal = cursor
            .progress(Some(point))
            .build_journal(journal)
            .map_err(|error| error.to_string())?;
        let startup_script = self
            .story
            .entry_path()
            .ok_or("story has no entry path")?
            .to_owned();
        let snapshot = self.story.snapshot().map_err(|error| error.to_string())?;
        let program = self.story.entry_program();

        let bootstrap = ScriptBootstrap {
            replay: Some(rebuilt_journal),
            requires_exit_checkpoint: false,
            startup_script,
            values: BTreeMap::new(),
            snapshot: Some(snapshot),
            pending_ui_screen,
            pending_ui_arguments,
            ui_registry: self.ui_registry,
            mounted_ui_overlays: self.mounted_ui_overlays,
            entry_baseline: self.entry_baseline,
        };
        Ok(CandidateRun::Ready(PreparedRecovery {
            bootstrap,
            program,
            presentation: self.presentation.finish(),
            history: self.history.finish(),
            outcome,
        }))
    }

    fn handle_navigation(
        &mut self,
        vfs: &VfsResource,
        cursor: &ReplayCursor<'_>,
        journal: &ReplayJournal,
        settings: &UserSettings,
        mode: RecoveryMode,
        request: NavigationRequest,
    ) -> Result<Option<CandidateRun>, String> {
        let next_path = resolve_navigation_path(
            &vfs.0,
            request.origin.as_deref().or(Some(&self.path)),
            &request.path,
        );
        if request.kind == NavigationKind::Call {
            if let Err(error) = self.story.enter_call(&next_path) {
                let msg = error.to_string();
                if mode == RecoveryMode::Strict {
                    return Err(msg);
                }
                return Ok(Some(CandidateRun::Rewind {
                    target: self.last_safe_boundary.take(),
                    reason: DivergenceReason::NavigationChanged,
                }));
            }
            self.path = self
                .story
                .current_script()
                .map(str::to_owned)
                .unwrap_or(next_path);
            return Ok(None);
        }

        // Terminal `goto` during local `ScriptEntry` replay means the current
        // script structurally jumped away before reaching the saved destination.
        // In Soft mode, do NOT consume the old script's remaining inputs against
        // unrelated destination content!
        if self.origin == ReplayOrigin::ScriptEntry && mode == RecoveryMode::Soft {
            if let Some(target) = self.last_safe_boundary.take() {
                return Ok(Some(CandidateRun::Rewind {
                    target: Some(target),
                    reason: DivergenceReason::NavigationChanged,
                }));
            }
            // No prior safe boundary in this script: prepare the fresh
            // destination and release cleanly at its pristine entry with the
            // obsolete journal suffix discarded.
            let next = match self.prepare_goto_target(vfs, &next_path, &request, settings) {
                Ok(next) => next,
                Err(_) => {
                    return Ok(Some(CandidateRun::Rewind {
                        target: None,
                        reason: DivergenceReason::NavigationChanged,
                    }));
                }
            };
            self.adopt_goto_target(next, next_path, &request);
            if !self.story.at_snapshot_boundary() {
                return Ok(Some(CandidateRun::Rewind {
                    target: None,
                    reason: DivergenceReason::NavigationChanged,
                }));
            }
            self.presentation.disable_playback_automation();
            self.story.finish_replay();
            let startup_script = self
                .story
                .entry_path()
                .ok_or("story has no entry path")?
                .to_owned();
            let rebuilt_journal = if request.reset == NavigationReset::Session {
                ReplayJournal::recording(startup_script.clone())
            } else {
                cursor
                    .progress(None)
                    .build_journal(journal)
                    .map_err(|error| error.to_string())?
            };
            let snapshot = self.story.snapshot().map_err(|error| error.to_string())?;
            let program = self.story.entry_program();
            let bootstrap = ScriptBootstrap {
                replay: Some(rebuilt_journal),
                requires_exit_checkpoint: false,
                startup_script,
                values: BTreeMap::new(),
                snapshot: Some(snapshot),
                pending_ui_screen: None,
                pending_ui_arguments: Vec::new(),
                ui_registry: std::mem::take(&mut self.ui_registry),
                mounted_ui_overlays: std::mem::take(&mut self.mounted_ui_overlays),
                entry_baseline: None,
            };
            let presentation = std::mem::take(&mut self.presentation).finish();
            let history = std::mem::replace(&mut self.history, RecoveryHistory::empty()).finish();
            return Ok(Some(CandidateRun::Ready(PreparedRecovery {
                bootstrap,
                program,
                presentation,
                history,
                outcome: RecoveryOutcome::Released {
                    origin: self.origin,
                    reason: DivergenceReason::NavigationChanged,
                },
            })));
        }

        let next = match self.prepare_goto_target(vfs, &next_path, &request, settings) {
            Ok(next) => next,
            Err(error) => {
                if mode == RecoveryMode::Strict {
                    return Err(error);
                }
                return Ok(Some(CandidateRun::Rewind {
                    target: self.last_safe_boundary.take(),
                    reason: DivergenceReason::NavigationChanged,
                }));
            }
        };
        self.adopt_goto_target(next, next_path, &request);
        Ok(None)
    }

    fn prepare_goto_target(
        &self,
        vfs: &VfsResource,
        next_path: &str,
        request: &NavigationRequest,
        settings: &UserSettings,
    ) -> Result<StoryRuntime, String> {
        let program = match self.story.program_for_path(next_path) {
            Some(program) => program,
            None => compile_story_program(&vfs.0, next_path)?,
        };
        let mut next =
            StoryRuntime::prepare_navigation(program, Some(&self.story), request, settings);
        let mut stage = None;
        while let Err(error) = &next
            && error.needs_wider_program()
            && let Some(wider) = Widening::next(stage)
        {
            let wider_program = wider.compile(&vfs.0, next_path, &self.story.library_paths())?;
            next = StoryRuntime::prepare_navigation(
                wider_program,
                Some(&self.story),
                request,
                settings,
            );
            stage = Some(wider);
        }
        next.map_err(|error| error.to_string())
    }

    fn adopt_goto_target(
        &mut self,
        mut next: StoryRuntime,
        next_path: String,
        request: &NavigationRequest,
    ) {
        self.composition_held = false;
        // Goto cancels operations from the departing VM even when it retains
        // presentation; `story.call` above retains their ownership.
        self.presentation.story_loops_mut().clear();
        if request.reset != NavigationReset::None {
            self.presentation.reset();
            self.mounted_ui_overlays.clear();
        }
        if request.reset == NavigationReset::Session {
            self.history.reset_session();
            next.inherit_reset_identities(&self.story);
        } else {
            next.adopt_session(&mut self.story, request.reset == NavigationReset::Presentation);
            for effect in next.take_scope_restorations() {
                match effect {
                    StoryEffect::InputMode(mut mode) => {
                        if request.reset == NavigationReset::None {
                            mode.clamp_playback();
                            self.presentation.scene.input_mode = mode;
                        }
                    }
                    StoryEffect::SetUiRole { role, component } => match component {
                        Some(component) => {
                            self.ui_registry
                                .insert(role.as_key().into(), component.as_ref().clone());
                        }
                        None => {
                            self.ui_registry.remove(role.as_key());
                        }
                    },
                    _ => {}
                }
            }
        }
        next.synchronize_input_mode(&self.presentation.scene.input_mode);
        next.synchronize_ui_roles(&self.ui_registry);
        self.path = next
            .entry_path()
            .map(str::to_owned)
            .unwrap_or(next_path);
        self.story = next;
        self.entry_baseline = None;
    }
}
