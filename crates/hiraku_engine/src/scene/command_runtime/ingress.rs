use crate::scene::command_runtime::{AnimationCommand, AudioCommand, BTreeMap, CameraCommand, CharacterCommand, DialogueCommand, DialogueHistoryState, PendingScriptCommands, QueuedSceneCommand, RuntimeCommand, SceneSharedState, ScriptCommand, ScriptResponse, ScriptResponseMessage, ScriptRuntimeState, StageCommand, StoredValue, StoryRuntime, TextureCatalog, UiFailure, UiInput, UiPlacement, UserSettings, VfsResource, warn};
use crate::scene::DialogueState;
use bevy::prelude::*;
use crate::script::story::StoryRuntimeEvent;
use crate::script::capabilities::StoryEffect;
use crate::script::replay::{InputKind, ReplayJournal};
use crate::{script::story::{ScriptRequestId, UiCommand, script_command_from_effect, VideoCommand, VoicePlaybackMode}, glossary::TermCatalog, audio::AudioCatalog};

pub(in crate::scene) fn fail_runtime(runtime: &mut ScriptRuntimeState, pending: &mut PendingScriptCommands, title: &str, error: &str) {
    runtime.composition = crate::scene::composition::CompositionState::Idle;
    runtime.fail(format!("{title}: {error}"));
    restore_failed_scopes(runtime, pending);
}

fn restore_failed_scopes(runtime: &mut ScriptRuntimeState, pending: &mut PendingScriptCommands) {
    pending.discard_failed_story_commands();
    for effect in runtime.take_scope_restorations() {
        match effect {
            StoryEffect::InputMode(mode) => { pending.enqueue_host(ScriptCommand::Runtime(RuntimeCommand::InputMode(mode))); }
            StoryEffect::SetUiRole { role, component } => runtime.apply_role_update(role, component),
            _ => unreachable!("scope restoration contains only policy or binding changes"),
        }
    }
}

fn effect_origin(runtime: &ScriptRuntimeState, instance: Option<crate::script::story::EffectInstanceId>) -> Option<&str> {
    instance.and_then(|instance| runtime.story().and_then(|story| story.effect_origin(instance)))
        .or(runtime.current_script.as_deref())
}

fn register_request(runtime: &mut ScriptRuntimeState, pending: &mut PendingScriptCommands,
    instance: Option<crate::script::story::EffectInstanceId>) -> Option<ScriptRequestId> {
    let result = match instance {
        Some(instance) => runtime.register_effect_request(instance),
        None => runtime.register_boundary_request(),
    };
    match result {
        Ok(request) => Some(request),
        Err(error) => { fail_runtime(runtime, pending, "failed to bind script request", &error); None }
    }
}

fn complete_short_circuited_task(
    runtime: &mut ScriptRuntimeState,
    pending: &mut PendingScriptCommands,
    instance: crate::script::story::EffectInstanceId,
) -> bool {
    if let Some(story) = runtime.story_mut()
        && let Err(error) = story.complete_task_effect(instance)
    {
        fail_runtime(
            runtime,
            pending,
            "failed to complete task effect",
            &error.to_string(),
        );
        return false;
    }
    true
}

fn pending_has_curtain_wait(pending: &PendingScriptCommands) -> bool {
    pending.items.iter().any(|queued| {
        matches!(
            queued.command,
            QueuedSceneCommand::Script(ScriptCommand::Stage(StageCommand::AwaitCurtain { .. }))
        )
    })
}

fn pending_has_scene_effect_wait(pending: &PendingScriptCommands) -> bool {
    pending.items.iter().any(|queued| {
        matches!(
            queued.command,
            QueuedSceneCommand::Script(ScriptCommand::Animation(AnimationCommand::Scene { .. }))
        )
    })
}

fn pending_has_dialogue_mutation(pending: &PendingScriptCommands) -> bool {
    pending.items.iter().any(|queued| {
        matches!(
            queued.command,
            QueuedSceneCommand::Script(ScriptCommand::Dialogue(
                DialogueCommand::Say { .. }
                    | DialogueCommand::Present { .. }
                    | DialogueCommand::Continue { .. }
                    | DialogueCommand::ClearText
            ))
        )
    })
}

fn picture_known_non_video(
    id: &str,
    shared: &SceneSharedState,
    pending: &PendingScriptCommands,
) -> bool {
    use crate::scene::pictures::PictureCommand as P;
    let mut state = shared.0.pictures.get(id).map(|picture| picture.video.is_none());
    for queued in &pending.items {
        let QueuedSceneCommand::Script(ScriptCommand::Stage(StageCommand::Picture(command))) =
            &queued.command
        else {
            continue;
        };
        match command {
            P::Show {
                id: target, video, ..
            } if target == id => {
                state = Some(video.is_none());
            }
            P::Hide {
                id: target,
                seconds,
                ..
            }
            | P::Exit {
                id: target,
                seconds,
                ..
            } if target == id && *seconds <= 0.0 => {
                state = None;
            }
            P::Clear => {
                state = None;
            }
            _ => {}
        }
    }
    state == Some(true)
}

fn actor_motion_ready_for_instant_snap(
    actor_id: &str,
    shared: &SceneSharedState,
    pending: &PendingScriptCommands,
    stage: Option<&crate::scene::StageState>,
) -> bool {
    if shared
        .0
        .actor_motions
        .get(actor_id)
        .is_some_and(|motion| !motion.finished)
    {
        return false;
    }
    if stage.is_some_and(|stage| {
        stage.character_exiting.contains(actor_id)
            || stage.pending_character_restore.iter().any(|part| {
                crate::scene::character::restored_character_actor_id(&part.id) == Some(actor_id)
            })
    }) {
        return false;
    }
    !pending.items.iter().any(|queued| match &queued.command {
        QueuedSceneCommand::Script(ScriptCommand::Character(
            CharacterCommand::Motion { actor_id: id, .. }
            | CharacterCommand::StopMotion { actor_id: id }
            | CharacterCommand::StartJitter { actor_id: id, .. }
            | CharacterCommand::Show { actor_id: id, .. },
        )) => id == actor_id,
        QueuedSceneCommand::Script(ScriptCommand::Character(CharacterCommand::Hide {
            actor_id: target,
            ..
        })) => target.as_deref().is_none_or(|id| id == actor_id),
        _ => false,
    })
}

fn try_short_circuit_task_command(
    command: &mut ScriptCommand,
    instance: crate::script::story::EffectInstanceId,
    commands: &mut Commands,
    shared_state: &SceneSharedState,
    pending_script_commands: &PendingScriptCommands,
    stage: Option<&crate::scene::StageState>,
) -> bool {
    use crate::scene::effect_wait::{SceneEffect, SceneEffectOwners};
    use crate::scene::pictures::PictureCommand as P;

    match command {
        ScriptCommand::Stage(StageCommand::SetBackground {
            fade, animation_id, ..
        }) => {
            *fade = None;
            *animation_id = None;
            true
        }
        ScriptCommand::Stage(StageCommand::SetCurtain { fade, mask, .. })
            if mask.is_none()
                && !stage.is_some_and(|s| s.overlay.is_none())
                && !pending_has_curtain_wait(pending_script_commands) =>
        {
            *fade = None;
            commands.queue(|world: &mut World| {
                if let Some(mut owners) = world.get_resource_mut::<SceneEffectOwners>() {
                    owners.0.remove("curtain");
                }
            });
            true
        }
        ScriptCommand::Stage(StageCommand::Picture(picture))
            if !pending_has_scene_effect_wait(pending_script_commands) =>
        {
            match picture {
                P::Show {
                    id,
                    video: None,
                    seconds,
                    ..
                } => {
                    *seconds = 0.0;
                    let id = id.clone();
                    commands.queue(move |world: &mut World| {
                        if let Some(mut owners) = world.get_resource_mut::<SceneEffectOwners>() {
                            owners.2.remove(&id);
                            owners.0.remove(&format!("picture-show:{id}"));
                            owners.0.remove(&format!("picture-motion:{id}"));
                            owners.0.remove(&format!("picture-tint:{id}"));
                            owners.0.remove(&format!("picture-blur:{id}"));
                        }
                    });
                    true
                }
                P::Hide { id, seconds, .. } => {
                    *seconds = 0.0;
                    let id = id.clone();
                    commands.queue(move |world: &mut World| {
                        if let Some(mut owners) = world.get_resource_mut::<SceneEffectOwners>() {
                            owners.2.remove(&id);
                            owners.0.remove(&format!("picture-show:{id}"));
                        }
                    });
                    true
                }
                P::Exit { id, seconds, .. } => {
                    *seconds = 0.0;
                    let id = id.clone();
                    commands.queue(move |world: &mut World| {
                        if let Some(mut owners) = world.get_resource_mut::<SceneEffectOwners>() {
                            owners.2.remove(&id);
                            owners.0.remove(&format!("picture-motion:{id}"));
                        }
                    });
                    true
                }
                P::Clear => {
                    commands.queue(|world: &mut World| {
                        if let Some(mut owners) = world.get_resource_mut::<SceneEffectOwners>() {
                            owners.2.clear();
                            owners.0.remove("picture-clear");
                        }
                    });
                    true
                }
                P::StopMotion { id } => {
                    let key = format!("picture-motion:{id}");
                    commands.queue(move |world: &mut World| {
                        if let Some(mut owners) = world.get_resource_mut::<SceneEffectOwners>() {
                            owners.0.remove(&key);
                        }
                    });
                    true
                }
                P::Transform { id, seconds, .. } | P::Oscillate { id, seconds, .. }
                    if picture_known_non_video(id, shared_state, pending_script_commands) =>
                {
                    *seconds = 0.0;
                    let key = format!("picture-motion:{id}");
                    commands.queue(move |world: &mut World| {
                        if let Some(mut owners) = world.get_resource_mut::<SceneEffectOwners>() {
                            owners.0.remove(&key);
                        }
                    });
                    true
                }
                P::AnimateX {
                    id, step_seconds, ..
                } if picture_known_non_video(id, shared_state, pending_script_commands) => {
                    *step_seconds = 0.0;
                    let key = format!("picture-motion:{id}");
                    commands.queue(move |world: &mut World| {
                        if let Some(mut owners) = world.get_resource_mut::<SceneEffectOwners>() {
                            owners.0.remove(&key);
                        }
                    });
                    true
                }
                P::Tint { id, seconds, .. }
                    if picture_known_non_video(id, shared_state, pending_script_commands) =>
                {
                    *seconds = 0.0;
                    let key = format!("picture-tint:{id}");
                    commands.queue(move |world: &mut World| {
                        if let Some(mut owners) = world.get_resource_mut::<SceneEffectOwners>() {
                            owners.0.remove(&key);
                        }
                    });
                    true
                }
                P::Blur { id, seconds, .. }
                    if picture_known_non_video(id, shared_state, pending_script_commands) =>
                {
                    *seconds = 0.0;
                    let key = format!("picture-blur:{id}");
                    commands.queue(move |world: &mut World| {
                        if let Some(mut owners) = world.get_resource_mut::<SceneEffectOwners>() {
                            owners.0.remove(&key);
                        }
                    });
                    true
                }
                _ => false,
            }
        }
        ScriptCommand::Camera(CameraCommand::Set {
            duration,
            animation_id,
            ..
        }) => {
            *duration = std::time::Duration::ZERO;
            *animation_id = None;
            true
        }
        ScriptCommand::Camera(CameraCommand::Shake {
            duration,
            animation_id,
            instance: owner,
            reconnect,
            ..
        }) => {
            *owner = Some(instance);
            *reconnect = false;
            *duration = std::time::Duration::ZERO;
            *animation_id = None;
            true
        }
        ScriptCommand::Character(
            CharacterCommand::Tint {
                actor_id,
                animation,
                animation_id,
                ..
            }
            | CharacterCommand::ColorGrade {
                actor_id,
                animation,
                animation_id,
                ..
            }
            | CharacterCommand::Blur {
                actor_id,
                animation,
                animation_id,
                ..
            },
        ) if !shared_state.0.actor_exits.contains_key(actor_id) => {
            animation.seconds = 0.0;
            *animation_id = None;
            true
        }
        ScriptCommand::Character(CharacterCommand::Motion {
            actor_id,
            transition,
            animation_id,
            ..
        }) if actor_motion_ready_for_instant_snap(
            actor_id,
            shared_state,
            pending_script_commands,
            stage,
        ) =>
        {
            transition.animation.seconds = 0.0;
            *animation_id = None;
            true
        }
        ScriptCommand::Character(CharacterCommand::Show {
            actor_id,
            fade,
            dissolve,
            animation_id,
            placement_animation,
            placement_animation_id,
            ..
        }) => {
            *fade = Some(std::time::Duration::ZERO);
            *dissolve = None;
            *animation_id = None;
            *placement_animation = Some(crate::script::animation::AnimationSpec::Linear(0.0, false));
            *placement_animation_id = None;
            let actor = actor_id.clone();
            commands.queue(move |world: &mut World| {
                if let Some(mut owners) = world.get_resource_mut::<SceneEffectOwners>() {
                    owners.1.remove(&actor);
                }
            });
            true
        }
        ScriptCommand::Character(CharacterCommand::Hide {
            actor_id, duration, ..
        }) if !pending_has_scene_effect_wait(pending_script_commands) => {
            *duration = std::time::Duration::ZERO;
            let key = SceneEffect::HideCharacter(actor_id.clone()).key();
            commands.queue(move |world: &mut World| {
                if let Some(mut owners) = world.get_resource_mut::<SceneEffectOwners>() {
                    owners.0.remove(&key);
                }
            });
            true
        }
        ScriptCommand::Camera(
            CameraCommand::PostProcess { .. }
            | CameraCommand::LayerShader { .. }
            | CameraCommand::SetPersistentShake(_),
        )
        | ScriptCommand::Stage(StageCommand::SetActorDepth { .. })
        | ScriptCommand::Character(
            CharacterCommand::StopMotion { .. } | CharacterCommand::StartJitter { .. },
        ) => true,
        _ => false,
    }
}

fn observe_replay_boundary(runtime: &mut ScriptRuntimeState, event: &StoryRuntimeEvent) {
    let script = runtime.current_script.clone().unwrap_or_default();
    let journal = runtime
        .replay
        .get_or_insert_with(|| ReplayJournal::new(script.clone(), 0));
    match crate::script::replay::boundary(&script, &mut runtime.replay_dialogue, event) {
        Ok(Some(point)) if journal.destination.is_none() => journal.destination = Some(point),
        Ok(_) => (),
        Err(error) => {
            journal.complete = false;
            warn!("could not record replay boundary: {error}");
        }
    }
}
fn record_replay_response(runtime: &mut ScriptRuntimeState, response: &ScriptResponse) {
    let Some(journal) = runtime.replay.as_mut() else {
        return;
    };
    let Some(point) = journal.destination.clone() else {
        return;
    };
    match response {
        ScriptResponse::Continue if point.signature.starts_with("dialogue:") => {
            if let Err(error) = journal.dialogue(&point) {
                journal.complete = false;
                warn!("could not record dialogue continuation: {error}");
            }
        }
        ScriptResponse::Choice(value) => {
            journal.input(InputKind::Choice, point, value.clone());
        }
        ScriptResponse::UiResult(value) => {
            match value.replay_value() {
                Ok(value) => journal.input(InputKind::UiResult, point, value),
                Err(_) => { journal.destination = None; journal.complete = false; }
            }
        }
        _ => {
            journal.destination = None;
        }
    }
}



/// UI components under the conventional `ui/` directory are package-rooted.
fn record_native_progress(runtime: &mut ScriptRuntimeState) {
    if let Some(path) = runtime.story().and_then(StoryRuntime::current_script)
        && runtime.current_script.as_deref() != Some(path)
    {
        runtime.current_script = Some(path.to_owned());
    }
    if let Some(story) = runtime.story_mut() {
        let (inputs, unrecordable) = story.take_native_trace();
        let script = &runtime.current_script;
        let journal = runtime.replay.get_or_insert_with(|| {
            ReplayJournal::new(script.clone().unwrap_or_default(), 0)
        });
        journal.complete &= !unrecordable;
        for (point, value) in inputs {
            journal.input(InputKind::Native, point, value);
        }
    }
}

pub(crate) fn poll_story_completions(
    mut redraw: crate::redraw::Redraw,
    mut runtime: ResMut<ScriptRuntimeState>,
    mut response_messages: MessageReader<ScriptResponseMessage>,
    mut pending_script_commands: ResMut<PendingScriptCommands>,
    exit: Option<Res<crate::runtime_control::ExitDrain>>,
) {
    for message in response_messages.read() {
        runtime.accept_response(message.clone());
    }
    runtime.settle_storage_write();
    if runtime.is_failed() || runtime.needs_failure_cleanup() {
        restore_failed_scopes(&mut runtime, &mut pending_script_commands);
        return;
    }
    if exit.as_ref().is_some_and(|exit| exit.is_pending()) {
        if runtime.story().is_some_and(StoryRuntime::has_pending_native_io)
            && let Err(error) = runtime.cancel_pending_requests()
        {
            crate::script::emit_script_diagnostic("failed to cancel Story during exit", &error.to_string());
        }
        return;
    }
    if let Some(story) = runtime.story_mut()
        && let Err(error) = story.poll_native_io()
    {
        fail_runtime(&mut runtime, &mut pending_script_commands, "HKS native IO failed", &error.to_string());
        return;
    }
    // Release Writing only with the corresponding replay observation published.
    record_native_progress(&mut runtime);
    if runtime.story().is_some_and(StoryRuntime::has_pending_native_io)
        && !hiraku_storage::has_runtime_waker()
    {
        redraw.request();
    }
}

pub(crate) fn drive_story_runtime(
    mut commands: Commands,
    mut redraw: crate::redraw::Redraw,
    dependencies: Res<crate::dependencies::ScriptDependencies>,
    mut runtime: ResMut<ScriptRuntimeState>,
    mut pending_script_commands: ResMut<PendingScriptCommands>,
    textures: Option<Res<TextureCatalog>>,
    terms: Option<Res<TermCatalog>>,
    audio: Option<Res<AudioCatalog>>,
    movies: Option<Res<crate::movie::MovieCatalog>>,
    vfs: Res<VfsResource>,
    (user_settings, printer_settings): (Res<UserSettings>, Option<Res<crate::vfs::settings::PrinterSettings>>),
    models: Res<crate::ui::UiModels>,
    mut shared_state: ResMut<SceneSharedState>,
    mut history: ResMut<DialogueHistoryState>,
    mut playback: Option<ResMut<DialogueState>>,
    (save_captures, exit, stage, mut host_seek, host_pause, scene_clock, fast_forward, mut screen_state): (
        Query<(), With<crate::scene::save_preview::PendingSlotMutation>>,
        Option<Res<crate::runtime_control::ExitDrain>>,
        Option<Res<crate::scene::StageState>>,
        Option<ResMut<crate::runtime_control::HostSeekTarget>>,
        Option<Res<crate::stage_inspect::HostPauseState>>,
        Option<Res<Time<crate::scene::clock::SceneClock>>>,
        Option<Res<crate::scene::playback::FastForward>>,
        Option<ResMut<crate::scene::ScreenUiState>>,
    ),
) {
    if runtime.is_failed() || runtime.needs_failure_cleanup() {
        restore_failed_scopes(&mut runtime, &mut pending_script_commands);
        return;
    }
    if exit.as_ref().is_some_and(|exit| exit.is_pending()) { return; }
    if !save_captures.is_empty() {
        return;
    }

    if runtime.restore_pending || !crate::storage::storage_ready() || dependencies.loading
        || pending_script_commands.is_preparing() {
        return;
    }
    if runtime.entry_capture_pending() {
        redraw.request();
        return;
    }
    // Menu loads and baseline-seeded recovery may commit after this frame's
    // character reconciliation. Do not dispatch residual actor commands or bind
    // restored exits before baseline actor roots exist.
    if (!shared_state.0.actor_exits.is_empty() || runtime.restore_batch_size > 0)
        && stage.as_deref().is_some_and(|stage| !stage.pending_character_restore.is_empty()) {
        redraw.request();
        return;
    }

    runtime.synchronize_input_mode(&shared_state.0.input_mode);
    let is_paused = host_pause.as_ref().map_or_else(
        || scene_clock.as_ref().is_some_and(|c| c.context().paused),
        |p| p.paused,
    );
    if !is_paused
        && let Some(seek) = host_seek.as_deref_mut()
    {
        seek.paused_barrier = None;
        seek.clear_paused_settle();
    }
    if let Some(story) = runtime.story_mut() {
        story.set_screen_effects(user_settings.screen_effects);
        story.set_localization(models.localization.clone());
        let barrier = host_seek
            .as_deref()
            .filter(|_| is_paused)
            .and_then(|s| s.paused_barrier.as_ref())
            .map(|b| (b.target_script.as_str(), b.target_line));
        story.sync_paused_line_barrier(barrier);
    }

    if !runtime.story().is_some_and(StoryRuntime::navigation_pending) {
        for (request, response) in std::mem::take(&mut runtime.response_inbox) {
            let result = runtime.consume_response(request, &response);
            match result {
                Ok(crate::script::story::ResponseDisposition::BoundaryResumed) => {
                    if matches!(response, ScriptResponse::Choice(_)) {
                        history.seek.answered(request);
                    }
                    if matches!(response, ScriptResponse::Choice(_))
                        && let Some((skip, auto)) = shared_state.0.choice_playback.take() {
                        let mode = &mut shared_state.0.input_mode;
                        mode.fast_forward = skip && user_settings.reading.skip_after_choice;
                        mode.auto = auto && user_settings.reading.auto_after_choice;
                        mode.clamp_playback();
                        if let Some(d) = playback.as_mut() {
                            d.fast_forward_held = std::mem::take(&mut d.choice_held) && d.hold_down
                                && user_settings.reading.skip_after_choice && mode.enabled && mode.permissions.fast_forward;
                        }
                        runtime.synchronize_input_mode(mode);
                    }
                    runtime.pending_ui_screen = None;
                    runtime.pending_ui_arguments.clear();
                    record_replay_response(&mut runtime, &response);
                }
                Ok(crate::script::story::ResponseDisposition::Rejected) => {
                    crate::script::emit_script_diagnostic(
                        "UI response rejected",
                        "response did not satisfy the active story boundary; waiting request remains active",
                    );
                    if matches!(response, ScriptResponse::Choice(_) | ScriptResponse::UiResult(_))
                        && runtime.owns_request(request)
                        && let Some(screen) = screen_state.as_deref_mut()
                        && screen.active_root.is_some()
                        && screen.waiting.is_none()
                        && screen.stack.iter().all(|(_, waiting)| *waiting != Some(request))
                    {
                        screen.waiting = Some(request);
                    }
                }
                Ok(_) => (),
                Err(error) => {
                    fail_runtime(&mut runtime, &mut pending_script_commands,
                        "failed to consume script response", &error.to_string());
                    return;
                }
            }
        }
    }

    // Submit consecutive non-blocking effects as one presentation batch. A
    // frame per effect exposes intermediate states (clear -> hide -> show).
    // Navigation and host waits remain barriers: later code must observe ECS
    // dispatch/results, not run ahead of them. Bound work for responsive input.
    let clock_instant = !is_paused
        && scene_clock
            .as_deref()
            .is_some_and(|clock| clock.context().instant);
    let mut input_allows_skip = shared_state.0.input_mode.enabled
        && shared_state.0.input_mode.permissions.fast_forward;
    let mut was_latched_ff = shared_state.0.input_mode.fast_forward;
    let mut script_stopped_latched_ff = false;
    let batch_size = 256usize.saturating_add(std::mem::take(&mut runtime.restore_batch_size));
    let mut instruction_allowance = 10_000u32;
    for _ in 0..batch_size {
        let restored_instance = runtime.story().and_then(StoryRuntime::restored_effect_instance);
        let event = match runtime.story_mut() {
            Some(story) => match story.step_with_budget(&mut instruction_allowance) {
                Ok(event) => event,
                Err(error) => {
                    fail_runtime(&mut runtime, &mut pending_script_commands, "HKS runtime failed", &error.to_string());
                    None
                }
            },
            None => None,
        };
        // Presentation translates story text through these frozen records,
        // so they must reach history before the event is dispatched.
        if let Some(story) = runtime.story_mut() {
            history.pending_sources.extend(story.take_text_records());
            let discard = history.pending_sources.len().saturating_sub(64);
            history.pending_sources.drain(..discard);
        }
        record_native_progress(&mut runtime);
        pending_script_commands.current_provenance =
            runtime.story().and_then(StoryRuntime::last_event_provenance);
        let host_seeking = host_seek.as_deref().is_some_and(|seek_res| {
            let Some(seek) = seek_res.current.as_ref() else {
                return false;
            };
            let has_paused_barrier = is_paused
                && seek_res.paused_barrier.as_ref().is_some_and(|b| {
                    b.target_script == seek.target_script && b.target_line == seek.target_line
                })
                && runtime
                    .story()
                    .is_some_and(StoryRuntime::has_paused_line_barrier);
            if has_paused_barrier {
                true
            } else {
                let arrived = runtime.current_script.as_deref()
                    == Some(seek.target_script.as_str())
                    && runtime
                        .story()
                        .and_then(StoryRuntime::current_line)
                        .is_some_and(|line| line >= seek.target_line);
                !arrived
            }
        });
        let player_instant_skip = !is_paused
            && input_allows_skip
            && !fast_forward
                .as_deref()
                .is_some_and(|ff| ff.active && ff.capturing_world)
            && (history.seek.forward.is_some()
                || (!script_stopped_latched_ff
                    && fast_forward
                        .as_deref()
                        .is_some_and(|ff| ff.active && ff.duration_scale == 0.0)));
        let instant_skip_active = host_seeking || clock_instant || player_instant_skip;
        if let Some(event) = event {
            let effect_instance = match &event {
                StoryRuntimeEvent::TaskEffect { instance, .. } => Some(*instance),
                _ => None,
            };
            let instant_skip = instant_skip_active
                && effect_instance.is_some_and(|instance| restored_instance != Some(instance));
            let continue_batch = matches!(&event,
                StoryRuntimeEvent::Effect(effect) | StoryRuntimeEvent::TaskEffect { effect, .. }
                    if !matches!(effect, StoryEffect::Navigate(_) | StoryEffect::Exit
                        | StoryEffect::SaveSlot(_) | StoryEffect::LoadSlot(_) | StoryEffect::DeleteSlot(_)
                        | StoryEffect::SetPreference(_))
            );
            // Effects are dispatched in later systems; their completion/next story
            // step must not depend on a subsequent physical input event.
            redraw.request();
            observe_replay_boundary(&mut runtime, &event);
            match event {
                StoryRuntimeEvent::Effect(StoryEffect::SetUiRole { role, component }) => {
                    runtime.apply_role_update(role, component);
                }
                StoryRuntimeEvent::Effect(crate::script::capabilities::StoryEffect::PlayBgm {
                    channel,
                    path,
                    volume,
                    fade_in,
                    looped,
                }) => match audio
                    .as_deref()
                    .and_then(|catalog| catalog.resolve_music(&path))
                {
                    Some(definition) => {
                        pending_script_commands.enqueue(ScriptCommand::Audio(
                            AudioCommand::PlayBgm {
                                channel,
                                path: definition.path.clone(),
                                prelude: definition.prelude.clone(),
                                volume,
                                looped,
                                fade_in,
                                animation_id: None,
                            },
                        ));
                    }
                    None => warn!("music `{path}` is not defined"),
                },
                StoryRuntimeEvent::Effect(StoryEffect::PlayGuide(name)) => {
                    if let Some(definition) = audio.as_deref().and_then(|a| a.resolve_voice(&name)) {
                        pending_script_commands.enqueue(ScriptCommand::Audio(
                            AudioCommand::PlayGuide { path: definition.path.clone() },
                        ));
                    } else {
                        fail_runtime(&mut runtime, &mut pending_script_commands, "guide missing",
                            &format!("guide `{name}` is not defined"));
                        return;
                    }
                }
                StoryRuntimeEvent::Effect(crate::script::capabilities::StoryEffect::PlaySfx {
                    path,
                    volume,
                    fade_in,
                }) => {
                    if let Some(definition) = audio
                        .as_deref()
                        .and_then(|catalog| catalog.resolve_sfx(&path))
                    {
                        pending_script_commands.enqueue(ScriptCommand::Audio(
                            AudioCommand::PlaySfx {
                                story_loop: None,
                                channel: None,
                                looped: false,
                                voices: None,
                                path: definition.path.clone(),
                                volume,
                                fade_in: fade_in,
                                animation_id: None,
                            },
                        ));
                    } else {
                        fail_runtime(&mut runtime, &mut pending_script_commands, "sound effect missing", &format!("sound effect `{path}` is not defined"));
                        return;
                    }
                }
                StoryRuntimeEvent::Effect(StoryEffect::MountUiOverlay {
                    name, component, arguments, lifetime,
                })
                | StoryRuntimeEvent::TaskEffect {
                    effect: StoryEffect::MountUiOverlay {
                        name, component, arguments, lifetime,
                    },
                    ..
                } => {
                    let done = if let Some(instance) = effect_instance {
                        let Some(request) = register_request(&mut runtime, &mut pending_script_commands, Some(instance)) else { return; };
                        Some(request)
                    } else { None };
                    let target = component.as_str();
                    let arguments = match arguments
                        .iter()
                        .map(|value| runtime.story()
                            .ok_or_else(|| "UI overlay has no story sender".to_string())
                            .and_then(|story| story.encode_ui_payload(value)))
                        .collect::<Result<Vec<_>, _>>()
                    {
                        Ok(arguments) => arguments,
                        Err(error) => {
                            fail_runtime(&mut runtime, &mut pending_script_commands, 
                                "invalid ui.mount arguments",
                                &error.to_string(),
                            );
                            return;
                        }
                    };
                    let preserve_existing = lifetime.is_none() && runtime.overlay_matches(&name, &target, &arguments);
                    if preserve_existing {
                        if let Some(done) = done {
                            pending_script_commands.enqueue(ScriptCommand::Ui(UiCommand::AwaitOverlay { name, done }));
                        }
                        continue;
                    }
                    // A checkpoint remounts the printer without reissuing Say.
                    // Compose its first frame from the restored scene, not the
                    // previous screen's models or an initially hidden printer.
                    let extra = if name == crate::scene::screen_ui::printer_visibility::DIALOGUE_OVERLAY {
                        BTreeMap::from([
                            ("dialogue".into(), super::ui_preparation::initial_dialogue_model(Some(&shared_state.0))),
                            ("input".into(), shared_state.0.input_mode.model()),
                        ])
                    } else { BTreeMap::new() };
                    match UiInput::capture(
                        target, &runtime, &vfs, &user_settings,
                        &models,
                        textures.as_deref(), terms.as_deref(), extra, Some(arguments),
                    ) {
                        Ok(input) => {
                            let description = format!("failed to mount UI overlay `{name}` from `{target}`");
                            let restore_hidden_printer = name == "__role.dialogue" && !shared_state.0.printer_visible
                                && !runtime.story().is_some_and(StoryRuntime::has_active_printer_hide);
                            pending_script_commands.enqueue_ui(input,
                                UiPlacement::Overlay { done, name, lifetime }, UiFailure::Story(description));
                            if restore_hidden_printer {
                                pending_script_commands.enqueue(ScriptCommand::Ui(UiCommand::SetPrinterVisible {
                                    visible: false, duration: std::time::Duration::ZERO, clear: false, done: None,
                                }));
                            }
                        }
                        Err(error) => fail_runtime(&mut runtime, &mut pending_script_commands,
                            &format!("failed to mount UI overlay `{name}` from `{target}`"), &error),
                    }
                }
                StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::WaitPictureReady(id), .. } => {
                    let Some(done) = register_request(&mut runtime, &mut pending_script_commands, Some(instance)) else { return; };
                    pending_script_commands.enqueue(ScriptCommand::Stage(StageCommand::WaitPictureReady { id, done }));
                }
                StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::WaitForReveal { count, page_started: true }, .. } => {
                    let Some(done) = register_request(&mut runtime, &mut pending_script_commands, Some(instance)) else { return; };
                    pending_script_commands.enqueue(ScriptCommand::Dialogue(DialogueCommand::AwaitReveal { count, done }));
                }
                event @ (StoryRuntimeEvent::Effect(StoryEffect::HidePrinter { .. })
                | StoryRuntimeEvent::TaskEffect { effect: StoryEffect::HidePrinter { .. }, .. }) => {
                    let (duration, clear, instance) = match event {
                        StoryRuntimeEvent::Effect(StoryEffect::HidePrinter { duration, clear }) => (duration, clear, None),
                        StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::HidePrinter { duration, clear }, .. } => (duration, clear, Some(instance)),
                        _ => unreachable!("printer hide event"),
                    };
                    if instant_skip
                        && (!clear || !pending_has_dialogue_mutation(&pending_script_commands))
                        && let Some(instance) = instance
                    {
                        if clear {
                            DialogueHistoryState::clear_dialogue_page(&mut shared_state.0);
                            if let Some(d) = playback.as_deref_mut() {
                                d.reveal = None;
                                d.utterance_start = 0;
                                d.keep_on_advance = false;
                                for entity in std::mem::take(&mut d.span_entities) {
                                    commands.entity(entity).try_despawn();
                                }
                            }
                        }
                        pending_script_commands.enqueue(ScriptCommand::Ui(
                            UiCommand::SetPrinterVisible {
                                visible: false,
                                duration: std::time::Duration::ZERO,
                                clear: false,
                                done: None,
                            },
                        ));
                        if !complete_short_circuited_task(
                            &mut runtime,
                            &mut pending_script_commands,
                            instance,
                        ) {
                            return;
                        }
                    } else {
                        let duration = duration.unwrap_or_else(|| {
                            printer_settings.as_deref().map_or(std::time::Duration::ZERO, |s| s.hide_duration)
                        });
                        let done = if let Some(instance) = instance {
                            let Some(request) = register_request(&mut runtime, &mut pending_script_commands, Some(instance)) else { return; };
                            Some(request)
                        } else { None };
                        pending_script_commands.enqueue(ScriptCommand::Ui(UiCommand::SetPrinterVisible {
                            visible: false, duration, clear, done,
                        }));
                    }
                }
                event @ (StoryRuntimeEvent::Effect(StoryEffect::UnmountUiOverlay { .. })
                | StoryRuntimeEvent::TaskEffect { effect: StoryEffect::UnmountUiOverlay { .. }, .. }) => {
                    let (effect, instance) = match event {
                        StoryRuntimeEvent::Effect(effect) => (effect, None),
                        StoryRuntimeEvent::TaskEffect { instance, effect, .. } => (effect, Some(instance)),
                        _ => unreachable!("overlay unmount event"),
                    };
                    let StoryEffect::UnmountUiOverlay { name, duration } = effect else { unreachable!() };
                    let done = if let Some(instance) = instance {
                        let Some(request) = register_request(&mut runtime, &mut pending_script_commands, Some(instance)) else { return; };
                        Some(request)
                    } else { None };
                    pending_script_commands.enqueue(ScriptCommand::Ui(UiCommand::HideOverlay { name, duration, done }));
                }
                StoryRuntimeEvent::Effect(
                    effect @ (crate::script::capabilities::StoryEffect::Say { .. }
                    | crate::script::capabilities::StoryEffect::PresentDialogue { .. }
                    | crate::script::capabilities::StoryEffect::ContinueDialogue { .. }
                    | crate::script::capabilities::StoryEffect::ShowPrinter),
                ) => {
                    let Some(dialogue_component) = runtime.ui_registry.get("dialogue").cloned()
                    else {
                        fail_runtime(&mut runtime, &mut pending_script_commands, "dialogue UI missing", "configure the dialogue UI before use");
                        return;
                    };

                    let dialogue_overlay = "__role.dialogue";
                    let dialogue_available =
                        if runtime.mounted_ui_overlays.get(dialogue_overlay)
                            .is_some_and(|overlay| overlay.component == dialogue_component) {
                            true
                        } else {
                            match UiInput::capture(
                                &dialogue_component, &runtime, &vfs, &user_settings,
                                &models,
                                textures.as_deref(), terms.as_deref(), BTreeMap::new(), None,
                            ) {
                                Ok(input) => {
                                    pending_script_commands.enqueue_ui(input,
                                        UiPlacement::Overlay { done: None, name: dialogue_overlay.into(), lifetime: None },
                                        UiFailure::Story(format!("failed to restore dialogue UI `{dialogue_component}`")));
                                    true
                                }
                                Err(error) => {
                                    fail_runtime(&mut runtime, &mut pending_script_commands,
                                        &format!("failed to restore dialogue UI `{dialogue_component}`"), &error);
                                    false
                                }
                            }
                        };

                    if dialogue_available {
                        pending_script_commands.enqueue(ScriptCommand::Ui(UiCommand::SetPrinterVisible {
                            visible: true, duration: std::time::Duration::ZERO, clear: false, done: None,
                        }));
                        if matches!(effect, StoryEffect::ShowPrinter) {
                            if pending_script_commands.is_preparing() { return; }
                            continue;
                        }
                        let effect = match effect {
                            StoryEffect::Say {
                                new_line, speaker, text, voice, voice_channel, voice_suppressed,
                                reading, summary, reading_site, keep_on_advance,
                            } => {
                                let muted = !voice.is_empty() && voice_channel
                                    .as_deref()
                                    .or_else(|| audio.as_deref().and_then(|c| c.resolve_voice(&voice)).and_then(|d| d.character.as_deref()))
                                    .is_some_and(|ch| user_settings.character_voice_muted(ch));
                                StoryEffect::Say {
                                    new_line, speaker, text, voice, voice_channel,
                                    voice_suppressed: voice_suppressed || muted,
                                    reading, summary, reading_site, keep_on_advance,
                                }
                            }
                            StoryEffect::PresentDialogue {
                                speaker, text, voice, voice_channel, voice_suppressed, reading, summary,
                            } => {
                                let muted = !voice.is_empty() && voice_channel
                                    .as_deref()
                                    .or_else(|| audio.as_deref().and_then(|c| c.resolve_voice(&voice)).and_then(|d| d.character.as_deref()))
                                    .is_some_and(|ch| user_settings.character_voice_muted(ch));
                                StoryEffect::PresentDialogue {
                                    speaker, text, voice, voice_channel,
                                    voice_suppressed: voice_suppressed || muted,
                                    reading, summary,
                                }
                            }
                            other => other,
                        };
                        match script_command_from_effect(effect, textures.as_deref()) {
                            Ok(command) => {
                                pending_script_commands.enqueue(command);
                            }
                            Err(error) => fail_runtime(&mut runtime, &mut pending_script_commands,
                                "HKS dialogue command rejected",
                                &error.to_string(),
                            ),
                        }
                    }
                }
                StoryRuntimeEvent::Wait(
                    crate::script::capabilities::StoryWait::DialogueAdvance,
                ) => {
                    let Some(request) = register_request(&mut runtime, &mut pending_script_commands, None) else { return; };
                    pending_script_commands.enqueue(ScriptCommand::Dialogue(
                        DialogueCommand::AwaitAdvance { done: request },
                    ));
                }
                event @ (StoryRuntimeEvent::Effect(StoryEffect::MovieBackground { .. })
                | StoryRuntimeEvent::TaskEffect { effect: StoryEffect::MovieBackground { .. }, .. }) => {
                    let (path, operation, instance) = match event {
                        StoryRuntimeEvent::Effect(StoryEffect::MovieBackground { path, operation }) => (path, operation, None),
                        StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::MovieBackground { path, operation }, .. } => (path, operation, Some(instance)),
                        _ => unreachable!("matched movie events"),
                    };
                    let target = movies
                        .as_deref()
                        .and_then(|catalog| catalog.resolve(&path))
                        .map(|definition| (definition.path.clone(), definition.layout))
                        .or_else(|| {
                            let lower = path.to_ascii_lowercase();
                            [".mkv", ".webm", ".mkva", ".webma", ".mp4"]
                                .iter()
                                .any(|ext| lower.ends_with(ext))
                                .then(|| {
                                    (
                                        vfs.0
                                            .resolve_path(effect_origin(&runtime, effect_instance), &path),
                                        hiraku_video::AlphaLayout::default(),
                                    )
                                })
                        });
                    let Some((target, layout)) = target else {
                        fail_runtime(&mut runtime, &mut pending_script_commands, "movie missing", &format!("movie `{path}` is not defined"));
                        return;
                    };
                    let done = if let Some(instance) = instance {
                        let Some(request) = register_request(&mut runtime, &mut pending_script_commands, Some(instance)) else { return; };
                        Some(request)
                    } else { None };
                    pending_script_commands.enqueue(ScriptCommand::Video(VideoCommand::Play {
                        operation,
                        instance,
                        path: target,
                        layout,
                        hold_frame: true,
                        done,
                    }));
                }
                StoryRuntimeEvent::Effect(effect) => {
                    if let StoryEffect::InputMode(mode) = &effect {
                        let mut effective = mode.clone();
                        effective.clamp_playback();
                        input_allows_skip = effective.enabled && effective.permissions.fast_forward;
                        if was_latched_ff
                            && !effective.fast_forward
                            && !playback.as_ref().is_some_and(|d| d.fast_forward_held)
                            && history.seek.forward.is_none()
                        {
                            script_stopped_latched_ff = true;
                        } else if effective.fast_forward {
                            script_stopped_latched_ff = false;
                        }
                        was_latched_ff = effective.fast_forward;
                    }
                    match script_command_from_effect(effect, textures.as_deref()) {
                        Ok(command) => {
                            pending_script_commands.enqueue(command);
                        }
                        Err(error) => fail_runtime(&mut runtime, &mut pending_script_commands,
                            "HKS native command rejected",
                            &error.to_string(),
                        ),
                    }
                }
                StoryRuntimeEvent::Choice {
                    prompt,
                    options,
                    enabled,
                    parameters,
                } => {
                    let _ = crate::storage::profile::flush();
                    let Some(request) = register_request(&mut runtime, &mut pending_script_commands, None) else { return; };
                    let Some(target) = runtime.ui_registry.get("choice").cloned() else {
                        fail_runtime(&mut runtime, &mut pending_script_commands, "choice UI missing", "configure the choice UI before use");
                        return;
                    };
                    let selected = (shared_state.0.input_mode.fast_forward, shared_state.0.input_mode.auto);
                    shared_state.0.choice_playback.get_or_insert(selected);
                    shared_state.0.input_mode.fast_forward = false;
                    shared_state.0.input_mode.auto = false;
                    if let Some(d) = playback.as_mut() {
                        d.choice_held = d.fast_forward_held;
                        d.fast_forward_held = false;
                        d.apply_input_mode(&shared_state.0.input_mode);
                    }
                    runtime.synchronize_input_mode(&shared_state.0.input_mode);
                    let choice_model = runtime
                        .story()
                        .and_then(|story| story.active_choice_model(&models.localization))
                        .unwrap_or_else(|| {
                            StoredValue::Map(BTreeMap::from([
                                (
                                    "parameters".into(),
                                    StoredValue::Map(
                                        parameters
                                            .into_iter()
                                            .enumerate()
                                            .filter_map(|(index, value)| {
                                                value.map(|value| (index.to_string(), value))
                                            })
                                            .collect(),
                                    ),
                                ),
                                (
                                    "enabled".into(),
                                    StoredValue::Array(
                                        enabled.into_iter().map(StoredValue::Bool).collect(),
                                    ),
                                ),
                                (
                                    "prompt".into(),
                                    StoredValue::String(history.present(&prompt)),
                                ),
                                (
                                    "options".into(),
                                    StoredValue::Array(
                                        options
                                            .iter()
                                            .map(|label| StoredValue::String(history.present(label)))
                                            .collect(),
                                    ),
                                ),
                            ]))
                        });
                    match UiInput::capture(
                        &target, &runtime, &vfs, &user_settings,
                        &models,
                        textures.as_deref(), terms.as_deref(),
                        BTreeMap::from([("choice".into(), choice_model)]), None,
                    ) {
                        Ok(input) => {
                            pending_script_commands.enqueue_ui(input,
                                UiPlacement::Screen { done: Some(request), push: false },
                                UiFailure::Story(format!("failed to render choice UI `{target}`")));
                        }
                        Err(error) => fail_runtime(&mut runtime, &mut pending_script_commands,
                            &format!("failed to render choice UI `{target}`"), &error),
                    }
                }
                StoryRuntimeEvent::RandomInt { min, max } => {
                    let journal = runtime
                        .replay
                        .as_mut()
                        .expect("observed story event has a journal");
                    let value = journal.random_int(min, max);
                    if let Some(story) = runtime.story_mut() {
                        if let Err(error) = story.resume(hiraku_script::Value::Int(value as i64)) {
                            fail_runtime(&mut runtime, &mut pending_script_commands, "failed to resume randomInt", &error.to_string());
                        }
                    }
                }
                StoryRuntimeEvent::OpenUi { target, origin, arguments } => {
                    history.seek.forward.take();
                    let target = match target.resolve(&runtime.ui_registry, origin.as_deref()) {
                        Ok(target) => target,
                        Err(error) => {
                            fail_runtime(&mut runtime, &mut pending_script_commands, "UI binding missing", &error);
                            return;
                        }
                    };
                    let input = UiInput::capture(
                        &target, &runtime, &vfs, &user_settings,
                        &models,
                        textures.as_deref(), terms.as_deref(),
                        models.roots().map(|(name, value)| (name.to_owned(), value.clone())).collect(),
                        Some(arguments.clone()),
                    );
                    let Some(request) = register_request(&mut runtime, &mut pending_script_commands, None) else { return; };
                    runtime.pending_ui_screen = Some(target.clone());
                    runtime.pending_ui_arguments = arguments;
                    match input {
                        Ok(input) => {
                            pending_script_commands.enqueue_ui(input,
                                UiPlacement::Screen { done: Some(request), push: false },
                                UiFailure::Story(format!("failed to render UI script `{target}`")));
                        }
                        Err(error) => fail_runtime(&mut runtime, &mut pending_script_commands,
                            &format!("failed to render UI script `{target}`"), &error),
                    }
                }
                StoryRuntimeEvent::TaskEffect {
                    task,
                    instance,
                    effect: crate::script::capabilities::StoryEffect::PlayVoice { path, volume, channel, .. },
                } => match audio
                    .as_deref()
                    .and_then(|catalog| catalog.resolve_voice(&path))
                {
                    Some(definition) => {
                        if instant_skip && (host_seeking || player_instant_skip) {
                            pending_script_commands
                                .enqueue(ScriptCommand::Audio(AudioCommand::StopVoice));
                            if !complete_short_circuited_task(
                                &mut runtime,
                                &mut pending_script_commands,
                                instance,
                            ) {
                                return;
                            }
                        } else {
                            let Some(request) = register_request(&mut runtime, &mut pending_script_commands, Some(instance)) else { return; };
                            let animation_id = crate::script::story::AnimationId::new(request);
                            pending_script_commands.enqueue(ScriptCommand::Audio(
                                AudioCommand::PlayVoice {
                                    path: definition.path.clone(),
                                    volume,
                                    character: channel.or_else(|| definition.character.clone()),
                                    mode: runtime
                                        .story()
                                        .map_or(VoicePlaybackMode::Exclusive, |story| {
                                            story.voice_playback_mode(task)
                                        }),
                                    animation_id: Some(animation_id),
                                },
                            ));
                            pending_script_commands.enqueue(ScriptCommand::Animation(
                                AnimationCommand::Wait {
                                    ids: vec![animation_id],
                                    done: request,
                                },
                            ));
                        }
                    }
                    None => {
                        fail_runtime(&mut runtime, &mut pending_script_commands, "voice missing", &format!("voice `{path}` is not defined"));
                        return;
                    }
                },
                StoryRuntimeEvent::TaskEffect {
                    task: _,
                    instance,
                    effect:
                        crate::script::capabilities::StoryEffect::Delay {
                            duration,
                            interruptible,
                            unscaled,
                        },
                } => {
                    let bypass_delay = restored_instance != Some(instance)
                        && if unscaled {
                            duration.is_zero()
                        } else {
                            duration.is_zero() || instant_skip
                        };
                    if bypass_delay {
                        if !complete_short_circuited_task(
                            &mut runtime,
                            &mut pending_script_commands,
                            instance,
                        ) {
                            return;
                        }
                    } else {
                        let Some(request) = register_request(&mut runtime, &mut pending_script_commands, Some(instance)) else { return; };
                        pending_script_commands.enqueue(ScriptCommand::Animation(
                            AnimationCommand::Delay {
                                duration,
                                done: request,
                                interruptible,
                                unscaled,
                            },
                        ));
                    }
                }
                StoryRuntimeEvent::TaskEffect {
                    task: _,
                    instance,
                    effect:
                        effect @ (crate::script::capabilities::StoryEffect::PlaySfx { .. }
                        | crate::script::capabilities::StoryEffect::PlaySfxChannel { .. }),
                } => {
                    let (path, volume, fade_in, channel, looped, voices) = match &effect {
                        crate::script::capabilities::StoryEffect::PlaySfx {
                            path,
                            volume,
                            fade_in,
                        } => (path, *volume, *fade_in, None, false, None),
                        crate::script::capabilities::StoryEffect::PlaySfxChannel {
                            path,
                            volume,
                            fade_in,
                            channel,
                            looped,
                            voices,
                        } => (path, *volume, *fade_in, Some(channel.clone()), *looped, *voices),
                        _ => unreachable!("matched audio task effect"),
                    };
                    if let Some(definition) = audio
                        .as_deref()
                        .and_then(|catalog| catalog.resolve_sfx(&path))
                    {
                        let Some(request) = register_request(&mut runtime, &mut pending_script_commands, Some(instance)) else { return; };
                        let animation_id = crate::script::story::AnimationId::new(request);
                        let command = if looped && restored_instance == Some(instance) {
                            AudioCommand::ReconnectSfxLoop { owner: instance, token: animation_id }
                        } else {
                            AudioCommand::PlaySfx {
                                story_loop: looped.then(|| (instance, path.clone())),
                                channel,
                                looped,
                                voices,
                                path: definition.path.clone(),
                                volume,
                                fade_in: fade_in,
                                animation_id: Some(animation_id),
                            }
                        };
                        pending_script_commands.enqueue(ScriptCommand::Audio(command));
                        pending_script_commands.enqueue(ScriptCommand::Animation(
                            AnimationCommand::Wait {
                                ids: vec![animation_id],
                                done: request,
                            },
                        ));
                    } else {
                        warn!("sound effect `{path}` is not defined");
                        if let Some(story) = runtime.story_mut()
                            && let Err(error) = story.complete_task_effect(instance)
                        {
                            fail_runtime(&mut runtime, &mut pending_script_commands,
                                "failed to complete missing task sound",
                                &error.to_string(),
                            );
                        }
                    }
                }
                StoryRuntimeEvent::TaskEffect {
                    task: _,
                    instance,
                    effect: effect @ crate::script::capabilities::StoryEffect::PlayBgm { .. },
                } => {
                    let crate::script::capabilities::StoryEffect::PlayBgm {
                        channel,
                        path,
                        volume,
                        fade_in,
                        looped,
                    } = &effect
                    else {
                        unreachable!()
                    };
                    if let Some(definition) = audio
                        .as_deref()
                        .and_then(|catalog| catalog.resolve_music(path))
                    {
                        // A later main-score gain took ownership of this player.
                        // A checkpoint can include a superseded play operation
                        // awaiting its queued acknowledgment: don't reset its gain.
                        if restored_instance == Some(instance) && channel.is_none()
                            && (shared_state.0.bgm_gain.is_some() || shared_state.0.bgm.as_ref()
                                .is_some_and(|track| track.path == definition.path && track.volume != *volume)) {
                            if let Some(story) = runtime.story_mut() && let Err(error) = story.complete_task_effect(instance) {
                                fail_runtime(&mut runtime, &mut pending_script_commands, "failed to settle restored music", &error.to_string());
                                return;
                            }
                            continue;
                        }
                        let Some(request) = register_request(&mut runtime, &mut pending_script_commands, Some(instance)) else { return; };
                        let id = crate::script::story::AnimationId::new(request);
                        pending_script_commands.enqueue(ScriptCommand::Audio(
                            AudioCommand::PlayBgm {
                                channel: channel.clone(),
                                path: definition.path.clone(),
                                prelude: definition.prelude.clone(),
                                volume: *volume,
                                looped: *looped,
                                fade_in: *fade_in,
                                animation_id: Some(id),
                            },
                        ));
                        pending_script_commands.enqueue(ScriptCommand::Animation(
                            AnimationCommand::Wait {
                                ids: vec![id],
                                done: request,
                            },
                        ));
                    } else {
                        fail_runtime(&mut runtime, &mut pending_script_commands, "music missing", &format!("music `{path}` is not defined"));
                        return;
                    }
                }
                StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::StopMovie { duration, target }, .. } => {
                    let Some(request) = register_request(&mut runtime, &mut pending_script_commands, Some(instance)) else { return; };
                    pending_script_commands.enqueue(ScriptCommand::Video(VideoCommand::Stop { duration, target, done: Some(request), instance: Some(instance) }));
                }
                StoryRuntimeEvent::TaskEffect {
                    instance,
                    effect: effect @ (StoryEffect::SaveSlot(_) | StoryEffect::LoadSlot(_)
                        | StoryEffect::DeleteSlot(_)),
                    ..
                } => {
                    let Some(done) = register_request(&mut runtime, &mut pending_script_commands, Some(instance)) else { return; };
                    let command = match effect {
                        StoryEffect::SaveSlot(slot) => RuntimeCommand::SaveSlot { slot, done },
                        StoryEffect::LoadSlot(slot) => RuntimeCommand::LoadSlot { slot, done },
                        StoryEffect::DeleteSlot(slot) => RuntimeCommand::DeleteSlot { slot, done },
                        _ => unreachable!(),
                    };
                    pending_script_commands.enqueue(ScriptCommand::Runtime(command));
                }
                StoryRuntimeEvent::TaskEffect { instance, effect, .. } => {
                    let mut command = match crate::script::story::script_command_from_effect(
                        effect,
                        textures.as_deref(),
                    ) {
                        Ok(command) => command,
                        Err(error) => {
                            fail_runtime(&mut runtime, &mut pending_script_commands, 
                                "failed to dispatch task effect",
                                &error,
                            );
                            return;
                        }
                    };
                    if let ScriptCommand::Stage(StageCommand::Spatial(crate::stage::runtime::StageRuntimeCommand::Open { path, .. })) = &mut command {
                        *path = vfs.0.resolve_path(effect_origin(&runtime, Some(instance)), path);
                    }
                    let skip_bypass = crate::scene::composition::skip_bypass_active(
                        fast_forward.as_deref(),
                        Some(&*history),
                        host_seek.as_deref(),
                    );
                    if skip_bypass
                        && let ScriptCommand::Stage(StageCommand::Composition { transition, .. }) = &command
                    {
                        match runtime.composition.try_bypass_immediate(transition) {
                            Ok(true) => {
                                if let Some(story) = runtime.story_mut()
                                    && let Err(error) = story.complete_task_effect(instance)
                                {
                                    fail_runtime(
                                        &mut runtime,
                                        &mut pending_script_commands,
                                        "stage composition failed",
                                        &error.to_string(),
                                    );
                                    return;
                                }
                                pending_script_commands.current_provenance = None;
                                if continue_batch && instruction_allowance > 0 && !pending_script_commands.is_preparing()
                                    && !runtime.story().is_some_and(StoryRuntime::has_pending_native_io) {
                                    continue;
                                }
                                return;
                            }
                            Ok(false) => (),
                            Err(error) => {
                                fail_runtime(
                                    &mut runtime,
                                    &mut pending_script_commands,
                                    "stage composition failed",
                                    error,
                                );
                                return;
                            }
                        }
                    }
                    if instant_skip
                        && try_short_circuit_task_command(
                            &mut command,
                            instance,
                            &mut commands,
                            &shared_state,
                            &pending_script_commands,
                            stage.as_deref(),
                        )
                    {
                        pending_script_commands.enqueue(command);
                        if !complete_short_circuited_task(
                            &mut runtime,
                            &mut pending_script_commands,
                            instance,
                        ) {
                            return;
                        }
                        pending_script_commands.current_provenance = None;
                        if continue_batch
                            && instruction_allowance > 0
                            && !pending_script_commands.is_preparing()
                            && !runtime.story().is_some_and(StoryRuntime::has_pending_native_io)
                        {
                            continue;
                        }
                        return;
                    }
                    let Some(request) = register_request(&mut runtime, &mut pending_script_commands, Some(instance)) else { return; };
                    let id = crate::script::story::AnimationId::new(request);
                    if let ScriptCommand::Audio(AudioCommand::StopSfxChannel { owner, reconnect, .. }
                        | AudioCommand::SetBgmVolume { owner, reconnect, .. }
                        | AudioCommand::SetSfxChannelVolume { owner, reconnect, .. }) = &mut command {
                        *owner = Some(instance);
                        *reconnect = restored_instance == Some(instance);
                    }
                    if let ScriptCommand::Camera(CameraCommand::Shake { instance: owner, reconnect, .. }) = &mut command {
                        *owner = Some(instance);
                        *reconnect = restored_instance == Some(instance);
                    }
                    let reissued = restored_instance == Some(instance);
                    let mut dispatch = true;
                    let wait = match &mut command {
                        ScriptCommand::Camera(CameraCommand::Set { animation_id, .. })
                        | ScriptCommand::Camera(CameraCommand::Shake { animation_id, .. })
                        | ScriptCommand::Audio(AudioCommand::StopBgm { animation_id, .. })
                        | ScriptCommand::Audio(AudioCommand::SetBgmVolume { animation_id, .. })
                        | ScriptCommand::Audio(AudioCommand::StopSfxChannel { animation_id, .. })
                        | ScriptCommand::Audio(AudioCommand::SetSfxChannelVolume { animation_id, .. })
                        | ScriptCommand::Stage(StageCommand::SetBackground {
                            animation_id, ..
                        })
                        | ScriptCommand::Character(CharacterCommand::Motion {
                            animation_id, ..
                        })
                        | ScriptCommand::Character(CharacterCommand::ClipMotion {
                            animation_id, ..
                        })
                        | ScriptCommand::Character(CharacterCommand::Blur {
                            animation_id, ..
                        })
                        | ScriptCommand::Character(CharacterCommand::Tint {
                            animation_id, ..
                        })
                        | ScriptCommand::Character(CharacterCommand::ColorGrade {
                            animation_id, ..
                        })
                        | ScriptCommand::Dialogue(DialogueCommand::Say { animation_id, .. })
                        | ScriptCommand::Dialogue(DialogueCommand::Continue {
                            animation_id, ..
                        }) => {
                            *animation_id = Some(id);
                            ScriptCommand::Animation(AnimationCommand::Wait {
                                ids: vec![id],
                                done: request,
                            })
                        }
                        ScriptCommand::Character(CharacterCommand::Show { actor_id, .. })
                            if reissued && runtime.story().is_some_and(|s|
                                s.restoring_later_hide(actor_id) || s.restored_actor_is_hidden(actor_id))
                                && !shared_state.0.actor_exits.contains_key(actor_id)
                                && !shared_state.0.sprites.iter().any(|s|
                                    crate::scene::character::restored_character_actor_id(&s.id) == Some(actor_id.as_str())) =>
                        {
                            // Older saves can retain superseded shows long after the
                            // hide completed. Retire their VM waits without rendering.
                            dispatch = false;
                            ScriptCommand::Animation(AnimationCommand::Complete { done: request })
                        }
                        ScriptCommand::Character(CharacterCommand::Show {
                            actor_id, position, rotation, scale, placement_animation, ..
                        }) if reissued && shared_state.0.actor_exits.contains_key(actor_id) => {
                            // The actor is already rebuilt at its checkpoint pose. A
                            // second show would reverse its exit or restart movement.
                            dispatch = false;
                            if placement_animation.is_some() {
                                let actor = std::mem::take(actor_id);
                                let target = Transform::from_translation(position.extend(0.0))
                                    .with_scale(Vec3::splat(*scale))
                                    .with_rotation(Quat::from_rotation_z(rotation.to_radians()));
                                let placement = id.placement();
                                commands.queue(move |world: &mut World| {
                                    crate::scene::character::checkpoint::reconnect_placement(world, &actor, target, placement);
                                });
                                ScriptCommand::Animation(AnimationCommand::Wait { ids: vec![placement], done: request })
                            } else {
                                ScriptCommand::Animation(AnimationCommand::Complete { done: request })
                            }
                        }
                        ScriptCommand::Character(CharacterCommand::Show {
                            animation_id,
                            placement_animation_id,
                            placement_animation,
                            ..
                        }) => {
                            *animation_id = Some(id);
                            let mut ids = vec![id];
                            if placement_animation.is_some() {
                                let placement_id = id.placement();
                                *placement_animation_id = Some(placement_id);
                                ids.push(placement_id);
                            }
                            ScriptCommand::Animation(AnimationCommand::Wait { ids, done: request })
                        }
                        ScriptCommand::Stage(StageCommand::Composition { done, .. }) => {
                            *done = Some(request);
                            pending_script_commands.enqueue(command);
                            // The render pass, not an animation waiter, owns this
                            // response. Give extraction its frame before batching on.
                            break;
                        }
                        ScriptCommand::Stage(StageCommand::SetCurtain { .. }) => {
                            ScriptCommand::Stage(StageCommand::AwaitCurtain { done: request })
                        }
                        ScriptCommand::Stage(StageCommand::Picture(picture)) => {
                            ScriptCommand::Animation(AnimationCommand::Scene {
                                effect: crate::scene::effect_wait::SceneEffect::Picture(
                                    picture.clone(),
                                ),
                                done: request,
                            })
                        }
                        ScriptCommand::Stage(StageCommand::Spatial(command)) => {
                            ScriptCommand::Animation(AnimationCommand::Scene {
                                effect: crate::scene::effect_wait::SceneEffect::Spatial(
                                    command.clone(),
                                ),
                                done: request,
                            })
                        }
                        ScriptCommand::Character(CharacterCommand::Hide { actor_id, .. }) => {
                            // Historical checkpoints without an exit have already
                            // committed the hidden endpoint; new checkpoints own
                            // the live curve. Neither should dispatch a fresh hide.
                            dispatch = !reissued;
                            ScriptCommand::Animation(AnimationCommand::Scene {
                                effect: crate::scene::effect_wait::SceneEffect::HideCharacter(
                                    actor_id.clone(),
                                ),
                                done: request,
                            })
                        }
                        ScriptCommand::Camera(CameraCommand::PostProcess { .. } | CameraCommand::LayerShader { .. } | CameraCommand::SetPersistentShake(_))
                        | ScriptCommand::Stage(StageCommand::SetActorDepth { .. } | StageCommand::Clip(_))
                        | ScriptCommand::Character(CharacterCommand::StopMotion { .. })
                        | ScriptCommand::Character(CharacterCommand::StartJitter { .. })
                        | ScriptCommand::Dialogue(DialogueCommand::ClearText
                            | DialogueCommand::Speed(_) | DialogueCommand::Present { .. })
                        | ScriptCommand::Audio(AudioCommand::StopVoice | AudioCommand::VoicePaused(_)) => {
                            ScriptCommand::Animation(AnimationCommand::Complete { done: request })
                        }
                        _ => {
                            fail_runtime(&mut runtime, &mut pending_script_commands, 
                                "failed to dispatch task effect",
                                "effect has no completion protocol",
                            );
                            return;
                        }
                    };
                    if dispatch { pending_script_commands.enqueue(command); }
                    pending_script_commands.enqueue(wait);
                }
                StoryRuntimeEvent::CancelEffect { request, effect, .. } => {
                    if let Some(request) = request {
                        pending_script_commands.enqueue(ScriptCommand::Animation(
                            AnimationCommand::CancelEffect { request, effect }));
                    }
                }
                StoryRuntimeEvent::Completed(_) => { history.seek.forward.take(); }

            }
            pending_script_commands.current_provenance = None;
            if runtime.is_failed() {
                pending_script_commands.discard_failed_story_commands();
                return;
            }
            if continue_batch && instruction_allowance > 0 && !pending_script_commands.is_preparing()
                && !runtime.story().is_some_and(StoryRuntime::has_pending_native_io) {
                continue;
            }
            return;
        }
        pending_script_commands.current_provenance = None;
        if instruction_allowance == 0 || (runtime.story().is_some_and(StoryRuntime::has_pending_native_io)
            && !hiraku_storage::has_runtime_waker()) {
            redraw.request();
        }
        return;
    }
}

#[cfg(test)]
mod batch_tests {
    use super::*;
    use std::time::Duration;
    use crate::script::replay::ReplayPoint;

    #[test]
    fn replay_preserves_tagged_ui_result_fields_without_model_conversion() {
        let mut runtime = ScriptRuntimeState::default();
        let mut journal = ReplayJournal::recording("memory://alice.hks".into());
        journal.destination = Some(ReplayPoint {
            script: "memory://alice.hks".into(),
            signature: "ui:form".into(),
        });
        runtime.replay = Some(journal);
        record_replay_response(
            &mut runtime,
            &ScriptResponse::UiResult(crate::script::ui::UiPayload::plain(&hiraku_script::Value::Map(hiraku_script::IndexMap::from([
                ("value".into(), hiraku_script::Value::Int(1)),
                ("absent".into(), hiraku_script::Value::Unit),
            ]))).unwrap()),
        );
        let journal = runtime.replay.as_ref().expect("journal");
        assert!(journal.complete);
        let crate::script::replay::ReplayEvent::Input { value, .. } = &journal.events[0] else { panic!("input") };
        let payload = crate::script::ui::UiPayload::from_replay(value.clone()).unwrap();
        assert!(matches!(payload.test_value(), hiraku_script::Value::Map(fields)
            if fields.get("absent") == Some(&hiraku_script::Value::Unit)));
    }

    #[test]
    fn replay_records_unit_ui_results_without_confusing_them_with_null() {
        let mut runtime = ScriptRuntimeState::default();
        let mut journal = ReplayJournal::recording("memory://alice.hks".into());
        journal.destination = Some(ReplayPoint {
            script: "memory://alice.hks".into(),
            signature: "ui:menu".into(),
        });
        runtime.replay = Some(journal);
        record_replay_response(
            &mut runtime,
            &ScriptResponse::UiResult(crate::script::ui::UiPayload::unit()),
        );
        let journal = runtime.replay.expect("journal");
        assert!(journal.complete);
        assert!(matches!(
            &journal.events[0],
            crate::script::replay::ReplayEvent::Input {
                kind: InputKind::UiResult,
                ..
            }
        ));
    }

    #[test]
    fn a_deadline_is_dispatched_while_the_host_wait_has_no_response() {
        let code = crate::script::story::compile_story_fixture(
            "alice.hks",
            "clock.countdown().time(1s).onExpire(@bob)\ndelay().time(30s).await()\n\"must not execute\"",
            &[("bob.hks", "")],
        )
        .expect("deadline story");
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(StoryRuntime::new(code).expect("runtime"));
        runtime.current_script = Some("alice.hks".into());
        let mut app = App::new();
        app.init_resource::<crate::dependencies::ScriptDependencies>()
            .insert_resource(runtime)
            .add_message::<ScriptResponseMessage>()
            .init_resource::<PendingScriptCommands>()
            .insert_resource(VfsResource(std::sync::Arc::new(crate::vfs::HdpVfs::new(
                "unused-fixture-root",
            ))))
            .init_resource::<UserSettings>()
            .init_resource::<crate::ui::UiModels>()
            .init_resource::<DialogueHistoryState>()
            .init_resource::<SceneSharedState>()
            .add_systems(Update, (poll_story_completions, drive_story_runtime).chain());
        app.update();
        assert!(
            app.world()
                .resource::<ScriptRuntimeState>()
                .story().is_some_and(StoryRuntime::has_executions)
        );
        app.world_mut()
            .resource_mut::<ScriptRuntimeState>()
            .story_mut()
            .expect("waiting story")
            .advance_time(Duration::from_secs(2));
        app.update();
        assert!(matches!(
            app.world()
                .resource::<PendingScriptCommands>()
                .items
                .back()
                .expect("deadline navigation")
                .command,
            QueuedSceneCommand::Script(ScriptCommand::Runtime(RuntimeCommand::Navigate { .. }))
        ));
        assert!(app.world().resource::<ScriptRuntimeState>().replay.as_ref().expect("journal").events.iter().any(|event|
            matches!(event, crate::script::replay::ReplayEvent::Input { kind: InputKind::Native, point, .. }
                if point.signature.starts_with("clock-expiry:"))));
    }

    #[test]
    fn checkpoint_after_exit_endpoint_reissues_receipts_without_resurrecting_actor() {
        let code = crate::script::story::compile_story_bytecode("end.hks",
            "let alice = char(\"alice\")\nalice.at(.pos(50, 0)).show().time(2s)\nalice.hide().time(1s).await()"
        ).unwrap();
        let mut story = StoryRuntime::new(code.clone()).unwrap();
        let mut effects = (false, false);
        // ECS has completed both tracks; their responses are still in transit.
        while let Some(event) = story.step().unwrap() {
            match event {
                StoryRuntimeEvent::TaskEffect { effect: StoryEffect::ShowCharacter { .. }, .. } => effects.0 = true,
                StoryRuntimeEvent::TaskEffect { effect: StoryEffect::HideCharacter { .. }, .. } => effects.1 = true,
                _ => (),
            }
        }
        assert_eq!(effects, (true, true));
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(StoryRuntime::restore(code, story.snapshot().unwrap()).unwrap());
        let mut app = App::new();
        app.init_resource::<crate::dependencies::ScriptDependencies>()
            .insert_resource(runtime)
            .init_resource::<PendingScriptCommands>()
            .insert_resource(VfsResource(std::sync::Arc::new(crate::vfs::HdpVfs::new("unused-fixture-root"))))
            .init_resource::<UserSettings>().init_resource::<crate::ui::UiModels>()
            .init_resource::<DialogueHistoryState>().init_resource::<SceneSharedState>()
            .add_systems(Update, drive_story_runtime);
        app.update();
        let queue = app.world().resource::<PendingScriptCommands>();
        assert!(queue.items.iter().any(|c| matches!(&c.command,
            QueuedSceneCommand::Script(ScriptCommand::Animation(AnimationCommand::Complete { .. })))));
        assert!(queue.items.iter().any(|c| matches!(&c.command,
            QueuedSceneCommand::Script(ScriptCommand::Animation(AnimationCommand::Scene { .. })))));
        assert!(!queue.items.iter().any(|c| matches!(&c.command,
            QueuedSceneCommand::Script(ScriptCommand::Character(_)))));
    }

    #[test]
    fn rejected_responses_and_terminal_failure_preserve_session_cutover() {
        let code = crate::script::story::compile_story_bytecode(
            "failed.hks", "scene.clearPictures()\ndelay().time(30s).await()\npanic(\"alice failed\")",
        ).unwrap();
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(StoryRuntime::new(code).unwrap());
        runtime.current_script = Some("failed.hks".into());
        let mut app = App::new();
        app.init_resource::<crate::dependencies::ScriptDependencies>()
            .insert_resource(runtime)
            .add_message::<ScriptResponseMessage>()
            .init_resource::<PendingScriptCommands>()
            .insert_resource(VfsResource(std::sync::Arc::new(crate::vfs::HdpVfs::new("unused-fixture-root"))))
            .init_resource::<UserSettings>()
            .init_resource::<crate::ui::UiModels>()
            .init_resource::<DialogueHistoryState>()
            .init_resource::<SceneSharedState>()
            .add_systems(Update, (poll_story_completions, drive_story_runtime).chain());
        app.update();
        let old = app.world().resource::<ScriptRuntimeState>().foreground_wait_request().unwrap();
        let recorded = app.world().resource::<ScriptRuntimeState>().replay.as_ref().unwrap().events.len();
        app.world_mut().write_message(ScriptResponseMessage {
            request: old, response: ScriptResponse::Choice(StoredValue::Int(0)),
        });
        app.update();
        assert_eq!(app.world().resource::<ScriptRuntimeState>().foreground_wait_request(), Some(old));
        assert_eq!(app.world().resource::<ScriptRuntimeState>().replay.as_ref().unwrap().events.len(), recorded);
        app.world_mut().write_message(ScriptResponseMessage { request: old, response: ScriptResponse::Continue });
        app.update();
        let diagnostic = app.world().resource::<ScriptRuntimeState>().failure().unwrap().to_owned();
        assert!(diagnostic.contains("alice failed"));
        assert!(app.world().resource::<ScriptRuntimeState>().retained_story().is_some());
        assert!(app.world().resource::<PendingScriptCommands>().items.is_empty());

        // Explicit replacement can happen before the dispatcher has cancelled old ECS work.
        // It must wait behind the cleanup barrier, not lose its first new boundary.
        let code = crate::script::story::compile_story_bytecode("recovered.hks", "delay().time(1s).await()\nlog(\"recovered\")").unwrap();
        app.world_mut().resource_mut::<ScriptRuntimeState>().start_story(StoryRuntime::new(code).unwrap());
        app.world_mut().resource_mut::<PendingScriptCommands>()
            .enqueue(ScriptCommand::Runtime(RuntimeCommand::Log("old queued work".into())));
        app.world_mut().write_message(ScriptResponseMessage { request: old, response: ScriptResponse::Continue });
        app.update();
        assert_eq!(app.world().resource::<ScriptRuntimeState>().pending_request(), None);
        app.world_mut().resource_scope(|world, mut runtime: Mut<ScriptRuntimeState>| {
            assert!(world.resource_mut::<PendingScriptCommands>().prepare_session_dispatch(&mut runtime));
        });
        assert!(app.world().resource::<PendingScriptCommands>().items.is_empty());
        app.update();
        let fresh = app.world().resource::<ScriptRuntimeState>().foreground_wait_request().unwrap();
        assert!(fresh > old);
        app.world_mut().write_message(ScriptResponseMessage { request: old, response: ScriptResponse::Continue });
        app.update();
        assert_eq!(app.world().resource::<ScriptRuntimeState>().foreground_wait_request(), Some(fresh));
        app.world_mut().write_message(ScriptResponseMessage { request: fresh, response: ScriptResponse::Continue });
        app.update();
        assert!(!app.world().resource::<ScriptRuntimeState>().is_failed());
        assert!(app.world().resource::<PendingScriptCommands>().items.iter().any(|queued|
            matches!(&queued.command, QueuedSceneCommand::Script(ScriptCommand::Runtime(RuntimeCommand::Log(text))) if text == "recovered")));
    }

    #[test]
    fn composition_capture_and_reveal_bypass_in_zero_gpu_frames_during_skip_or_seek() {
        enum Trigger {
            FastForward,
            HistorySeek,
            HostSeek,
        }

        for trigger in [Trigger::FastForward, Trigger::HistorySeek, Trigger::HostSeek] {
            let code = crate::script::story::compile_story_bytecode(
                "ff_comp.hks",
                "scene.captureComposition().await()\nlog(\"mid\")\nscene.revealComposition().time(500ms).await()\nlog(\"after\")",
            )
            .unwrap();
            let mut runtime = ScriptRuntimeState::default();
            runtime.start_story(StoryRuntime::new(code).unwrap());
            runtime.current_script = Some("ff_comp.hks".into());
            let mut app = App::new();
            app.init_resource::<crate::dependencies::ScriptDependencies>()
                .insert_resource(runtime)
                .init_resource::<PendingScriptCommands>()
                .insert_resource(VfsResource(std::sync::Arc::new(crate::vfs::HdpVfs::new(
                    "unused-fixture-root",
                ))))
                .init_resource::<UserSettings>()
                .init_resource::<crate::ui::UiModels>()
                .init_resource::<DialogueHistoryState>()
                .init_resource::<SceneSharedState>()
                .add_systems(Update, drive_story_runtime);

            match trigger {
                Trigger::FastForward => {
                    app.insert_resource(crate::scene::playback::FastForward {
                        active: true,
                        ..Default::default()
                    });
                }
                Trigger::HistorySeek => {
                    app.world_mut()
                        .resource_mut::<DialogueHistoryState>()
                        .seek
                        .forward = Some(crate::state::SeekKind::Scene);
                }
                Trigger::HostSeek => {
                    let mut seek = crate::runtime_control::HostSeekTarget::default();
                    seek.current = Some(crate::runtime_control::HostLineSeek::new(
                        "ff_comp.hks".into(),
                        99,
                    ));
                    app.insert_resource(seek);
                }
            }

            // Single frame: Capture + log("mid") + Reveal + log("after") all execute with 0 GPU frames!
            app.update();
            let runtime = app.world().resource::<ScriptRuntimeState>();
            assert!(!runtime.is_failed(), "unexpected failure: {:?}", runtime.failure());
            assert!(!runtime.composition.active());
            let queue = app.world().resource::<PendingScriptCommands>();
            assert!(!queue.items.iter().any(|q| matches!(
                q.command,
                QueuedSceneCommand::Script(ScriptCommand::Stage(StageCommand::Composition { .. }))
            )));
            let logs: Vec<&str> = queue
                .items
                .iter()
                .filter_map(|q| match &q.command {
                    QueuedSceneCommand::Script(ScriptCommand::Runtime(RuntimeCommand::Log(s))) => {
                        Some(s.as_str())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(logs, vec!["mid", "after"]);
        }
    }

    #[test]
    fn paused_host_barrier_does_not_bypass_composition_in_ingress() {
        let code = crate::script::story::compile_story_bytecode(
            "paused_barrier.hks",
            "scene.captureComposition().await()\nlog(\"after_capture\")",
        )
        .unwrap();
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(StoryRuntime::new(code).unwrap());
        runtime.current_script = Some("paused_barrier.hks".into());
        let mut seek = crate::runtime_control::HostSeekTarget::default();
        seek.paused_barrier = Some(crate::runtime_control::PausedLineBarrier {
            target_script: "paused_barrier.hks".into(),
            target_line: 10,
        });
        let mut app = App::new();
        app.init_resource::<crate::dependencies::ScriptDependencies>()
            .insert_resource(runtime)
            .insert_resource(seek)
            .insert_resource(crate::stage_inspect::HostPauseState { paused: true })
            .init_resource::<PendingScriptCommands>()
            .insert_resource(VfsResource(std::sync::Arc::new(crate::vfs::HdpVfs::new(
                "unused-fixture-root",
            ))))
            .init_resource::<UserSettings>()
            .init_resource::<crate::ui::UiModels>()
            .init_resource::<DialogueHistoryState>()
            .init_resource::<SceneSharedState>()
            .add_systems(Update, drive_story_runtime);

        app.update();
        let queue = app.world().resource::<PendingScriptCommands>();
        assert!(queue.items.iter().any(|q| matches!(
            q.command,
            QueuedSceneCommand::Script(ScriptCommand::Stage(StageCommand::Composition {
                transition: crate::scene::composition::CompositionCommand::Capture,
                done: Some(_),
            }))
        )));
        assert!(!queue.items.iter().any(|q| matches!(
            q.command,
            QueuedSceneCommand::Script(ScriptCommand::Runtime(RuntimeCommand::Log(_)))
        )));
    }

    #[test]
    fn mid_gpu_held_falls_through_on_skip_bypass_so_gpu_can_clear() {
        let code = crate::script::story::compile_story_bytecode(
            "held_fallthrough.hks",
            "scene.revealComposition().time(500ms).await()\nlog(\"after\")",
        )
        .unwrap();
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(StoryRuntime::new(code).unwrap());
        runtime.current_script = Some("held_fallthrough.hks".into());
        runtime.composition = crate::scene::composition::CompositionState::Held(ScriptRequestId(9));

        let mut app = App::new();
        app.init_resource::<crate::dependencies::ScriptDependencies>()
            .insert_resource(runtime)
            .insert_resource(crate::scene::playback::FastForward {
                active: true,
                ..Default::default()
            })
            .init_resource::<PendingScriptCommands>()
            .insert_resource(VfsResource(std::sync::Arc::new(crate::vfs::HdpVfs::new(
                "unused-fixture-root",
            ))))
            .init_resource::<UserSettings>()
            .init_resource::<crate::ui::UiModels>()
            .init_resource::<DialogueHistoryState>()
            .init_resource::<SceneSharedState>()
            .add_systems(Update, drive_story_runtime);

        app.update();
        let runtime = app.world().resource::<ScriptRuntimeState>();
        assert!(!runtime.is_failed());
        let queue = app.world().resource::<PendingScriptCommands>();
        assert!(queue.items.iter().any(|q| matches!(
            q.command,
            QueuedSceneCommand::Script(ScriptCommand::Stage(StageCommand::Composition {
                transition: crate::scene::composition::CompositionCommand::Reveal { .. },
                done: Some(_),
            }))
        )));
    }

    #[test]
    fn skip_bypass_still_rejects_invalid_composition_sequence() {
        let code = crate::script::story::compile_story_bytecode(
            "invalid_reveal.hks",
            "scene.revealComposition().time(500ms).await()",
        )
        .unwrap();
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(StoryRuntime::new(code).unwrap());
        runtime.current_script = Some("invalid_reveal.hks".into());

        let mut app = App::new();
        app.init_resource::<crate::dependencies::ScriptDependencies>()
            .insert_resource(runtime)
            .insert_resource(crate::scene::playback::FastForward {
                active: true,
                ..Default::default()
            })
            .init_resource::<PendingScriptCommands>()
            .insert_resource(VfsResource(std::sync::Arc::new(crate::vfs::HdpVfs::new(
                "unused-fixture-root",
            ))))
            .init_resource::<UserSettings>()
            .init_resource::<crate::ui::UiModels>()
            .init_resource::<DialogueHistoryState>()
            .init_resource::<SceneSharedState>()
            .add_systems(Update, drive_story_runtime);

        app.update();
        let runtime = app.world().resource::<ScriptRuntimeState>();
        assert!(runtime
            .failure()
            .is_some_and(|e| e.contains("revealComposition requires an awaited composition capture")));
    }

    struct TempFixtureDir(std::path::PathBuf);

    impl TempFixtureDir {
        fn new(tag: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "hiraku-ingress-ff-{tag}-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            ));
            std::fs::create_dir_all(dir.join("textures")).unwrap();
            std::fs::create_dir_all(dir.join("voice")).unwrap();
            std::fs::write(
                dir.join("textures/room.texture.hson"),
                ".{ name: \"room\", image: \"room.png\" }",
            )
            .unwrap();
            image::RgbaImage::from_pixel(1, 1, image::Rgba([23, 42, 77, 255]))
                .save(dir.join("textures/room.png"))
                .unwrap();
            std::fs::write(
                dir.join("voice/greeting.voice.hson"),
                ".{ name: \"greeting\", audio: \"greeting.ogg\" }",
            )
            .unwrap();
            Self(dir)
        }
    }

    impl Drop for TempFixtureDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tick_test_actor_appearance(
        time: crate::scene::playback::StoryTime,
        mut shared: ResMut<SceneSharedState>,
        mut animations: ResMut<crate::scene::AnimationState>,
    ) {
        let delta = time.transition_delta().as_secs_f32();
        if delta <= 0.0 {
            return;
        }
        for blur in shared.0.actor_blurs.values_mut() {
            if blur.elapsed < blur.animation.duration() && blur.advance(delta) {
                crate::scene::complete_missing_animation(&mut animations, blur.animation_id.take());
            }
        }
        for tint in shared.0.actor_tints.values_mut() {
            if tint.elapsed < tint.animation.duration() && tint.advance(delta) {
                crate::scene::complete_missing_animation(&mut animations, tint.animation_id.take());
            }
        }
        for grade in shared.0.actor_color_grades.values_mut() {
            if grade.elapsed < grade.animation.duration() && grade.advance(delta) {
                crate::scene::complete_missing_animation(
                    &mut animations,
                    grade.animation_id.take(),
                );
            }
        }
    }

    fn build_visual_chain_app(dir: &std::path::Path, script_name: &str, source: &str) -> App {
        let vfs = crate::vfs::HdpVfs::new_with_config(dir, "settings.hson", script_name);
        let textures = crate::texture::load_texture_catalog(&vfs).unwrap();
        let audio = crate::audio::load_audio_catalog(&vfs).unwrap();

        let code = crate::script::story::compile_story_bytecode(script_name, source).unwrap();
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(StoryRuntime::new(code).unwrap());
        runtime.current_script = Some(script_name.into());
        runtime
            .ui_registry
            .insert("dialogue".into(), "printer::main".into());
        crate::script::story::restore_dialogue_mount(
            &mut runtime.mounted_ui_overlays,
            "printer::main",
        )
        .unwrap();

        let mut app = App::new();
        let dir_str = dir.to_string_lossy().into_owned();
        crate::vfs::register_platform_asset_source(&mut app, &dir_str, true, None);
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin::default(),
            bevy::image::ImagePlugin::default(),
        ))
        .register_asset_loader(bevy::image::ImageLoader::new(
            bevy::image::CompressedImageFormats::NONE,
        ))
        .init_asset::<Mesh>()
        .init_asset::< crate::render::character_part::AlphaMaskMaterial>()
        .init_asset::<crate::render::character_part::MultiplyMaterial>()
        .init_asset::<crate::render::world_sprite::WorldSpriteMaterial>()
        .init_asset::<crate::audio::EngineAudioSource>()
        .init_asset::<hiraku_video::VideoAsset>()
        .insert_resource(crate::HirakuCanvas::new(
            Handle::default(),
            UVec2::new(1920, 1080),
        ))
        .insert_resource(VfsResource(std::sync::Arc::new(vfs)))
        .insert_resource(textures)
        .insert_resource(audio)
        .insert_resource(runtime)
        .init_resource::<crate::dependencies::ScriptDependencies>()
        .init_resource::<PendingScriptCommands>()
        .init_resource::<SceneSharedState>()
        .init_resource::<UserSettings>()
        .init_resource::<crate::ui::UiModels>()
        .init_resource::<DialogueHistoryState>()
        .init_resource::<DialogueState>()
        .init_resource::<crate::scene::SceneChoiceState>()
        .init_resource::<crate::ui::ScreenUiState>()
        .init_resource::<crate::ui::OverlayUiState>()
        .init_resource::<crate::scene::UiStyle>()
        .insert_resource(crate::scene::UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        })
        .init_resource::<crate::scene::FrontendState>()
        .init_resource::<crate::scene::AnimationState>()
        .init_resource::<crate::scene::PendingAnimationCancels>()
        .init_resource::<hiraku_video::VideoPlayer>()
        .init_resource::<crate::scene::PendingMovieWaits>()
        .init_resource::<crate::runtime_control::RuntimeControlStatus>()
        .init_resource::<crate::runtime_control::RuntimeExitPolicy>()
        .init_resource::<crate::scene::save_preview::SavePreview>()
        .init_resource::<crate::character::CharacterCatalog>()
        .init_resource::<crate::render::camera::CameraState>()
        .init_resource::<crate::render::camera::CameraTweenState>()
        .init_resource::<crate::render::camera::CameraShakeState>()
        .init_resource::<crate::scene::VoiceState>()
        .init_resource::<crate::scene::PendingCharacterShows>()
        .init_resource::<crate::scene::PendingWaits>()
        .init_resource::<crate::scene::effect_wait::SceneEffectOwners>()
        .init_resource::<Time<crate::scene::clock::SceneClock>>()
        .init_resource::<crate::stage::runtime::StageRuntime>()
        .add_message::<bevy::app::AppExit>()
        .add_message::<crate::runtime_control::RuntimeExitRequested>()
        .add_message::<ScriptResponseMessage>()
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(PreUpdate, crate::scene::clock::advance);

        let printer_root = app
            .world_mut()
            .spawn((
                crate::scene::screen_ui::printer_visibility::PrinterUiRoot::default(),
                crate::scene::ui_keyframes::Opacity(1.0),
                Visibility::Inherited,
            ))
            .id();
        app.world_mut()
            .resource_mut::<crate::ui::OverlayUiState>()
            .roots
            .insert(
                crate::scene::screen_ui::printer_visibility::DIALOGUE_OVERLAY.into(),
                printer_root,
            );

        let overlay = app
            .world_mut()
            .spawn((
                crate::scene::OverlayMarker,
                crate::render::world_sprite::WorldSprite::from_color(
                    Color::BLACK.with_alpha(0.0),
                    Vec2::splat(6000.0),
                ),
                Transform::default(),
            ))
            .id();
        app.insert_resource(crate::scene::StageState {
            overlay: Some(overlay),
            ..default()
        });

        app.add_systems(
            Update,
            (
                crate::scene::tick_pending_waits,
                crate::scene::tick_animation_waits,
                poll_story_completions,
                drive_story_runtime,
                crate::scene::process_script_commands,
                (
                    crate::scene::curtain::update_curtains,
                    crate::scene::animate_visual_tweens,
                    crate::scene::curtain::complete_curtain_waits,
                )
                    .chain(),
                (
                    crate::render::camera::animate_camera_transition,
                    crate::render::camera::animate_camera_shake,
                )
                    .chain(),
                crate::scene::animate_character_motion_effects,
                tick_test_actor_appearance,
                crate::scene::actor_motion::animate,
                crate::scene::pictures::sync_pictures,
                crate::scene::effect_wait::complete,
                crate::scene::screen_ui::printer_visibility::tick,
                crate::scene::sync_scene_snapshot,
            )
                .chain(),
        );
        app
    }

    #[test]
    fn instant_skip_and_host_seek_reach_dialogue_in_one_frame_with_multi_frame_state_parity() {
        let fixture = TempFixtureDir::new("parity");
        let source = r#"
            let alice = char("alice")
            delay().time(500ms).await()
            bg("room").time(400ms).await()
            camera().zoom(1.25).offset(40.0, -20.0, 0.0).time(300ms).await()
            scene.shake(12.0, 8.0, 16ms).time(200ms).await()
            scene.curtain(0.35).color(16, 32, 64).time(250ms).await()
            alice.tint(200, 150, 100, 255).blur(2.5).time(300ms).await()
            alice.offset(.pos(24.0, -12.0)).time(250ms).await()
            printer.hide().time(200ms).await()
            "Alice": "Arrived in one frame!"
        "#;

        // 1. Baseline: normal non-skip playback (`duration_scale = 1.0`) must wait across frames.
        let mut baseline_app = build_visual_chain_app(&fixture.0, "chain.hks", source);
        baseline_app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            Duration::from_millis(100),
        ));
        baseline_app.insert_resource(crate::scene::playback::FastForward {
            active: false,
            duration_scale: 1.0,
            ..Default::default()
        });
        let mut baseline_frames = 0usize;
        for _ in 0..200 {
            baseline_app.update();
            baseline_frames += 1;
            assert!(
                !baseline_app.world().resource::<ScriptRuntimeState>().is_failed(),
                "baseline failed: {:?}",
                baseline_app.world().resource::<ScriptRuntimeState>().failure()
            );
            if baseline_app.world().resource::<DialogueState>().waiting.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            baseline_app.world().resource::<DialogueState>().waiting.is_some(),
            "baseline must eventually reach DialogueState.waiting (line={:?}, pending_waits={}, anim_waits={}, effect_waits={:?}, curtain_waits={})",
            baseline_app
                .world()
                .resource::<ScriptRuntimeState>()
                .story()
                .and_then(StoryRuntime::current_line),
            baseline_app.world().resource::<crate::scene::PendingWaits>().items.len(),
            baseline_app.world().resource::<crate::scene::AnimationState>().waits.len(),
            baseline_app
                .world_mut()
                .query::<&crate::scene::effect_wait::SceneEffectWait>()
                .iter(baseline_app.world())
                .map(|w| w.key.clone())
                .collect::<Vec<_>>(),
            baseline_app
                .world_mut()
                .query::<&crate::scene::curtain::CurtainWait>()
                .iter(baseline_app.world())
                .count(),
        );
        assert!(
            baseline_frames >= 8,
            "normal non-skip playback must wait across frames for each awaited effect (took {baseline_frames} frames)"
        );
        let baseline_scene = baseline_app.world().resource::<SceneSharedState>().0.clone();

        // 2. Instant skip triggers (`FastForward` with `duration_scale == 0.0`, `HostSeekTarget`, `HistorySeek`)
        //    must all reach `DialogueState.waiting` in 1 single `app.update()` frame with identical final state!
        enum Mode {
            FastForwardZeroScale,
            HostSeek,
            HistorySeek,
        }

        for mode in [
            Mode::FastForwardZeroScale,
            Mode::HostSeek,
            Mode::HistorySeek,
        ] {
            let mut app = build_visual_chain_app(
                &fixture.0,
                "chain.hks",
                &format!("{source}\nvoice(\"greeting\").await()"),
            );
            // Re-install the exact same script (plus an intermediate `voice().await()` before Say) to verify voice skip too:
            let source_with_voice = r#"
                let alice = char("alice")
                delay().time(500ms).await()
                bg("room").time(400ms).await()
                camera().zoom(1.25).offset(40.0, -20.0, 0.0).time(300ms).await()
                scene.shake(12.0, 8.0, 16ms).time(200ms).await()
                scene.curtain(0.35).color(16, 32, 64).time(250ms).await()
                alice.tint(200, 150, 100, 255).blur(2.5).time(300ms).await()
                alice.offset(.pos(24.0, -12.0)).time(250ms).await()
                voice("greeting").await()
                printer.hide().time(200ms).await()
                "Alice": "Arrived in one frame!"
            "#;
            let code =
                crate::script::story::compile_story_bytecode("chain.hks", source_with_voice)
                    .unwrap();
            app.world_mut()
                .resource_mut::<ScriptRuntimeState>()
                .start_story(StoryRuntime::new(code).unwrap());

            match mode {
                Mode::FastForwardZeroScale => {
                    app.insert_resource(crate::scene::playback::FastForward {
                        active: true,
                        duration_scale: 0.0,
                        ..Default::default()
                    });
                }
                Mode::HostSeek => {
                    let mut seek = crate::runtime_control::HostSeekTarget::default();
                    seek.current = Some(crate::runtime_control::HostLineSeek::new(
                        "chain.hks".into(),
                        99,
                    ));
                    app.insert_resource(seek);
                }
                Mode::HistorySeek => {
                    app.world_mut()
                        .resource_mut::<DialogueHistoryState>()
                        .seek
                        .forward = Some(crate::state::SeekKind::Scene);
                }
            }

            // Single frame!
            app.update();

            let runtime = app.world().resource::<ScriptRuntimeState>();
            assert!(
                !runtime.is_failed(),
                "instant skip failed: {:?}",
                runtime.failure()
            );
            assert!(
                app.world().resource::<DialogueState>().waiting.is_some(),
                "must reach DialogueState.waiting in 1 single app.update() frame"
            );
            assert!(app.world().resource::<crate::scene::PendingWaits>().items.is_empty());
            assert!(app.world().resource::<crate::scene::AnimationState>().waits.is_empty());

            let scene = &app.world().resource::<SceneSharedState>().0;
            assert_eq!(scene.dialogue, baseline_scene.dialogue);
            assert_eq!(scene.printer_visible, baseline_scene.printer_visible);
            assert_eq!(scene.pictures, baseline_scene.pictures);
            assert_eq!(scene.camera.views.view(crate::script::story::CameraEffectScope::World),
                baseline_scene.camera.views.view(crate::script::story::CameraEffectScope::World));
            assert_eq!(scene.camera.shake, baseline_scene.camera.shake);
            assert_eq!(scene.overlay_alpha, baseline_scene.overlay_alpha);
            let curtain = scene.curtain.as_ref().expect("curtain snapshot");
            let baseline_curtain = baseline_scene
                .curtain
                .as_ref()
                .expect("baseline curtain snapshot");
            assert_eq!(curtain.color, baseline_curtain.color);
            assert_eq!(curtain.target_color, baseline_curtain.target_color);
            assert_eq!(curtain.mask, baseline_curtain.mask);
            assert_eq!(curtain.softness, baseline_curtain.softness);
            assert_eq!(curtain.target, baseline_curtain.target);
            assert_eq!(curtain.remaining, baseline_curtain.remaining);
            assert_eq!(
                scene.actor_tints["alice"].color,
                baseline_scene.actor_tints["alice"].color
            );
            assert_eq!(
                scene.actor_blurs["alice"].radius,
                baseline_scene.actor_blurs["alice"].radius
            );
            assert_eq!(
                scene.actor_motions["alice"].offset,
                baseline_scene.actor_motions["alice"].offset
            );
            assert!(scene.actor_motions["alice"].finished);
        }

        // 3. Direct unit check on legacy `StageCommand::SetBackground`: short-circuit clears fade and animation_id.
        let mut legacy_bg = ScriptCommand::Stage(StageCommand::SetBackground {
            path: "textures/room.png".into(),
            fade: Some(Duration::from_millis(400)),
            animation_id: Some(crate::script::story::AnimationId::new(ScriptRequestId(42))),
        });
        let mut tiny_story = StoryRuntime::new(
            crate::script::story::compile_story_bytecode("tiny.hks", "delay().time(1s).await()")
                .unwrap(),
        )
        .unwrap();
        let Some(StoryRuntimeEvent::TaskEffect {
            instance: sample_instance,
            ..
        }) = tiny_story.step().unwrap()
        else {
            panic!("expected sample TaskEffect");
        };
        let mut check_app = App::new();
        let shared = SceneSharedState::default();
        let pending = PendingScriptCommands::default();
        let mut system_state: bevy::ecs::system::SystemState<Commands> =
            bevy::ecs::system::SystemState::new(check_app.world_mut());
        let mut cmds = system_state.get_mut(check_app.world_mut()).unwrap();
        assert!(try_short_circuit_task_command(
            &mut legacy_bg,
            sample_instance,
            &mut cmds,
            &shared,
            &pending,
            None,
        ));
        system_state.apply(check_app.world_mut());
        assert!(matches!(
            legacy_bg,
            ScriptCommand::Stage(StageCommand::SetBackground {
                fade: None,
                animation_id: None,
                ..
            })
        ));
    }

    #[test]
    fn checkpoint_restore_and_nonzero_skip_scale_do_not_short_circuit_tasks() {
        let fixture = TempFixtureDir::new("restore_and_scaled");
        let source = r#"
            delay().time(500ms).await()
            "Alice": "After delay"
        "#;

        // 1. Non-zero `duration_scale` (e.g. latched Toggle Skip at `1/32` or normal `1.0`) must NOT short-circuit in ingress.
        for (active, scale) in [(true, 0.03125f32), (false, 1.0f32)] {
            let mut app = build_visual_chain_app(&fixture.0, "scaled.hks", source);
            app.insert_resource(crate::scene::playback::FastForward {
                active,
                duration_scale: scale,
                ..Default::default()
            });
            app.update();
            assert!(
                app.world().resource::<DialogueState>().waiting.is_none(),
                "duration_scale={scale} (active={active}) must not bypass timed delay in frame 1"
            );
            assert_eq!(
                app.world().resource::<crate::scene::PendingWaits>().items.len(),
                1
            );
        }

        // 2. Checkpoint restoration (`restored_instance == Some(instance)`) must NEVER short-circuit
        //    even when `FastForward { active: true, duration_scale: 0.0 }` is active!
        let restore_source = r#"
            let d = delay().time(500ms)
            let b = bg("room").time(400ms)
            let c = camera().zoom(1.5).time(300ms)
            let k = scene.curtain(0.5).time(250ms)
            d.await()
            b.await()
            c.await()
            k.await()
            "Alice": "After restored waits"
        "#;
        let code =
            crate::script::story::compile_story_bytecode("restored.hks", restore_source).unwrap();
        let mut live = StoryRuntime::new(code.clone()).unwrap();
        while live.step().unwrap().is_some() {}
        let snapshot = live.snapshot().unwrap();

        let mut app = build_visual_chain_app(&fixture.0, "restored.hks", restore_source);
        app.world_mut()
            .resource_mut::<ScriptRuntimeState>()
            .start_story(StoryRuntime::restore(code, snapshot).unwrap());
        app.insert_resource(crate::scene::playback::FastForward {
            active: true,
            duration_scale: 0.0,
            ..Default::default()
        });

        app.update();
        assert!(
            app.world().resource::<DialogueState>().waiting.is_none(),
            "restored_instance tasks must never be short-circuited in ingress on the restore frame"
        );
        assert_eq!(
            app.world().resource::<crate::scene::PendingWaits>().items.len(),
            1,
            "restored delay must still register its PendingWait"
        );
    }

    #[test]
    fn unscaled_delay_input_permission_scope_and_host_seek_target_line_preserve_barriers() {
        let fixture = TempFixtureDir::new("barriers");

        // 1. `delay().unscaled().time(500ms).await()` must NOT be short-circuited even under `duration_scale == 0.0`.
        let mut unscaled_app = build_visual_chain_app(
            &fixture.0,
            "unscaled.hks",
            "delay().unscaled().time(0s).await()\ndelay().unscaled().time(500ms).await()\n\"Alice\": \"After unscaled\"",
        );
        unscaled_app.insert_resource(crate::scene::playback::FastForward {
            active: true,
            duration_scale: 0.0,
            ..Default::default()
        });
        unscaled_app.update();
        assert!(unscaled_app.world().resource::<DialogueState>().waiting.is_none());
        let waits = &unscaled_app.world().resource::<crate::scene::PendingWaits>().items;
        assert_eq!(waits.len(), 1);
        assert!(waits[0].unscaled);
        assert_eq!(waits[0].timer.duration(), Duration::from_millis(500));

        // 2. Disabling `fastForward` permission mid-batch stops player fast-forward short-circuiting immediately.
        let mut locked_app = build_visual_chain_app(
            &fixture.0,
            "locked.hks",
            "delay().time(500ms).await()\nstory.withInput(.{ permissions: .{ fastForward: false } }) {\n    delay().time(400ms).await()\n}\n\"Alice\": \"After lock\"",
        );
        locked_app.insert_resource(crate::scene::playback::FastForward {
            active: true,
            duration_scale: 0.0,
            ..Default::default()
        });
        locked_app.update();
        assert!(
            locked_app.world().resource::<DialogueState>().waiting.is_none(),
            "withoutSkip / fastForward:false scope must stop player skip short-circuiting in the same batch"
        );
        assert_eq!(
            locked_app.world().resource::<crate::scene::PendingWaits>().items[0]
                .timer
                .duration(),
            Duration::from_millis(400)
        );

        // 3. Unpaused `HostSeekTarget` short-circuits lines `< target_line` and stops at `target_line` without overshooting.
        let mut seek_app = build_visual_chain_app(
            &fixture.0,
            "seek_line.hks",
            "delay().time(500ms).await()\nbg(\"room\").time(400ms).await()\ndelay().time(600ms).await()\n\"Alice\": \"Line 4\"",
        );
        let mut seek = crate::runtime_control::HostSeekTarget::default();
        seek.current = Some(crate::runtime_control::HostLineSeek::new(
            "seek_line.hks".into(),
            3,
        ));
        seek_app.insert_resource(seek);
        seek_app.update();
        assert!(
            seek_app.world().resource::<DialogueState>().waiting.is_none(),
            "PlayScriptAtLine(3) must not skip past line 3's own timed delay onto line 4"
        );
        assert!(
            seek_app
                .world()
                .resource::<SceneSharedState>()
                .0
                .pictures
                .contains_key("Backgrounds"),
            "lines 1..2 before target_line=3 must have executed and settled in frame 1"
        );
        assert_eq!(
            seek_app.world().resource::<crate::scene::PendingWaits>().items[0]
                .timer
                .duration(),
            Duration::from_millis(600)
        );
    }

    mod character_tests;

    fn register_alice(app: &mut App) {
        use crate::character::{
            CharacterBlendMode, CharacterDefinition, CharacterKind, CharacterPartDefinition,
        };
        // Register layered character `alice` with 3 distinct expression parts.
        use crate::character::CharacterExpressionDefinition;
        let make_part = |id: &str, layer: f32| CharacterPartDefinition {
            id: id.into(),
            slot: Some(if layer == 0.0 { 0 } else { 1 }),
            path: "textures/room.png".into(),
            pack_source: false,
            offset: Vec2::ZERO,
            layer,
            rect: None,
            mask: None,
            blend: CharacterBlendMode::Normal,
            color: [255, 255, 255, 255],
        };
        let mut expressions = BTreeMap::new();
        for expr in ["happy", "sad", "surprised"] {
            expressions.insert(
                expr.into(),
                CharacterExpressionDefinition {
                    slot: None,
                    parts: vec!["body".into(), expr.into()],
                    expressions: Vec::new(),
                },
            );
        }
        let def = CharacterDefinition {
            name: "alice".into(),
            kind: CharacterKind::Layered2d,
            slots: BTreeMap::from([("body".into(), 0), ("face".into(), 1)]),
            parts: vec![
                make_part("body", 0.0),
                make_part("happy", 1.0),
                make_part("sad", 1.0),
                make_part("surprised", 1.0),
            ],
            part_texture_ids: BTreeMap::new(),
            expressions,
            basis: Vec::new(),
            default_expression: Some("happy".into()),
            motions: BTreeMap::new(),
            transitions: Vec::new(),
            default_motion: None,
            default_fade: Duration::from_millis(120),
            video: None,
            gltf: None,
        };
        app.world_mut()
            .resource_mut::<crate::character::CharacterCatalog>()
            .characters
            .insert("alice".into(), def);
    }

    #[test]
    fn character_show_short_circuits_during_instant_skip_and_preserves_final_pose() {
        let fixture = TempFixtureDir::new("char_show_skip");
        let source = r#"
            let alice = char("alice")
            alice.pose("happy").at(.pos(-120, 0)).show().time(300ms).await()
            alice.pose("sad").at(.pos(40, 10)).show().time(250ms).await()
            alice.pose("surprised").at(.pos(180, -20)).show().time(200ms).await()
            "Alice": "Final pose reached in one frame!"
        "#;
        let mut app = build_visual_chain_app(&fixture.0, "char_show.hks", source);

        register_alice(&mut app);
        app.insert_resource(crate::scene::playback::FastForward {
            active: true,
            duration_scale: 0.0,
            ..Default::default()
        });

        app.update();

        assert!(
            app.world().resource::<DialogueState>().waiting.is_some(),
            "all 3 CharacterCommand::Show calls must short-circuit in 1 frame during instant_skip"
        );
        assert!(
            app.world().resource::<crate::scene::AnimationState>().waits.is_empty(),
            "short-circuited CharacterCommand::Show must not register AnimationCommand::Wait"
        );
        let stage = app.world().resource::<crate::scene::StageState>();
        assert_eq!(
            stage.character_positions.get("alice").copied(),
            Some(Vec2::new(180.0, -20.0)),
            "final character position must match the last Show"
        );
        let active = stage
            .character_active_parts
            .get("alice")
            .expect("alice active parts");
        assert!(
            active.iter().any(|id| id.contains("body")),
            "body part must remain active: {active:?}"
        );
        assert!(
            active.iter().any(|id| id.contains("surprised")),
            "final expression `surprised` must be active: {active:?}"
        );
        assert!(
            !active.iter().any(|id| id.contains("happy") || id.contains("sad")),
            "superseded expressions must not remain in active parts: {active:?}"
        );

        let pending = app.world().resource::<crate::scene::PendingCharacterShows>();
        for item in &pending.items {
            assert_eq!(
                item.fade,
                Some(Duration::ZERO),
                "all surviving pending shows after instant_skip must have zero fade"
            );
            assert!(
                !item
                    .entity_ids
                    .iter()
                    .any(|id| id.contains("happy") || id.contains("sad")),
                "stale superseded parts must be purged from PendingCharacterShows: {:?}",
                item.entity_ids
            );
        }

        // Verify snapped ActorPlacement has no lingering 300ms tween.
        let root = *stage.character_roots.get("alice").expect("alice root");
        let placement = app
            .world()
            .get::<crate::scene::character::ActorPlacement>(root)
            .expect("alice ActorPlacement");
        assert!(!placement.is_animating(), "short-circuited Show must snap placement immediately");
        assert!(
            placement
                .current
                .translation
                .truncate()
                .abs_diff_eq(Vec2::new(180.0, -20.0), 1e-3),
            "ActorPlacement current translation must snap to final position: {:?}",
            placement.current.translation
        );
    }

}

#[cfg(test)]
mod scoped_tests;
