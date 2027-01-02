mod context;
pub(crate) use context::SceneCommandContext;
use crate::scene::{AlphaMaskMaterial, AnimationCommand, AnimationState, AppExit, AudioCommand, BTreeMap, BackgroundLayer, CameraCommand, CameraShakeState, CameraState, CameraTweenState, CharacterCatalog, CharacterCommand, ChoiceUi, DialogueCommand, DialogueHistoryState, DialogueRoot, DialogueState, FrontendState, HintText, ImageLayerSnapshot, LineText, MultiplyMaterial, OverlayUiState, PendingAnimationCancels, PendingAnimationWait, PendingCharacterShows, PendingMovieWaits, PendingWaits, RuntimeCommand, STAGE_Z_BACKGROUND, SceneChoiceState, SceneSharedState, SceneSnapshot, ScreenUiState, ScriptCommand, ScriptResponse, ScriptResponseMessage, ScriptRuntimeState, SettingsCommand, SpeakerText, StageCommand, StageState, StoredValue, StoryRuntime, SystemParam, TextureCatalog, UiFonts, UiStyle, UserSettings, VecDeque, VfsResource, VideoPlayer, VisualTween, VoiceState, WorldSprite, WorldSpriteMaterial, actor_motion, adjusted_volume, clear_choice_ui, clear_overlay_ui, clear_screen_ui, complete_missing_animation, dispatch_clip_motion, dispatch_video_command, finish_all_voices, hide_character_entities, info, pictures, queue_character_show, restore_scene_snapshot, should_clear_stale_screen_before_command, show_multi_mode_character, start_camera_tween, stop_actor_clip_motion, warn, world_sprite_render_components, write_user_settings};
use bevy::prelude::*;

mod audio_commands;
mod cancellation;
mod dialogue_commands;
mod ingress;
mod navigation_sources;
mod ui_commands;
pub(super) mod ui_preparation;

use navigation_sources::{NavigationProgram, NavigationSource};
#[cfg(test)]
use navigation_sources::load_navigation_program;

pub(super) use ui_preparation::{UiFailure, UiInput, UiPlacement};
use ui_preparation::QueuedUi;

use crate::script::navigation::{NavigationKind, NavigationReset};
#[cfg(test)]
use crate::script::navigation::NavigationRequest;
use audio_commands::dispatch_audio_command;
pub(super) use audio_commands::{release_skipped_music, stop_sfx_channel};
use dialogue_commands::dispatch_dialogue_command;
pub(crate) use ingress::{drive_story_runtime, poll_story_completions};
pub(in crate::scene) use ui_commands::dispatch_ui_command;
pub(super) use ingress::fail_runtime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HostNavigationTicket {
    pub(crate) project_epoch: u64,
    pub(crate) request_id: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HostNavigationOutcome {
    Installed {
        ticket: HostNavigationTicket,
    },
    Failed {
        ticket: HostNavigationTicket,
        error: String,
    },
}

#[derive(Debug)]
enum QueuedSceneCommand {
    Script(ScriptCommand),
    Ui(QueuedUi),
}

#[derive(Debug)]
pub(crate) struct SequencedScriptCommand {
    pub(crate) sequence: u64,
    command: QueuedSceneCommand,
    host_requested: bool,
    host_navigation_ticket: Option<HostNavigationTicket>,
    provenance: Option<crate::stage_inspect::StageProvenance>,
}

#[derive(Resource, Default, Debug)]
pub(crate) struct PendingScriptCommands {
    next_sequence: u64,
    last_dispatched_sequence: Option<u64>,
    items: VecDeque<SequencedScriptCommand>,
    queued_ui: usize,
    navigation_source: Option<NavigationSource>,
    host_navigation_outcomes: VecDeque<HostNavigationOutcome>,
    pub(crate) current_provenance: Option<crate::stage_inspect::StageProvenance>,
}

impl PendingScriptCommands {
    pub(super) fn is_preparing(&self) -> bool {
        self.queued_ui != 0 || self.navigation_source.is_some()
    }

    pub(crate) fn pending_navigation_preserves_stage(&self) -> bool {
        matches!(
            self.items.front().map(|queued| &queued.command),
            Some(QueuedSceneCommand::Script(ScriptCommand::Runtime(
                RuntimeCommand::Navigate { request, .. }
            ))) if request.reset == NavigationReset::None
        )
    }

    pub(crate) fn is_settled(&self) -> bool {
        self.items.is_empty() && !self.is_preparing()
    }

    pub(crate) fn has_host_navigation(&self) -> bool {
        self.items.iter().any(|queued| {
            queued.host_requested
                && matches!(
                    queued.command,
                    QueuedSceneCommand::Script(ScriptCommand::Runtime(
                        RuntimeCommand::Navigate { .. }
                    ))
                )
        })
    }

    pub(crate) fn has_host_navigation_for(&self, ticket_pair: (u64, u64)) -> bool {
        let ticket = HostNavigationTicket {
            project_epoch: ticket_pair.0,
            request_id: ticket_pair.1,
        };
        self.items.iter().any(|queued| {
            queued.host_navigation_ticket == Some(ticket)
                && matches!(
                    queued.command,
                    QueuedSceneCommand::Script(ScriptCommand::Runtime(
                        RuntimeCommand::Navigate { .. }
                    ))
                )
        })
    }

    pub(crate) fn cancel_host_navigations(&mut self) {
        self.items.retain(|queued| {
            !(queued.host_requested
                && matches!(
                    queued.command,
                    QueuedSceneCommand::Script(ScriptCommand::Runtime(
                        RuntimeCommand::Navigate { .. }
                    ))
                ))
        });
    }

    pub(crate) fn fail_queued_host_navigations(&mut self, error: &str) {
        let mut failed_tickets = Vec::new();
        self.items.retain(|queued| {
            let is_host_nav = queued.host_requested
                && matches!(
                    queued.command,
                    QueuedSceneCommand::Script(ScriptCommand::Runtime(
                        RuntimeCommand::Navigate { .. }
                    ))
                );
            if is_host_nav {
                if let Some(ticket) = queued.host_navigation_ticket {
                    failed_tickets.push((ticket.project_epoch, ticket.request_id));
                }
                false
            } else {
                true
            }
        });
        for ticket_pair in failed_tickets {
            self.record_host_navigation_failed(ticket_pair, error.to_owned());
        }
    }

    pub(crate) fn record_host_navigation_installed(&mut self, ticket_pair: (u64, u64)) {
        let ticket = HostNavigationTicket {
            project_epoch: ticket_pair.0,
            request_id: ticket_pair.1,
        };
        self.host_navigation_outcomes
            .push_back(HostNavigationOutcome::Installed { ticket });
    }

    pub(crate) fn record_host_navigation_failed(
        &mut self,
        ticket_pair: (u64, u64),
        error: impl Into<String>,
    ) {
        let ticket = HostNavigationTicket {
            project_epoch: ticket_pair.0,
            request_id: ticket_pair.1,
        };
        self.host_navigation_outcomes
            .push_back(HostNavigationOutcome::Failed {
                ticket,
                error: error.into(),
            });
    }

    pub(crate) fn take_host_navigation_outcome(
        &mut self,
        expected_pair: (u64, u64),
    ) -> Option<Result<(), String>> {
        let expected = HostNavigationTicket {
            project_epoch: expected_pair.0,
            request_id: expected_pair.1,
        };
        let mut found = None;
        self.host_navigation_outcomes.retain(|outcome| {
            let ticket = match outcome {
                HostNavigationOutcome::Installed { ticket }
                | HostNavigationOutcome::Failed { ticket, .. } => *ticket,
            };
            if ticket == expected && found.is_none() {
                found = Some(match outcome {
                    HostNavigationOutcome::Installed { .. } => Ok(()),
                    HostNavigationOutcome::Failed { error, .. } => Err(error.clone()),
                });
                false
            } else {
                // Prune obsolete outcomes from superseded epochs or older request IDs.
                ticket.project_epoch >= expected.project_epoch
                    && !(ticket.project_epoch == expected.project_epoch
                        && ticket.request_id < expected.request_id)
            }
        });
        found
    }

    #[cfg(test)]
    pub(crate) fn pop_host_navigation_for_test(
        &mut self,
    ) -> Option<(
        Option<(u64, u64)>,
        crate::script::navigation::NavigationRequest,
        crate::script::story::StoryProgram,
    )> {
        let idx = self.items.iter().position(|queued| {
            queued.host_requested
                && matches!(
                    queued.command,
                    QueuedSceneCommand::Script(ScriptCommand::Runtime(
                        RuntimeCommand::Navigate { program: Some(_), .. }
                    ))
                )
        })?;
        let removed = self.items.remove(idx)?;
        let ticket = removed
            .host_navigation_ticket
            .map(|t| (t.project_epoch, t.request_id));
        match removed.command {
            QueuedSceneCommand::Script(ScriptCommand::Runtime(RuntimeCommand::Navigate {
                request,
                program: Some(program),
            })) => Some((ticket, request, *program)),
            _ => None,
        }
    }

    pub(crate) fn enqueue(&mut self, command: ScriptCommand) -> u64 {
        self.enqueue_body_with_ticket(QueuedSceneCommand::Script(command), false, None)
    }

    #[allow(dead_code)]
    pub(crate) fn enqueue_host(&mut self, command: ScriptCommand) -> u64 {
        self.enqueue_body_with_ticket(QueuedSceneCommand::Script(command), true, None)
    }

    pub(crate) fn enqueue_host_navigation(
        &mut self,
        ticket_pair: (u64, u64),
        command: ScriptCommand,
    ) -> u64 {
        let ticket = HostNavigationTicket {
            project_epoch: ticket_pair.0,
            request_id: ticket_pair.1,
        };
        self.enqueue_body_with_ticket(QueuedSceneCommand::Script(command), true, Some(ticket))
    }

    fn enqueue_body(&mut self, command: QueuedSceneCommand, host_requested: bool) -> u64 {
        self.enqueue_body_with_ticket(command, host_requested, None)
    }

    fn enqueue_body_with_ticket(
        &mut self,
        command: QueuedSceneCommand,
        host_requested: bool,
        host_navigation_ticket: Option<HostNavigationTicket>,
    ) -> u64 {
        let sequence = self.next_sequence;
        self.next_sequence = self
            .next_sequence
            .checked_add(1)
            .expect("script command sequence exhausted");
        let provenance = (!host_requested)
            .then(|| self.current_provenance.clone())
            .flatten();
        self.items.push_back(SequencedScriptCommand {
            sequence,
            command,
            host_requested,
            host_navigation_ticket,
            provenance,
        });
        sequence
    }

    fn dispatch_next(&mut self) -> Option<SequencedScriptCommand> {
        let queued = self.items.pop_front()?;
        debug_assert!(
            self.last_dispatched_sequence
                .is_none_or(|previous| queued.sequence > previous),
            "script commands must be dispatched in sequence order"
        );
        self.last_dispatched_sequence = Some(queued.sequence);
        Some(queued)
    }

    pub(super) fn discard_failed_story_commands(&mut self) {
        self.items.retain(|queued| queued.host_requested);
        self.queued_ui = 0;
        self.navigation_source = None;
    }

    fn prepare_session_dispatch(&mut self, runtime: &mut ScriptRuntimeState) -> bool {
        if !runtime.take_failure_cleanup() { return false; }
        self.discard_failed_story_commands();
        true
    }

    pub(crate) fn clear(&mut self) {
        self.items.clear();
        self.queued_ui = 0;
        self.navigation_source = None;
        self.current_provenance = None;
    }
}

#[cfg(test)]
fn prepare_navigation_story(
    runtime: &ScriptRuntimeState,
    navigation: &NavigationRequest,
    program: crate::script::story::StoryProgram,
    settings: &UserSettings,
) -> Result<StoryRuntime, String> {
    StoryRuntime::prepare_navigation(program, runtime.story(), navigation, settings).map_err(|error| error.to_string())
}

fn reject_navigation(runtime: &mut ScriptRuntimeState) {
    if let Some(story) = runtime.story_mut() {
        story.navigation_failed();
    }
    // A failed destination is external input not represented by the replay log.
    // Keep checkpoint persistence available, without claiming replay completeness.
    if let Some(journal) = runtime.replay.as_mut() {
        journal.complete = false;
    }
}

pub(crate) fn process_script_commands(mut redraw: crate::redraw::Redraw, mut ctx: SceneCommandContext) {
    if ctx.exit.as_ref().is_some_and(|exit| exit.is_pending()) {
        ctx.execution.pending_commands.clear();
        return;
    }
    if !ctx.save_captures.is_empty() && !ctx.execution.pending_commands.has_host_navigation() {
        return;
    }
    let mut dependencies = ctx.dependencies;
    let ui = ctx.ui;
    let execution = ctx.execution;
    let mut render_assets = ctx.render_assets;
    let mut commands = ctx.commands;
    let mut app_exit = ctx.app_exit;
    let exit_policy = ctx.exit_policy;
    let mut exit_requests = ctx.exit_requests;
    let mut exit_drain = ctx.exit;
    let asset_server = ctx.asset_server;
    let images = render_assets.images;
    let vfs = ctx.vfs;
    let mut shared_state = ctx.shared_state;
    let characters = render_assets.characters;
    let mut user_settings = ctx.user_settings;
    let ui_fonts = ui.ui_fonts;
    let ui_style = ui.ui_style;
    let mut frontend = ctx.frontend;
    let mut stage = ctx.stage;
    let mut camera_state = ctx.camera_state;
    let mut camera_tweens = ctx.camera_tweens;
    let mut camera_shake = ctx.camera_shake;
    let mut pending_script_commands = execution.pending_commands;
    let mut script_runtime = execution.runtime;
    if script_runtime.restore_pending {
        pending_script_commands.cancel_ui_preparations();
        pending_script_commands.navigation_source = None;
        redraw.request();
        return;
    }
    let mut dialogue_state = ui.dialogue_state;
    let mut pacing = ui.pacing;
    let mut dialogue_history = ui.dialogue_history;
    let mut choice_state = ui.choice_state;
    let mut screen_state = ui.screen_state;
    let mut overlay_state = ui.overlay_state;
    let mut animations = execution.animations;
    let mut animation_cancels = execution.animation_cancels;
    let mut video_player = execution.video_player;
    let mut movie_waits = execution.movie_waits;
    let mut host_control = execution.host_control;
    let mut voice_state = ctx.voice_state;
    let mut pending_characters = ctx.pending_characters;
    let mut waits = ctx.waits;
    let mut meshes = render_assets.meshes;
    let mut alpha_mask_materials = render_assets.alpha_mask_materials;
    let mut multiply_materials = render_assets.multiply_materials;
    let mut world_sprite_materials = render_assets.world_sprite_materials;
    let choice_ui_roots = ui.choice_ui_roots;
    let mut dialogue_root = ui.dialogue_root;
    let mut speaker_text = ui.speaker_text;
    let mut line_text = ui.line_text;
    let line_text_entity = ui.line_text_entity;
    let mut stage_provenance = ctx.stage_provenance;
    let mut stage_overrides = ctx.stage_overrides;

    // Cancellation is performed even while storage is busy or a failed story cannot step.
    if pending_script_commands.prepare_session_dispatch(&mut script_runtime) {
        dialogue_state.speech.stop();
        if screen_state.waiting.is_none_or(|request| !script_runtime.owns_request(request)) {
            clear_screen_ui(&mut commands, &mut screen_state);
        }
        if choice_state.waiting.is_none_or(|request| !script_runtime.owns_request(request)) {
            clear_choice_ui(&mut commands, &choice_ui_roots);
            choice_state.options.clear();
            choice_state.waiting = None;
        }
        dialogue_state.reveal_waits.retain(|&(request, _)| script_runtime.owns_request(request));
        if dialogue_state.waiting.as_ref().and_then(|wait| wait.request)
            .is_none_or(|request| !script_runtime.owns_request(request)) {
            dialogue_state.waiting = None;
            dialogue_state.reveal = None;
        }
        for wait in &waits.items {
            if !script_runtime.owns_request(wait.done) {
                animation_cancels.ids.extend(wait.animation_id.iter().cloned());
            }
        }
        for wait in &animations.waits {
            if !script_runtime.owns_request(wait.done) {
                animation_cancels.ids.extend(wait.ids.iter().cloned());
            }
        }
        waits.items.retain(|wait| script_runtime.owns_request(wait.done));
        animations.waits.retain(|wait| script_runtime.owns_request(wait.done));
        finish_all_voices(&mut commands, &mut animations, &mut voice_state);
        movie_waits.cancel(&mut video_player);
        // Fresh restore/new-session commands have not dispatched yet and must survive.
    }

    loop {
        let _ui_activities = pending_script_commands.prepare_front_ui(&mut script_runtime, &mut redraw,
            |root| commands.get_entity(root).is_ok());
        if matches!(pending_script_commands.items.front().map(|queued| &queued.command), Some(QueuedSceneCommand::Ui(_)))
            || (_ui_activities.is_none() && !crate::storage::storage_ready())
        {
            if let hiraku_storage::RuntimeStorageStatus::Failed(ref storage_err) =
                hiraku_storage::runtime_status()
                && pending_script_commands.has_host_navigation()
            {
                let msg = format!("Persistent storage failed: {storage_err}");
                pending_script_commands.fail_queued_host_navigations(&msg);
                host_control.restart = crate::runtime_control::RestartState::Failed;
                if host_control.last_error.is_none() {
                    host_control.last_error = Some(msg);
                }
            }
            break;
        }
        // Inspect without consuming the command: its sequence and the caller
        // remain intact throughout asynchronous preload.
        if let Some(SequencedScriptCommand {
            command:
                QueuedSceneCommand::Script(ScriptCommand::Runtime(RuntimeCommand::Navigate {
                    request: navigation,
                    ..
                })),
            ..
        }) = pending_script_commands.items.front()
            && navigation.should_preload(script_runtime.story())
        {
            let target = crate::script::navigation::resolve_navigation_path(
                &vfs.0,
                navigation
                    .origin
                    .as_deref()
                    .or(script_runtime.current_script.as_deref()),
                &navigation.path,
            );
            match dependencies.prepare(&vfs.0, &asset_server, &target) {
                Ok(false) => break,
                Err(error) => {
                    crate::script::emit_script_diagnostic("failed to preload script:", &error);
                    let popped = pending_script_commands.dispatch_next();
                    if let Some(ref popped_cmd) = popped {
                        if let Some(ticket) = popped_cmd.host_navigation_ticket {
                            pending_script_commands.record_host_navigation_failed(
                                (ticket.project_epoch, ticket.request_id),
                                error.clone(),
                            );
                        }
                        if matches!(
                            popped_cmd.command,
                            QueuedSceneCommand::Script(ScriptCommand::Runtime(
                                RuntimeCommand::Navigate {
                                    program: Some(_),
                                    ..
                                }
                            ))
                        ) {
                            host_control.restart = crate::runtime_control::RestartState::Failed;
                            host_control.last_error = Some(error.clone());
                        }
                    }
                    pending_script_commands.navigation_source = None;
                    reject_navigation(&mut script_runtime);
                    let retry = if script_runtime.story().is_some_and(StoryRuntime::navigation_pending) {
                        " Advance to retry."
                    } else {
                        ""
                    };
                    frontend.notice = Some(format!("Navigation failed: {error}.{retry}"));
                    dependencies.loading = false;
                    dependencies.error = None;
                    break;
                }
                Ok(true) => (),
            }
        }
        let prepared_story = match pending_script_commands.navigation_program(&vfs, &script_runtime, &user_settings, &mut redraw) {
            NavigationProgram::NotRequired => None,
            NavigationProgram::Ready(result) => Some(result),
            NavigationProgram::Waiting => break,
            NavigationProgram::Cancelled => {
                pending_script_commands.discard_failed_story_commands();
                continue;
            }
        };
        if dialogue_state.auto_enabled
            && user_settings.reading.auto_voice == crate::storage::AutoVoice::NextVoiced
            && (voice_state.active.is_some() || !voice_state.concurrent.is_empty())
            && let Some(SequencedScriptCommand {
                command: QueuedSceneCommand::Script(front),
                host_requested,
                ..
            }) = pending_script_commands.items.front()
            && !*host_requested
        {
            let blocks_for_voice = match front {
                ScriptCommand::Audio(AudioCommand::PlayVoice { character, .. }) => {
                    character.as_deref().is_none_or(|c| !user_settings.character_voice_muted(c))
                }
                ScriptCommand::Audio(AudioCommand::StopVoice)
                | ScriptCommand::Ui(crate::script::story::UiCommand::SetPrinterVisible { visible: false, .. })
                | ScriptCommand::Ui(crate::script::story::UiCommand::ShowScreen { push: false, .. })
                | ScriptCommand::Runtime(RuntimeCommand::Navigate { .. }) => true,
                _ => false,
            };
            if blocks_for_voice {
                redraw.request();
                break;
            }
        }
        let Some(queued) = pending_script_commands.dispatch_next() else {
            break;
        };
        let cmd_provenance = queued.provenance;
        let host_nav_ticket = queued
            .host_navigation_ticket
            .map(|t| (t.project_epoch, t.request_id));
        redraw.request();
        let QueuedSceneCommand::Script(mut command) = queued.command else { unreachable!("pending UI preparation stays queued") };
        if !user_settings.screen_effects { crate::display::suppress_transition(&mut command); }
        if script_runtime.is_failed()
            && !matches!(&command, ScriptCommand::Runtime(RuntimeCommand::Navigate { .. })) {
            continue;
        }
        if screen_state.active_root.is_some()
            && screen_state.waiting.is_none()
            && !matches!(&command, ScriptCommand::Runtime(RuntimeCommand::Navigate { .. }))
            && should_clear_stale_screen_before_command(&command)
        {
            clear_screen_ui(&mut commands, &mut screen_state);
        }

        match command {
            ScriptCommand::Runtime(RuntimeCommand::SaveSlot { slot, done }) => {
                if !script_runtime.owns_request(done) { continue; }
                let _ = crate::storage::profile::flush();
                match crate::scene::save_preview::request_story_save(
                    &mut commands, render_assets.canvas.output(), slot, &script_runtime, done,
                ) {
                    Ok(()) => break,
                    Err(error) => {
                        frontend.notice = Some(format!("Failed to save checkpoint: {error}"));
                        fail_runtime(&mut script_runtime, &mut pending_script_commands,
                            "storage.save failed", &error.to_string());
                        return;
                    }
                }
            }
            ScriptCommand::Runtime(RuntimeCommand::DeleteSlot { slot, done }) => {
                if !script_runtime.owns_request(done) { continue; }
                let _ = crate::storage::profile::flush();
                match super::save_preview::queue_delete(&mut commands, slot, Some(done)) {
                    Ok(()) => break,
                    Err(error) => {
                        frontend.notice = Some(format!("Failed to delete checkpoint: {error}"));
                        fail_runtime(&mut script_runtime, &mut pending_script_commands,
                            "storage.delete failed", &error.to_string());
                        return;
                    }
                }
            }
            ScriptCommand::Runtime(RuntimeCommand::LoadSlot { slot, done }) => {
                if !script_runtime.owns_request(done) { continue; }
                let _ = crate::storage::profile::flush();
                script_runtime.synchronize_input_mode(&shared_state.0.input_mode);
                script_runtime.storage_load_pending = Some((slot, done));
                script_runtime.restore_pending = true;
                break;
            }
            ScriptCommand::Stage(StageCommand::Clip(mut clip)) => {
                if let super::clipping::ClipCommand::Picture {
                    id,
                    region: Some(_),
                } = &clip
                    && shared_state
                        .0
                        .pictures
                        .get(id)
                        .is_some_and(|p| p.video.is_some())
                {
                    fail_runtime(&mut script_runtime, &mut pending_script_commands, 
                        "video picture failed",
                        "video picture clipping is not implemented",
                    );
                    return;
                }
                if let super::clipping::ClipCommand::Define { region, .. } = &mut clip {
                    if let Some(name) = &region.mask {
                        let Some(texture) = render_assets
                            .textures
                            .as_ref()
                            .and_then(|catalog| catalog.resolve(name))
                        else {
                            fail_runtime(&mut script_runtime, &mut pending_script_commands, "clip mask missing", &format!("clip mask texture `{name}` is not defined"));
                            return;
                        };
                        if texture.rect.is_some() {
                            fail_runtime(&mut script_runtime, &mut pending_script_commands, "clip mask invalid", &format!("clip mask `{name}` must reference a whole image, not an atlas region"));
                            return;
                        }
                        region.mask = Some(texture.path.clone());
                    }
                }
                if let Err(error) = shared_state.0.clips.apply(clip) {
                    fail_runtime(&mut script_runtime, &mut pending_script_commands, "clip command failed", &error);
                    return;
                }
            }
            ScriptCommand::Stage(StageCommand::SetActorDepth { id, depth }) => {
                if let (Some(table), Some(prov)) =
                    (stage_provenance.as_deref_mut(), cmd_provenance.clone())
                {
                    table.set(
                        crate::stage_inspect::StageInspectTarget::Character { id: id.clone() },
                        prov,
                    );
                }
                shared_state.0.actor_depths.insert(id, depth);
            }
            ScriptCommand::Stage(StageCommand::Spatial(command)) => {
                if let Some(table) = stage_provenance.as_deref_mut() {
                    match &command {
                        crate::stage::runtime::StageRuntimeCommand::Open { .. } => {
                            table.clear_spatial_stage();
                            if let Some(prov) = cmd_provenance.clone() {
                                table.set(
                                    crate::stage_inspect::StageInspectTarget::StageCamera,
                                    prov,
                                );
                            }
                        }
                        crate::stage::runtime::StageRuntimeCommand::Close { .. } => {
                            table.clear_spatial_stage();
                        }
                        crate::stage::runtime::StageRuntimeCommand::Camera { .. } => {
                            if let Some(prov) = cmd_provenance.clone() {
                                table.set(
                                    crate::stage_inspect::StageInspectTarget::StageCamera,
                                    prov,
                                );
                            }
                        }
                        crate::stage::runtime::StageRuntimeCommand::Place { actor, anchor, .. } => {
                            if let Some(prov) = cmd_provenance.clone() {
                                table.set(
                                    crate::stage_inspect::StageInspectTarget::Character {
                                        id: actor.clone(),
                                    },
                                    prov.clone(),
                                );
                                table.set(
                                    crate::stage_inspect::StageInspectTarget::StageAnchor {
                                        id: anchor.clone(),
                                    },
                                    prov,
                                );
                            }
                        }
                        _ => {}
                    }
                }
                if let Err(error) = crate::stage::runtime::StageSnapshot::apply(
                    &mut shared_state.0.spatial_stage,
                    command,
                ) {
                    fail_runtime(&mut script_runtime, &mut pending_script_commands, "stage command failed", &error);
                    return;
                }
            }
            ScriptCommand::Stage(StageCommand::Picture(mut picture)) => {
                if let pictures::PictureCommand::Show {
                    id,
                    path,
                    video: Some(video),
                    ..
                } = &mut picture
                {
                    if shared_state.0.clips.picture_region(id).is_some() {
                        fail_runtime(&mut script_runtime, &mut pending_script_commands, 
                            "video picture failed",
                            "remove the picture clip before showing a video; video clipping is not implemented",
                        );
                        return;
                    }
                    let Some(definition) = render_assets
                        .movies
                        .as_deref()
                        .and_then(|c| c.resolve(path))
                    else {
                        fail_runtime(&mut script_runtime, &mut pending_script_commands, 
                            "video picture failed",
                            &format!("movie `{path}` is not defined"),
                        );
                        return;
                    };
                    *path = definition.path.clone();
                    video.layout = definition.layout;
                }
                let provenance_update = match &picture {
                    pictures::PictureCommand::Clear => Some(None),
                    pictures::PictureCommand::Show { id, .. }
                    | pictures::PictureCommand::Transform { id, .. }
                    | pictures::PictureCommand::Pivot { id, .. } => {
                        let target = if id == "Backgrounds" {
                            crate::stage_inspect::StageInspectTarget::Background
                        } else {
                            crate::stage_inspect::StageInspectTarget::Picture { id: id.clone() }
                        };
                        Some(Some(target))
                    }
                    _ => None,
                };
                let crate::state::SceneSnapshotData { pictures, clips, .. } = &mut *shared_state.0;
                if let Err(error) =
                    pictures::apply_picture_command_with_clips(pictures, clips, picture)
                {
                    fail_runtime(&mut script_runtime, &mut pending_script_commands, "picture command failed", &error);
                    return;
                }
                if let Some(update) = provenance_update
                    && let Some(table) = stage_provenance.as_deref_mut()
                {
                    match update {
                        None => table.clear_pictures_and_background(),
                        Some(target) => {
                            if let Some(prov) = cmd_provenance {
                                table.set(target, prov);
                            }
                        }
                    }
                }
            }
            ScriptCommand::Runtime(RuntimeCommand::InputMode(mut mode)) => {
                mode.clamp_playback();
                dialogue_state.apply_input_mode(&mode);
                script_runtime.acknowledge_input_mode(&mode);
                if !mode.fast_forward && !dialogue_state.fast_forward_held
                    && let Some(pacing) = pacing.as_mut()
                {
                    pacing.stop();
                }
                shared_state.0.input_mode = mode;
            }
            ScriptCommand::Runtime(RuntimeCommand::MarkScene { origin }) => {
                if origin { dialogue_history.seek.origin_armed = true; }
                else { dialogue_history.seek.armed = true; }
            }
            ScriptCommand::Runtime(RuntimeCommand::SceneTitles(titles)) => shared_state.0.scene_titles = titles.into(),
            ScriptCommand::Runtime(RuntimeCommand::Log(message)) => info!("[hks] {message}"),
            ScriptCommand::Stage(StageCommand::SetBackground {
                path,
                fade,
                animation_id,
            }) => {
                if let (Some(table), Some(prov)) =
                    (stage_provenance.as_deref_mut(), cmd_provenance.clone())
                {
                    table.set(crate::stage_inspect::StageInspectTarget::Background, prov);
                }
                let current_background = shared_state
                    .0
                    .background
                    .as_ref()
                    .map(|background| background.path.clone());
                if fade.is_none() && current_background.as_deref() == Some(path.as_str()) {
                    if let Some(animation_id) = animation_id {
                        animations.completed.insert(animation_id);
                    }
                    continue;
                }

                if let Some(effect) = stage.screen_effect.take() {
                    commands.entity(effect).try_despawn();
                }
                if let Some(transition) = stage.transition.take() {
                    commands.entity(transition).try_despawn();
                }
                let image = crate::texture::load_static_image(&asset_server, path.clone());
                let mut sprite = WorldSprite::from_image(image);
                let background = if let Some(duration) = fade {
                    sprite.color = sprite.color.with_alpha(0.0);
                    let render = world_sprite_render_components(
                        &sprite,
                        &mut meshes,
                        &mut world_sprite_materials,
                    );
                    commands
                        .spawn((
                            BackgroundLayer { path: path.clone() },
                            sprite,
                            render,
                            Transform::from_xyz(0.0, 0.0, STAGE_Z_BACKGROUND),
                            VisualTween {
                                from_alpha: Some(0.0),
                                to_alpha: Some(1.0),
                                from_translation: None,
                                to_translation: None,
                                from_scale: None,
                                to_scale: None,
                                timer: Timer::new(duration, TimerMode::Once),
                                animation_id,
                                despawn_on_finish: false,
                            },
                        ))
                        .id()
                } else {
                    let render = world_sprite_render_components(
                        &sprite,
                        &mut meshes,
                        &mut world_sprite_materials,
                    );
                    let entity = commands
                        .spawn((
                            BackgroundLayer { path: path.clone() },
                            sprite,
                            render,
                            Transform::from_xyz(0.0, 0.0, STAGE_Z_BACKGROUND),
                        ))
                        .id();
                    if let Some(animation_id) = animation_id {
                        animations.completed.insert(animation_id);
                    }
                    entity
                };

                if let Some(previous) = stage.background.replace(background) {
                    if let Some(duration) = fade {
                        commands.entity(previous).try_insert(VisualTween {
                            from_alpha: Some(1.0),
                            to_alpha: Some(0.0),
                            from_translation: None,
                            to_translation: None,
                            from_scale: None,
                            to_scale: None,
                            timer: Timer::new(duration, TimerMode::Once),
                            animation_id: None,
                            despawn_on_finish: true,
                        });
                    } else {
                        commands.entity(previous).try_despawn();
                    }
                }

                shared_state.0.background = Some(ImageLayerSnapshot { path });
            }
            ScriptCommand::Dialogue(command) => {
                if matches!(command, DialogueCommand::ClearText)
                    && super::dialogue::cut_page_voice(&user_settings, dialogue_state.auto_enabled) {
                    finish_all_voices(&mut commands, &mut animations, &mut voice_state);
                }
                match &command {
                    DialogueCommand::Say { reading_site, voiced, .. } => {
                        if let Some((section, index)) = reading_site.as_ref() {
                            let previously_read = match crate::storage::profile::reading_progress(section, *index, false) {
                                Ok(read) => read,
                                Err(error) => {
                                    fail_runtime(&mut script_runtime, &mut pending_script_commands, "reading progress failed", &error.to_string());
                                    return;
                                }
                            };
                            shared_state.0.reading = Some(crate::state::ReadingPage { previously_read, voiced: *voiced });
                            shared_state.0.reading_identity = Some((section.clone(), *index));
                            let mode = &mut shared_state.0.input_mode;
                            if previously_read && user_settings.reading.auto_skip_read && !mode.fast_forward && !dialogue_state.fast_forward_held
                                && dialogue_history.seek.forward.is_none() && mode.enabled && mode.permissions.fast_forward {
                                dialogue_state.select_fast_forward(mode, true);
                                script_runtime.synchronize_input_mode(mode);
                            } else if !previously_read && !user_settings.reading.skip_unread {
                                mode.fast_forward = false;
                                dialogue_state.apply_input_mode(mode);
                                script_runtime.synchronize_input_mode(mode);
                                if !user_settings.reading.force_skip_unread { dialogue_state.fast_forward_held = false; }
                                if !dialogue_state.fast_forward_held && let Some(pacing) = pacing.as_mut() {
                                    pacing.stop();
                                }
                            }
                        } else {
                            shared_state.0.reading = Some(crate::state::ReadingPage { previously_read: false, voiced: *voiced });
                            shared_state.0.reading_identity = None;
                        }
                    }
                    DialogueCommand::Continue { reading_site, .. } => {
                        if let Some((section, index)) = reading_site.as_ref() {
                            let previously_read = match crate::storage::profile::reading_progress(section, *index, false) {
                                Ok(read) => read,
                                Err(error) => {
                                    fail_runtime(&mut script_runtime, &mut pending_script_commands, "reading progress failed", &error.to_string());
                                    return;
                                }
                            };
                            let voiced = shared_state.0.reading.is_some_and(|p| p.voiced);
                            shared_state.0.reading = Some(crate::state::ReadingPage { previously_read, voiced });
                            shared_state.0.reading_identity = Some((section.clone(), *index));
                        }
                    }
                    _ => {}
                }
                dispatch_dialogue_command(
                command,
                &mut commands,
                &mut dialogue_state,
                &mut dialogue_history,
                &mut shared_state,
                &mut animations,
                &mut dialogue_root,
                &mut speaker_text,
                &mut line_text,
                &line_text_entity,
                &ui_fonts,
                &ui_style,
                );
            }
            ScriptCommand::Camera(CameraCommand::Shake {
                amplitude,
                interval,
                duration,
                animation_id,
                instance,
                reconnect,
            }) => {
                camera_shake.set_finite(&mut shared_state.0.camera.shake, amplitude, interval,
                    duration, queued.sequence, instance, reconnect, animation_id, &mut animations);
            }
            ScriptCommand::Camera(CameraCommand::SetPersistentShake(spec)) => {
                camera_shake.set_persistent(&mut shared_state.0.camera.shake, spec, queued.sequence, &mut animations);
            }
            ScriptCommand::Camera(CameraCommand::PostProcess { scope, parameters }) => {
                *shared_state.0.post_process.layer_mut(scope) = parameters;
            }
            ScriptCommand::Camera(CameraCommand::LayerShader { scope, effect }) => {
                *shared_state.0.layer_shaders.layer_mut(scope) = effect;
            }
            ScriptCommand::Camera(CameraCommand::Set {
                blur_intensity,
                zoom,
                zoom_view_space,
                offset,
                anchor,
                rotation,
                projection,
                scope,
                duration,
                ease,
                animation_id,
            }) => {
                start_camera_tween(
                    &mut camera_state,
                    &mut camera_tweens,
                    blur_intensity,
                    zoom,
                    zoom_view_space,
                    anchor
                        .map(|point| {
                            crate::render::camera::resolve_camera_anchor(
                                point,
                                render_assets.canvas.size.as_vec2(),
                            )
                        })
                        .or(offset),
                    rotation,
                    projection,
                    scope,
                    duration,
                    ease,
                    animation_id,
                    &mut animations,
                );
                shared_state.0.camera.views = camera_state.clone();
                shared_state.0.camera.timelines = camera_tweens.clone();
            }
            ScriptCommand::Settings(command) => {
                match &command {
                    SettingsCommand::Preference(change) => {
                        if let Err(error) = user_settings.apply(change) {
                            warn!("invalid preference: {error}");
                        } else if let Err(error) = write_user_settings(&user_settings) {
                            warn!("failed to write preferences: {error}");
                        }
                        continue;
                    }
                    _ => {}
                }
                let name = match &command {
                    SettingsCommand::Adjust { name, .. } | SettingsCommand::Set { name, .. } => {
                        name
                    }
                    _ => unreachable!("non-volume settings handled above"),
                };
                let volume = match name.as_str() {
                    "bgmVolume" => &mut user_settings.bgm_volume,
                    "voiceVolume" => &mut user_settings.voice_volume,
                    "sfxVolume" => &mut user_settings.sfx_volume,
                    _ => {
                        warn!("unsupported user setting `{name}`");
                        continue;
                    }
                };
                *volume = match command {
                    SettingsCommand::Adjust { delta, .. } => adjusted_volume(*volume, delta),
                    SettingsCommand::Set { value, .. } => value.clamp(0.0, 1.0),
                    _ => unreachable!("non-volume settings handled above"),
                };
                if let Err(error) = write_user_settings(user_settings.as_ref()) {
                    warn!("failed to write user settings: {error}");
                }
            }
            ScriptCommand::Ui(command) => dispatch_ui_command(
                command,
                &mut commands,
                &asset_server,
                &images,
                render_assets.uploaded_images.as_deref(),
                &ui_fonts,
                &ui_style,
                &mut screen_state,
                &mut overlay_state,
                render_assets.canvas.output(),
                &mut render_assets.preview,
                render_assets.preview_cache.as_deref_mut(),
                &mut shared_state,
            ),
            ScriptCommand::Character(CharacterCommand::StartJitter { actor_id, spec }) => {
                use crate::script::actor_motion::{ActorMotion, JitterState};
                if actor_motion::has_owner(&stage, &actor_id) {
                    let seed = JitterState::owner_seed(b'A', &actor_id);
                    let motion = shared_state.0.actor_motions.entry(actor_id)
                        .or_insert_with(ActorMotion::stationary);
                    JitterState::install(&mut motion.jitter, spec, seed);
                }
            }
            ScriptCommand::Character(CharacterCommand::StopMotion { actor_id }) => {
                if let Some(motion) = shared_state.0.actor_motions.get_mut(&actor_id) {
                    motion.stop();
                    complete_missing_animation(&mut animations, motion.animation_id.take());
                }
                if let Some(clip_motion) = shared_state.0.actor_clip_motions.get_mut(&actor_id) {
                    clip_motion.stop();
                    complete_missing_animation(&mut animations, clip_motion.animation_id.take());
                }
                stop_actor_clip_motion(&mut commands, actor_id);
            }
            ScriptCommand::Character(CharacterCommand::ClipMotion {
                actor_id,
                character_name,
                revision,
                motion,
                kind,
                duration,
                easing,
                animation_id,
            }) => {
                dispatch_clip_motion(
                    &mut commands,
                    &mut shared_state,
                    &mut animations,
                    actor_id,
                    character_name,
                    revision,
                    motion,
                    kind,
                    duration,
                    easing,
                    animation_id,
                );
            }
            ScriptCommand::Character(CharacterCommand::Motion {
                actor_id,
                revision,
                transition,
                animation_id,
            }) => {
                if let (Some(table), Some(prov)) =
                    (stage_provenance.as_deref_mut(), cmd_provenance.clone())
                {
                    table.set(
                        crate::stage_inspect::StageInspectTarget::Character {
                            id: actor_id.clone(),
                        },
                        prov,
                    );
                }
                let hidden = !actor_motion::has_owner(&stage, &actor_id);
                actor_motion::start(
                    &mut shared_state.0.actor_motions,
                    &mut animations,
                    actor_id.clone(),
                    revision,
                    transition,
                    animation_id,
                );
                if hidden && let Some(motion) = shared_state.0.actor_motions.get_mut(&actor_id) {
                    actor_motion::finish(motion, &mut animations);
                }
            }
            ScriptCommand::Character(CharacterCommand::Hide { actor_id, duration, easing }) => {
                let selected = |id: &str| actor_id.as_deref().is_none_or(|actor| actor == id);
                shared_state.0.actor_exits.retain(|id, _| !selected(id));
                hide_character_entities(
                    &mut commands, &mut stage, &mut pending_characters, &mut animations,
                    actor_id.as_deref(), duration, easing,
                );
                // Timed exits keep their live tracks. Instant and already absent
                // actors have no remaining visible frames to animate.
                let hidden = |id: &str| selected(id) && !stage.character_exiting.contains(id);
                for (id, tint) in &mut shared_state.0.actor_tints {
                    if hidden(id) {
                        tint.advance(tint.animation.duration());
                        complete_missing_animation(&mut animations, tint.animation_id.take());
                    }
                }
                for (id, grade) in &mut shared_state.0.actor_color_grades {
                    if hidden(id) {
                        grade.advance(grade.animation.duration());
                        complete_missing_animation(&mut animations, grade.animation_id.take());
                    }
                }
                for (id, blur) in &mut shared_state.0.actor_blurs {
                    if hidden(id) {
                        blur.advance(blur.animation.duration());
                        complete_missing_animation(&mut animations, blur.animation_id.take());
                    }
                }
                for (id, motion) in &mut shared_state.0.actor_motions {
                    if hidden(id) {
                        actor_motion::finish(motion, &mut animations);
                    }
                }
                for (id, clip_motion) in &mut shared_state.0.actor_clip_motions {
                    if hidden(id) {
                        clip_motion.stop();
                        complete_missing_animation(&mut animations, clip_motion.animation_id.take());
                    }
                }
            }
            ScriptCommand::Character(CharacterCommand::Tint {
                actor_id,
                color,
                animation,
                animation_id,
            }) => {
                if let Some(tint) = shared_state.0.actor_tints.get_mut(&actor_id)
                    && tint.animation_id.is_none()
                    && tint.target == color && tint.animation == animation
                    && animation_id.is_some()
                {
                    tint.animation_id = animation_id;
                    if tint.elapsed >= animation.duration() {
                        complete_missing_animation(&mut animations, tint.animation_id.take());
                    }
                    continue;
                }
                let previous = shared_state.0.actor_tints.remove(&actor_id);
                if let Some(previous) = &previous {
                    complete_missing_animation(&mut animations, previous.animation_id);
                }
                let mut tint = crate::script::actor_tint::ActorTint::new(
                    previous.map_or([1.0; 4], |tint| tint.color),
                    color,
                    animation,
                    animation_id,
                );
                if animation.duration() <= 0.0 {
                    tint.advance(0.0);
                    complete_missing_animation(&mut animations, tint.animation_id.take());
                }
                shared_state.0.actor_tints.insert(actor_id, tint);
            }
            ScriptCommand::Character(CharacterCommand::ColorGrade {
                actor_id,
                grade,
                animation,
                animation_id,
            }) => {
                if let Some(existing) = shared_state.0.actor_color_grades.get_mut(&actor_id)
                    && existing.animation_id.is_none()
                    && existing.target == grade
                    && existing.animation == animation
                    && animation_id.is_some()
                {
                    existing.animation_id = animation_id;
                    if existing.elapsed >= animation.duration() {
                        complete_missing_animation(&mut animations, existing.animation_id.take());
                    }
                    continue;
                }
                let previous = shared_state.0.actor_color_grades.remove(&actor_id);
                if let Some(previous) = &previous {
                    complete_missing_animation(&mut animations, previous.animation_id);
                }
                let mut color_grade = crate::script::actor_color_grade::ActorColorGrade::new(
                    previous.map_or_else(Default::default, |existing| existing.grade),
                    grade,
                    animation,
                    animation_id,
                );
                if animation.duration() <= 0.0 {
                    color_grade.advance(0.0);
                    complete_missing_animation(&mut animations, color_grade.animation_id.take());
                }
                shared_state.0.actor_color_grades.insert(actor_id, color_grade);
            }
            ScriptCommand::Character(CharacterCommand::Blur {
                actor_id,
                radius,
                animation,
                animation_id,
            }) => {
                if let Some(blur) = shared_state.0.actor_blurs.get_mut(&actor_id)
                    && blur.animation_id.is_none()
                    && blur.target == radius && blur.animation == animation
                    && animation_id.is_some()
                {
                    blur.animation_id = animation_id;
                    if blur.elapsed >= animation.duration() {
                        complete_missing_animation(&mut animations, blur.animation_id.take());
                    }
                    continue;
                }
                let previous = shared_state.0.actor_blurs.remove(&actor_id);
                if let Some(previous) = &previous {
                    complete_missing_animation(&mut animations, previous.animation_id);
                }
                let mut blur = crate::script::actor_blur::ActorBlur::new(
                    previous.map_or(0.0, |blur| blur.radius),
                    radius,
                    animation,
                    animation_id,
                );
                if animation.duration() <= 0.0 {
                    blur.advance(0.0);
                    complete_missing_animation(&mut animations, blur.animation_id.take());
                }
                shared_state.0.actor_blurs.insert(actor_id, blur);
            }
            ScriptCommand::Character(CharacterCommand::Show {
                rotation,
                placement_animation,
                actor_id,
                character_name,
                expressions,
                position,
                scale,
                focused,
                dissolve,
                fade,
                animation_id,
                placement_animation_id,
            }) => {
                let Some(character) = characters.characters.get(&character_name) else {
                    fail_runtime(&mut script_runtime, &mut pending_script_commands, "character missing", &format!("character `{character_name}` not found in catalog"));
                    return;
                };
                if let (Some(table), Some(prov)) =
                    (stage_provenance.as_deref_mut(), cmd_provenance.clone())
                {
                    table.set(
                        crate::stage_inspect::StageInspectTarget::Character {
                            id: actor_id.clone(),
                        },
                        prov,
                    );
                }
                if character.kind != crate::character::CharacterKind::Layered2d {
                    if character.kind == crate::character::CharacterKind::Gltf
                        && let Err(message) = character.resolve_gltf_poses(&expressions)
                    {
                        fail_runtime(
                            &mut script_runtime,
                            &mut pending_script_commands,
                            "character expression invalid",
                            &message,
                        );
                        return;
                    }
                    if let Some(request) = animation_id.map(crate::script::story::AnimationId::request) {
                        let actor = actor_id.clone();
                        commands.queue(move |world: &mut World| {
                            world.resource_mut::<super::effect_wait::SceneEffectOwners>().1.insert(actor, request);
                        });
                    }
                    shared_state.0.actor_exits.remove(&actor_id);
                    let reveal_from_exit = stage.character_exiting.remove(&actor_id);
                    stage.character_positions.insert(actor_id.clone(), position);
                    stage.character_rotations.insert(actor_id.clone(), rotation);
                    stage
                        .character_catalog_names
                        .insert(actor_id.clone(), character_name);
                    show_multi_mode_character(
                        &mut commands,
                        &mut stage,
                        character.clone(),
                        actor_id,
                        expressions,
                        position,
                        scale,
                        rotation,
                        focused,
                        fade,
                        animation_id,
                        placement_animation,
                        placement_animation_id,
                        dissolve.map(|(path, softness)| {
                            (path, softness, render_assets.canvas.render_size().as_vec2())
                        }),
                        reveal_from_exit,
                        false,
                    );
                    continue;
                }
                let parts = match character.parts_for_expressions(&expressions) {
                    Ok(parts) => parts,
                    Err(message) => {
                        fail_runtime(&mut script_runtime, &mut pending_script_commands, "character expression invalid", &message);
                        return;
                    }
                };

                if let Some(request) = animation_id.map(crate::script::story::AnimationId::request) {
                    let actor = actor_id.clone();
                    commands.queue(move |world: &mut World| {
                        world.resource_mut::<super::effect_wait::SceneEffectOwners>().1.insert(actor, request);
                    });
                }
                shared_state.0.actor_exits.remove(&actor_id);
                let reveal_from_exit = stage.character_exiting.remove(&actor_id);
                let was_active = stage.character_active_parts.contains_key(&actor_id);
                stage.character_positions.insert(actor_id.clone(), position);
                stage.character_rotations.insert(actor_id.clone(), rotation);
                stage
                    .character_catalog_names
                    .insert(actor_id.clone(), character_name);
                let actor_for_default = actor_id.clone();
                queue_character_show(
                    &mut commands,
                    &asset_server,
                    &mut meshes,
                    &mut alpha_mask_materials,
                    &mut multiply_materials,
                    &mut stage,
                    &mut pending_characters,
                    &mut animations,
                    actor_id,
                    parts,
                    position,
                    scale,
                    focused,
                    fade,
                    animation_id,
                    placement_animation,
                    placement_animation_id,
                    dissolve.map(|(path, softness)| {
                        (path, softness, render_assets.canvas.render_size().as_vec2())
                    }),
                    reveal_from_exit,
                );
                if !was_active && character.default_motion.is_some() {
                    show_multi_mode_character(
                        &mut commands,
                        &mut stage,
                        character.clone(),
                        actor_for_default,
                        Vec::new(),
                        position,
                        scale,
                        rotation,
                        focused,
                        fade,
                        None,
                        None,
                        None,
                        None,
                        reveal_from_exit,
                        false,
                    );
                }
            }
            ScriptCommand::Stage(StageCommand::WaitPictureReady { id, done }) => {
                let Some(picture) = shared_state.0.pictures.get(&id) else {
                    fail_runtime(&mut script_runtime, &mut pending_script_commands,
                        "picture readiness failed", &format!("picture `{id}` does not exist"));
                    return;
                };
                let clip_mask = shared_state.0.clips.picture_mask(&id);
                super::picture_ready::observe(&mut commands, &asset_server, id, picture, clip_mask, done);
            }
            ScriptCommand::Stage(StageCommand::Composition { transition, done }) => {
                let Some(done) = done else {
                    fail_runtime(&mut script_runtime, &mut pending_script_commands,
                        "stage composition failed", "missing operation request");
                    return;
                };
                if !script_runtime.owns_request(done) { continue; }
                let superseded = match script_runtime.composition.start(transition, done, &asset_server) {
                    Ok(previous) => previous,
                    Err(error) => {
                        fail_runtime(&mut script_runtime, &mut pending_script_commands,
                            "stage composition failed", error);
                        return;
                    }
                };
                if let Some(previous) = superseded
                    && let Err(error) = script_runtime.supersede_effect_request(previous) {
                    fail_runtime(&mut script_runtime, &mut pending_script_commands,
                        "composition reveal replacement failed", &error.to_string());
                    return;
                }
            }
            ScriptCommand::Stage(StageCommand::SetCurtain {
                color,
                opacity,
                fade,
                mask,
                softness,
            }) => {
                if let Some(overlay) = stage.overlay {
                    let mask = mask.map(|path| crate::render::world_sprite::DissolveMask {
                        image: asset_server
                            .load_builder()
                            .with_settings(|settings: &mut bevy::image::ImageLoaderSettings| {
                                settings.is_srgb = false;
                                settings.asset_usage = bevy::asset::RenderAssetUsages::RENDER_WORLD;
                            })
                            .load(path.clone()),
                        path,
                        softness,
                        canvas_size: Vec2::ONE,
                        reversed: false,
                    });
                    commands
                        .entity(overlay)
                        .remove::<(VisualTween, super::curtain::CurtainFailed)>()
                        .try_insert(super::curtain::PendingCurtain {
                            color,
                            opacity,
                            duration: fade,
                            mask,
                        });
                }
            }
            ScriptCommand::Stage(StageCommand::AwaitCurtain { done }) => {
                commands.queue(move |world: &mut World| {
                    world.resource_mut::<super::effect_wait::SceneEffectOwners>().0.insert("curtain".into(), done);
                    world.spawn(super::curtain::CurtainWait(done));
                });
            }
            ScriptCommand::Animation(AnimationCommand::Complete { done }) => {
                commands.write_message(ScriptResponseMessage { request: done, response: ScriptResponse::Continue });
            }
            ScriptCommand::Animation(AnimationCommand::CancelEffect { request, effect }) => {
                commands.queue(move |world: &mut World| cancellation::cancel(world, request, effect));
            }
            ScriptCommand::Animation(AnimationCommand::Delay {
                duration,
                done,
                interruptible,
                unscaled,
            }) => {
                waits.items.push(super::animation_runtime::PendingWait {
                    timer: Timer::new(duration, TimerMode::Once),
                    animation_id: None,
                    interruptible,
                    unscaled,
                    done,
                });
            }
            ScriptCommand::Animation(AnimationCommand::Scene { effect, done }) => {
                commands.queue(move |world: &mut World| {
                    use super::effect_wait::{SceneEffect, SceneEffectOwners, SceneEffectWait};
                    use super::pictures::PictureCommand as P;
                    let key = effect.key();
                    let mut motion_key = None;
                    let mut owners = world.resource_mut::<SceneEffectOwners>();
                    owners.0.insert(key.clone(), done);
                    match &effect {
                        SceneEffect::HideCharacter(actor) => { owners.1.insert(actor.clone().unwrap_or_default(), done); }
                        SceneEffect::Picture(P::Show { id, .. }) => {
                            owners.2.remove(id);
                            let motion = format!("picture-motion:{id}");
                            owners.0.insert(motion.clone(), done);
                            owners.0.insert(format!("picture-tint:{id}"), done);
                            owners.0.insert(format!("picture-blur:{id}"), done);
                            motion_key = Some(motion);
                        }
                        SceneEffect::Picture(P::Exit { id, .. }) => { owners.2.insert(id.clone(), done); }
                        SceneEffect::Picture(P::Hide { id, .. }) => { owners.2.remove(id); }
                        SceneEffect::Picture(P::Clear) => owners.2.clear(),
                        _ => (),
                    }
                    world.spawn(SceneEffectWait { key, motion_key, effect, done, click_applied: false });
                });
            }
            ScriptCommand::Animation(AnimationCommand::Wait { ids, done }) => {
                if ids.iter().all(|id| animations.completed.contains(id)) {
                    commands.write_message(ScriptResponseMessage {
                        request: done,
                        response: ScriptResponse::Continue,
                    });
                } else {
                    animations.waits.push(PendingAnimationWait { ids, done });
                }
            }
            ScriptCommand::Audio(command) => {
                if matches!(command, AudioCommand::StopVoice | AudioCommand::PlayVoice { .. }) {
                    dialogue_state.speech.stop();
                }
                let hold = pacing.as_deref().is_some_and(|p| p.text_only);
                let Some(command) = audio_commands::defer_skipped_music(command, hold, &mut stage, &mut shared_state, &mut animations)
                    else { continue };
                dispatch_audio_command(command, &mut commands, &asset_server, &user_settings,
                    &mut stage, &mut shared_state, &mut animations, &mut voice_state);
            }
            ScriptCommand::Video(command) => {
                dispatch_video_command(command, &mut commands)
            }
            ScriptCommand::Runtime(RuntimeCommand::Exit) => {
                crate::runtime_control::request_exit(
                    &exit_policy,
                    exit_drain.as_deref_mut(),
                    &mut exit_requests,
                    &mut app_exit,
                );
                if exit_drain.as_ref().is_some_and(|exit| exit.is_pending()) {
                    redraw.request();
                    pending_script_commands.clear();
                    return;
                }
            }
            ScriptCommand::Runtime(RuntimeCommand::Navigate {
                request: navigation,
                program,
            }) => {
                let _ = crate::storage::profile::flush();
                let host_restart = program.is_some();
                let target = crate::script::navigation::resolve_navigation_path(
                    &vfs.0,
                    navigation
                        .origin
                        .as_deref()
                        .or(script_runtime.current_script.as_deref()),
                    &navigation.path,
                );
                if navigation.kind == NavigationKind::Call {
                    let entered = script_runtime.story_mut().ok_or_else(|| "no running story".to_string())
                        .and_then(|story| story.enter_call(&target).map_err(|error| error.to_string()));
                    if let Err(error) = entered {
                        reject_navigation(&mut script_runtime);
                        frontend.notice = Some(format!("Navigation failed: {error}."));
                        continue;
                    }
                    if let Some(journal) = script_runtime.replay.as_mut()
                        && let Some(point) = journal.destination.clone() {
                        match hiraku_script::hson::to_string(&navigation) {
                            Ok(request) => journal.input(crate::script::replay::InputKind::Navigation,
                                point, StoredValue::String(request)),
                            Err(_) => journal.complete = false,
                        }
                    }
                    let called_script = script_runtime
                        .story()
                        .and_then(StoryRuntime::current_script)
                        .map(str::to_owned)
                        .unwrap_or(target);
                    script_runtime.current_script = Some(called_script);
                    frontend.runtime_started = true;
                    frontend.notice = None;
                    continue;
                }
                let prepared = prepared_story.unwrap_or_else(|| {
                    let program = program.expect("host restart carries a program");
                    StoryRuntime::prepare_navigation(*program, script_runtime.story(), &navigation, &user_settings)
                        .map_err(|error| error.to_string())
                });
                let mut next_story = match prepared {
                    Ok(story) => story,
                    Err(error) => {
                        if let Some(ticket) = host_nav_ticket {
                            pending_script_commands
                                .record_host_navigation_failed(ticket, error.clone());
                        }
                        if host_restart {
                            host_control.restart = crate::runtime_control::RestartState::Failed;
                            host_control.last_error = Some(error.clone());
                            if host_control.diagnostics.is_empty() {
                                host_control.diagnostics.push(
                                    crate::runtime_control::RuntimeDiagnostic {
                                        path: target.clone(),
                                        span: None,
                                        line: None,
                                        column: None,
                                        message: error.clone(),
                                    },
                                );
                            }
                        }
                        crate::script::emit_script_diagnostic(
                            &format!("failed to navigate to HKS script `{target}`:"),
                            &error,
                        );
                        reject_navigation(&mut script_runtime);
                        let retry = if script_runtime.story().is_some_and(StoryRuntime::navigation_pending) {
                            " Advance to retry."
                        } else {
                            ""
                        };
                        frontend.notice = Some(format!("Navigation failed: {error}.{retry}"));
                        continue;
                    }
                };
                next_story.set_canvas_size(render_assets.canvas.size.as_vec2().to_array());

                if !host_restart
                    && let Some(journal) = script_runtime.replay.as_mut()
                    && let Some(point) = journal.destination.clone()
                {
                    match hiraku_script::hson::to_string(&navigation) {
                        Ok(request) => journal.input(
                            crate::script::replay::InputKind::Navigation,
                            point,
                            StoredValue::String(request),
                        ),
                        Err(_) => journal.complete = false,
                    }
                }

                if (host_restart || navigation.reset == NavigationReset::Session)
                    && let Some(previous) = script_runtime.retained_story() {
                    next_story.inherit_reset_identities(previous);
                }

                if navigation.kind == NavigationKind::Goto {
                    dialogue_state.speech.stop();
                    clear_choice_ui(&mut commands, &choice_ui_roots);
                    clear_screen_ui(&mut commands, &mut screen_state);
                    choice_state.options.clear();
                    choice_state.waiting.take();
                    dialogue_state.waiting.take();
                    screen_state.waiting.take();
                    waits.items.clear();
                    animations.waits.clear();
                    pending_script_commands.clear();
                    if !host_restart && navigation.reset != NavigationReset::Session
                        && let Some(previous) = script_runtime.story_mut() {
                        for (request, effect) in next_story.adopt_session(previous, navigation.reset == NavigationReset::Presentation) {
                            commands.queue(move |world: &mut World| cancellation::cancel(world, request, effect));
                        }
                    }
                    if let Err(error) = script_runtime.cancel_pending_requests() {
                        if let Some(ticket) = host_nav_ticket {
                            pending_script_commands
                                .record_host_navigation_failed(ticket, error.clone());
                        }
                        if host_restart {
                            host_control.restart = crate::runtime_control::RestartState::Failed;
                            host_control.last_error = Some(error.clone());
                        }
                        fail_runtime(&mut script_runtime, &mut pending_script_commands, "navigation cancellation failed", &error);
                        return;
                    }
                }

                if navigation.reset != NavigationReset::None {
                    if let Some(table) = stage_provenance.as_deref_mut() {
                        table.clear();
                    }
                    if let Some(ovr) = stage_overrides.as_deref_mut() {
                        ovr.clear_all();
                    }
                    script_runtime.composition = crate::scene::composition::CompositionState::Idle;
                    finish_all_voices(&mut commands, &mut animations, &mut voice_state);
                    clear_overlay_ui(&mut commands, &mut overlay_state);
                    script_runtime.mounted_ui_overlays.clear();
                    pending_characters.items.clear();
                    animations.completed.clear();
                    camera_tweens.views.clear();
                    *camera_shake = CameraShakeState::default();
                    *camera_state = CameraState::default();
                    let empty_scene = SceneSnapshot::default();
                    shared_state.0 = empty_scene.clone();
                    restore_scene_snapshot(
                        &mut commands,
                        &asset_server,
                        &mut stage,
                        &mut dialogue_state,
                        &mut choice_state,
                        &mut dialogue_root,
                        &mut speaker_text,
                        &mut line_text,
                        &user_settings,
                        empty_scene,
                    );
                    if navigation.reset == NavigationReset::Session {
                        dialogue_history.restore(Vec::new());
                    }
                    if host_restart {
                        // Full project restart/switch re-executes startup; direct PlayScript
                        // into a scene preserves project UI registrations (dialogue/choice).
                        if target == frontend.startup_script {
                            script_runtime.ui_registry.clear();
                        }
                        video_player.stop_all();
                        *movie_waits = PendingMovieWaits::default();
                    }
                }

                script_runtime.start_story(next_story);
                // Drain and apply scope-restoration effects produced by `adopt_session`
                // before freezing the entry baseline (StoryNativeHostSnapshot does not
                // serialize pending host commands).
                for effect in script_runtime.take_scope_restorations() {
                    match effect {
                        crate::script::capabilities::StoryEffect::InputMode(mut mode) => {
                            if navigation.reset == NavigationReset::None {
                                mode.clamp_playback();
                                dialogue_state.apply_input_mode(&mode);
                                script_runtime.acknowledge_input_mode(&mode);
                                if !mode.fast_forward && !dialogue_state.fast_forward_held
                                    && let Some(pacing) = pacing.as_mut()
                                {
                                    pacing.stop();
                                }
                                shared_state.0.input_mode = mode;
                            }
                        }
                        crate::script::capabilities::StoryEffect::SetUiRole { role, component } => {
                            if !(host_restart && target == frontend.startup_script) {
                                script_runtime.apply_role_update(role, component);
                            }
                        }
                        _ => unreachable!("scope restoration contains only policy or binding changes"),
                    }
                }
                if navigation.reset == NavigationReset::None {
                    script_runtime.synchronize_input_mode(&shared_state.0.input_mode);
                } else {
                    script_runtime.initialize_input_mode(&shared_state.0.input_mode);
                }
                let entry_script = script_runtime
                    .story()
                    .and_then(StoryRuntime::entry_path)
                    .map(str::to_owned)
                    .unwrap_or_else(|| target.clone());
                if host_restart || navigation.reset == NavigationReset::Session {
                    script_runtime.replay = Some(crate::script::replay::ReplayJournal::recording(
                        entry_script.clone(),
                    ));
                    script_runtime.replay_dialogue.clear();
                }
                if host_restart {
                    dependencies.loading = false;
                    dependencies.error = None;
                    host_control.restart = crate::runtime_control::RestartState::Restarted;
                }
                script_runtime.current_script = Some(entry_script.clone());
                script_runtime.schedule_entry_capture(entry_script);
                if let Some(ticket) = host_nav_ticket {
                    pending_script_commands.record_host_navigation_installed(ticket);
                }
                redraw.request();
                frontend.runtime_started = true;
                frontend.notice = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_preparation_failure_preserves_source_and_retries_without_side_effects() {
        use crate::script::{story::StoryRuntimeEvent, capabilities::StoryEffect};
        use hiraku_script::Value;
        let root = std::env::temp_dir().join(format!(
            "hiraku-navigation-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).expect("clock").as_nanos(),
        ));
        std::fs::create_dir_all(&root).expect("fixture directory");
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let settings = UserSettings::default();
        for reset in ["none", "presentation", "session"] {
            let jump = format!(
                "story.goto(@target, .{{ reset: .{reset}, preload: false }})"
            );
            for body in [
                format!("attempts += 1\n{jump}"),
                format!("fn route() -> Never {{ {jump} }}\nchoice {{ option(\"Go\") {{ attempts += 1\nroute() }} }}"),
                format!("let task = seq {{ attempts += 1\n{jump} }}\ntask.await()"),
            ] {
                let vfs = VfsResource(crate::vfs::HdpVfs::new(root.clone()).into());
                let code = crate::script::story::compile_story_fixture(
                    "source.hks",
                    &format!("global var attempts: Int = 0\n{body}"),
                    &[("target.hks", "")],
                ).expect("source compiles");
                let mut story = StoryRuntime::new(code).expect("source runtime");
                let navigation = loop {
                    match story.step().expect("source event") {
                        Some(StoryRuntimeEvent::Choice { .. }) => {
                            story.resume(Value::Int(0)).expect("select branch");
                        }
                        Some(StoryRuntimeEvent::Effect(StoryEffect::Navigate(request))) => break request,
                        other => panic!("unexpected source event: {other:?}"),
                    }
                };
                let mut runtime = ScriptRuntimeState::default();
                runtime.current_script = Some("source.hks".into());
                runtime.start_story(story);
                runtime.ui_registry.insert("dialogue".into(), "dialogue.hks".into());
                // Missing/invalid scripts and declared libraries all fail before mutation.
                for invalid_source in [None, Some("let broken ="), Some("module destination\nglobal let value = 1")] {
                    if let Some(source) = invalid_source {
                        std::fs::write(root.join("target.hks"), source).expect("invalid target");
                    } else if root.join("target.hks").exists() {
                        std::fs::remove_file(root.join("target.hks")).expect("remove target");
                    }
                    let before = runtime.story().unwrap().snapshot().expect("source snapshot");
                    let result = load_navigation_program(&vfs.0, "target.hks").and_then(|program|
                        prepare_navigation_story(&runtime, &navigation, program, &settings));
                    assert!(result.is_err(), "invalid destination must fail preparation");
                    assert_eq!(runtime.story().unwrap().snapshot().unwrap(), before);
                    reject_navigation(&mut runtime);
                    assert_eq!(runtime.current_script.as_deref(), Some("source.hks"));
                    assert!(!runtime.is_failed());
                    assert!(runtime.story().unwrap().call_paths().is_empty());
                    assert_eq!(runtime.ui_registry["dialogue"], "dialogue.hks");
                    let story = runtime.story_mut().unwrap();
                    assert_eq!(story.export_global("source.attempts").expect("export attempts"), Some(Value::Int(1)));
                    assert_eq!(story.step().expect("suspended source"), None);
                    assert!(story.retry_navigation());
                    assert_eq!(
                        story.step().expect("explicit retry"),
                        Some(StoryRuntimeEvent::Effect(StoryEffect::Navigate(navigation.clone()))),
                    );
                    assert!(!story.retry_navigation(), "one request per explicit retry");
                }
                std::fs::write(root.join("target.hks"), "log(\"arrived\")").expect("repair target");
                let mut next = load_navigation_program(&vfs.0, "target.hks").and_then(|program|
                    prepare_navigation_story(&runtime, &navigation, program, &settings))
                    .expect("repaired target prepares");
                assert_eq!(runtime.story().unwrap().export_global("source.attempts").expect("export attempts"), Some(Value::Int(1)));
                assert_eq!(next.export_global("source.attempts").expect("export attempts").is_some(), reset != "session");
                assert!(matches!(
                    next.step().expect("prepared target runs"),
                    Some(StoryRuntimeEvent::Effect(StoryEffect::Log(message))) if message == "arrived"
                ));
            }
        }
    }

    #[test]
    fn failed_call_continues_and_committed_call_retains_a_resumable_caller() {
        use crate::script::{story::StoryRuntimeEvent, capabilities::StoryEffect};
        let code = crate::script::story::compile_story_fixture(
            "source.hks", "story.call(@missing)\nlog(\"continued\")",
            &[("missing.hks", "")],
        ).expect("call compiles");
        for committed in [false, true] {
            let mut story = StoryRuntime::new(code.clone()).expect("caller");
            let Some(StoryRuntimeEvent::Effect(StoryEffect::Navigate(request))) =
                story.step().expect("call event")
            else {
                panic!("expected call navigation");
            };
            assert_eq!(story.step().expect("await preparation"), None);
            if committed {
                story.navigation_committed();
            } else {
                let mut runtime = ScriptRuntimeState::default();
                runtime.start_story(story);
                let vfs = VfsResource(crate::vfs::HdpVfs::new(
                    std::env::temp_dir().join(format!(
                        "hiraku-missing-navigation-{}-{}",
                        std::process::id(),
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH).expect("clock").as_nanos(),
                    )),
                ).into());
                assert!(load_navigation_program(&vfs.0, "missing.hks").and_then(|program|
                    prepare_navigation_story(&runtime, &request, program, &UserSettings::default())).is_err());
                reject_navigation(&mut runtime);
                story = runtime.take_story().expect("failed call preserves caller");
            }
            assert!(!story.navigation_pending());
            assert!(matches!(
                story.step().expect("caller continues"),
                Some(StoryRuntimeEvent::Effect(StoryEffect::Log(message))) if message == "continued"
            ));
        }
    }

    #[test]
    fn command_sequences_remain_monotonic_across_queue_clears() {
        let mut commands = PendingScriptCommands::default();

        assert_eq!(
            commands.enqueue(ScriptCommand::Runtime(RuntimeCommand::Log("first".into()))),
            0
        );
        assert_eq!(
            commands.enqueue(ScriptCommand::Runtime(RuntimeCommand::Log("second".into()))),
            1
        );
        let first = commands
            .dispatch_next()
            .expect("the first queued command must be available");
        assert_eq!(first.sequence, 0);

        commands.clear();
        assert_eq!(
            commands.enqueue(ScriptCommand::Runtime(RuntimeCommand::Log("third".into()))),
            2
        );
        let third = commands
            .dispatch_next()
            .expect("the post-clear command must be available");
        assert_eq!(third.sequence, 2);
        assert!(matches!(
            third.command,
            QueuedSceneCommand::Script(ScriptCommand::Runtime(RuntimeCommand::Log(message))) if message == "third"
        ));
        let mut runtime = ScriptRuntimeState::default();
        commands.enqueue(ScriptCommand::Runtime(RuntimeCommand::Log("obsolete story effect".into())));
        let recovery = commands.enqueue_host(ScriptCommand::Runtime(RuntimeCommand::Navigate {
            request: NavigationRequest {
                path: "recovered.hks".into(),
                kind: NavigationKind::Goto,
                reset: NavigationReset::Session,
                preload: Some(false),
                origin: None,
            },
            program: None,
        }));
        runtime.fail("terminal error".into());
        assert!(commands.prepare_session_dispatch(&mut runtime));
        assert!(!commands.prepare_session_dispatch(&mut runtime));
        let queued = commands.dispatch_next().expect("explicit recovery survives old-session cleanup");
        assert_eq!(queued.sequence, recovery);
        assert!(matches!(queued.command, QueuedSceneCommand::Script(ScriptCommand::Runtime(RuntimeCommand::Navigate { .. }))));
        assert!(commands.items.is_empty());
    }

    #[test]
    fn domain_commands_share_one_deterministic_order() {
        let mut commands = PendingScriptCommands::default();
        commands.enqueue(ScriptCommand::Audio(AudioCommand::StopBgm {
            fade: std::time::Duration::ZERO,
            animation_id: None,
        }));
        commands.enqueue(ScriptCommand::Dialogue(DialogueCommand::ClearText));
        commands.enqueue(ScriptCommand::Runtime(RuntimeCommand::Exit));

        let audio = commands
            .dispatch_next()
            .expect("the audio command must remain first");
        let dialogue = commands
            .dispatch_next()
            .expect("the dialogue command must remain second");
        let runtime = commands
            .dispatch_next()
            .expect("the runtime command must remain third");

        assert_eq!(
            (audio.sequence, dialogue.sequence, runtime.sequence),
            (0, 1, 2)
        );
        assert!(matches!(
            audio.command,
            QueuedSceneCommand::Script(ScriptCommand::Audio(AudioCommand::StopBgm { .. }))
        ));
        assert!(matches!(
            dialogue.command,
            QueuedSceneCommand::Script(ScriptCommand::Dialogue(DialogueCommand::ClearText))
        ));
        assert!(matches!(
            runtime.command,
            QueuedSceneCommand::Script(ScriptCommand::Runtime(RuntimeCommand::Exit))
        ));
    }

    #[test]
    fn called_story_accepts_only_its_boundary_while_caller_tasks_finish() {
        use crate::script::{story::{ResponseDisposition, StoryRuntimeEvent}, capabilities::StoryEffect};
        let caller = "global let callerOp = delay().time(30s)\nstory.call(@callee)\ncallerOp.await()\nlog(\"caller resumed\")";
        let callee = "ui.open(@ui.callee.main, ())";
        let mut package = hiraku_hdp::PackageBuilder::new();
        package.add_file("caller.hks", caller.as_bytes()).unwrap();
        package.add_file("callee.hks", callee.as_bytes()).unwrap();
        package.add_file("ui/callee.hks", crate::script::story::UNIT_UI_FIXTURE.as_bytes()).unwrap();
        let bytes = package.build(hiraku_hdp::PackOptions::default()).unwrap();
        let archive = hiraku_hdp::Archive::from_bytes(std::sync::Arc::<[u8]>::from(bytes.volumes[0].clone())).unwrap();
        let store = crate::vfs::HdpArchiveStore::default();
        store.publish(std::sync::Arc::new(archive), std::path::PathBuf::from("fixture.hdp")).unwrap();
        let vfs = crate::vfs::HdpVfs::new_with_config_and_store(std::path::PathBuf::new(), "settings.hson", "caller.hks", store);
        let path = "hdp://fixture.hdp/caller.hks";
        let code = crate::script::story::compile_story_program(&vfs, path).unwrap();
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(StoryRuntime::new(code).unwrap());
        let instance = match runtime.story_mut().unwrap().step().unwrap() {
            Some(StoryRuntimeEvent::TaskEffect { instance, .. }) => instance,
            other => panic!("expected caller task: {other:?}"),
        };
        let caller_request = runtime.register_effect_request(instance).unwrap();
        assert!(matches!(runtime.story_mut().unwrap().step().unwrap(),
            Some(StoryRuntimeEvent::Effect(StoryEffect::Navigate(_)))));
        runtime.story_mut().unwrap().enter_call("hdp://fixture.hdp/callee.hks").unwrap();
        assert!(matches!(runtime.story_mut().unwrap().step().unwrap(), Some(StoryRuntimeEvent::OpenUi { .. })));
        let callee_request = runtime.register_boundary_request().unwrap();
        assert!(runtime.owns_request(caller_request));
        assert_eq!(runtime.consume_response(caller_request, &ScriptResponse::Choice(StoredValue::Int(0))).unwrap(), ResponseDisposition::Rejected);
        assert_eq!(runtime.consume_response(caller_request, &ScriptResponse::Continue).unwrap(), ResponseDisposition::TaskCompleted);
        assert_eq!(runtime.pending_request(), Some(callee_request));
        assert_eq!(runtime.consume_response(caller_request, &ScriptResponse::Continue).unwrap(), ResponseDisposition::Stale);
        assert_eq!(runtime.consume_response(callee_request, &ScriptResponse::UiResult(crate::script::ui::UiPayload::unit())).unwrap(), ResponseDisposition::BoundaryResumed);
        assert!(matches!(runtime.story_mut().unwrap().step().unwrap(),
            Some(StoryRuntimeEvent::Effect(StoryEffect::Log(text))) if text == "caller resumed"));
        assert!(runtime.story().unwrap().call_paths().is_empty());
        runtime.fail("failed caller".into());
        let code = crate::script::story::compile_story_fixture(
            "new.hks", "ui.open(@ui.fresh.main, ())",
            &[("ui/fresh.hks", crate::script::story::UNIT_UI_FIXTURE)],
        ).unwrap();
        runtime.start_story(StoryRuntime::new(code).unwrap());
        assert!(!runtime.is_failed());
        assert!(runtime.story().unwrap().call_paths().is_empty());
        assert!(!runtime.owns_request(callee_request));
    }

    #[test]
    fn stage_open_relative_path_is_not_double_resolved_in_loose_directory() {
        let root = std::env::temp_dir().join(format!(
            "hiraku-stage-open-rel-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let script_path = root.join("scripts/chapter01/trial00.hks");
        std::fs::create_dir_all(script_path.parent().unwrap()).unwrap();
        std::fs::write(
            &script_path,
            "let court = stage.open(\"../../stages/court.stage.hson\").await()\n",
        )
        .unwrap();

        let vfs = crate::vfs::HdpVfs::new(&root);
        let entry = "scripts/chapter01/trial00.hks";
        let program = crate::script::story::compile_story_program(&vfs, entry).unwrap();
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(StoryRuntime::new(program).unwrap());
        runtime.current_script = Some(entry.into());

        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin {
                file_path: root.to_string_lossy().into_owned(),
                ..default()
            },
        ))
        .init_asset::<Image>()
        .init_asset::<Mesh>()
        .init_asset::<AlphaMaskMaterial>()
        .init_asset::<MultiplyMaterial>()
        .init_asset::<WorldSpriteMaterial>()
        .init_asset::<crate::audio::EngineAudioSource>()
        .init_asset::<hiraku_video::VideoAsset>()
        .insert_resource(VfsResource(std::sync::Arc::new(vfs)))
        .insert_resource(runtime)
        .init_resource::<crate::dependencies::ScriptDependencies>()
        .init_resource::<PendingScriptCommands>()
        .init_resource::<SceneSharedState>()
        .init_resource::<UserSettings>()
        .init_resource::<crate::ui::UiModels>()
        .init_resource::<DialogueHistoryState>()
        .init_resource::<DialogueState>()
        .init_resource::<SceneChoiceState>()
        .init_resource::<ScreenUiState>()
        .init_resource::<OverlayUiState>()
        .init_resource::<UiStyle>()
        .insert_resource(UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        })
        .init_resource::<FrontendState>()
        .init_resource::<StageState>()
        .init_resource::<AnimationState>()
        .init_resource::<PendingAnimationCancels>()
        .init_resource::<VideoPlayer>()
        .init_resource::<PendingMovieWaits>()
        .init_resource::<crate::runtime_control::RuntimeControlStatus>()
        .init_resource::<crate::runtime_control::RuntimeExitPolicy>()
        .init_resource::<crate::scene::save_preview::SavePreview>()
        .init_resource::<CharacterCatalog>()
        .init_resource::<CameraState>()
        .init_resource::<CameraTweenState>()
        .init_resource::<CameraShakeState>()
        .init_resource::<VoiceState>()
        .init_resource::<PendingCharacterShows>()
        .init_resource::<PendingWaits>()
        .init_resource::<crate::scene::effect_wait::SceneEffectOwners>()
        .add_message::<AppExit>()
        .add_message::<crate::runtime_control::RuntimeExitRequested>()
        .add_message::<ScriptResponseMessage>()
        .add_systems(
            Update,
            (poll_story_completions, drive_story_runtime, process_script_commands).chain(),
        );

        app.update();

        let _ = std::fs::remove_dir_all(&root);

        let shared = app.world().resource::<SceneSharedState>();
        let stage = shared
            .0
            .spatial_stage
            .as_ref()
            .expect("stage.open should populate spatial_stage snapshot");
        assert_eq!(stage.path, "stages/court.stage.hson");
    }

}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod button_result_tests;
