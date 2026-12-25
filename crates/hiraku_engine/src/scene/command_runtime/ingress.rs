use crate::scene::command_runtime::{AnimationCommand, AudioCommand, BTreeMap, CameraCommand, CharacterCommand, DialogueCommand, DialogueHistoryState, PendingScriptCommands, RuntimeCommand, SceneSharedState, ScriptCommand, ScriptResponse, ScriptResponseMessage, ScriptRuntimeState, StageCommand, StoredValue, StoryRuntime, TextureCatalog, UiFailure, UiInput, UiPlacement, UserSettings, VfsResource, warn};
use crate::scene::DialogueState;
#[cfg(test)]
use crate::scene::command_runtime::{QueuedSceneCommand};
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
    (save_captures, exit, stage, mut host_seek, host_pause, scene_clock): (
        Query<(), With<crate::scene::save_preview::PendingSlotMutation>>,
        Option<Res<crate::runtime_control::ExitDrain>>,
        Option<Res<crate::scene::StageState>>,
        Option<ResMut<crate::runtime_control::HostSeekTarget>>,
        Option<Res<crate::stage_inspect::HostPauseState>>,
        Option<Res<Time<crate::scene::clock::SceneClock>>>,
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
        && stage.is_some_and(|stage| !stage.pending_character_restore.is_empty()) {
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
        if let Some(event) = event {
            let effect_instance = match &event {
                StoryRuntimeEvent::TaskEffect { instance, .. } => Some(*instance),
                _ => None,
            };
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
                            if reissued && runtime.story().is_some_and(|s| s.restoring_later_hide(actor_id))
                                && !shared_state.0.actor_exits.contains_key(actor_id)
                                && !shared_state.0.sprites.iter().any(|s|
                                    crate::scene::character::restored_character_actor_id(&s.id) == Some(actor_id.as_str())) =>
                        {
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
        let code = crate::script::story::compile_story_bytecode(
            "alice.hks",
            "clock.countdown().time(1s).onExpire(\"bob.hks\")\ndelay().time(30s).await()\n\"must not execute\"",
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

}

#[cfg(test)]
mod scoped_tests;
