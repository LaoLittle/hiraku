//! Story pacing is independent of UI time, audio pitch and host input devices.
use crate::scene::{AnimationState, DialogueState, PendingMovieWaits, SceneChoiceState, SceneSharedState, ScreenUiState, ScriptRuntimeState, VoiceState};
#[cfg(test)]
use crate::scene::{ActiveVoice, FrontendState};
use bevy::prelude::*;
use bevy::ecs::system::SystemParam;
use std::time::Duration;

/// Base dialogue dwell duration (in seconds) scaled by `ReadingPreferences::skip_time_scale`
/// during latched toggle fast-forward, independent of `UserSettings::auto_delay`.
pub(crate) const SKIP_BASE_DELAY_SECS: f32 = 0.5;

#[derive(Resource, Default)]
pub struct FastForward {
    pub(crate) active: bool,
    /// True when an interruptible (latched or forward-seek) fast-forward is running.
    /// Hold-based fast-forward (Ctrl / RT / touch long-press) is never interruptible.
    pub(crate) interruptible: bool,
    /// Keep the entry world and score presented while a text-only skip is loading.
    pub(crate) text_only: bool,
    pub(super) reveal_dialogue: bool,
    pub(super) capturing_world: bool,
    pub(super) duration_scale: f32,
}

impl FastForward {
    /// Whether an interruptible (latched button/toggle or forward-seek) fast-forward
    /// is currently active. Hosts only emit `HirakuAction::InterruptFastForward` when true.
    pub fn is_interruptible(&self) -> bool {
        self.interruptible
    }

    /// Whether fast-forward is actively advancing with zero transition duration
    /// (e.g. hold-skip, forward-seek, host-seek, or latched skip with `skip_time_scale == 0.0`).
    pub(crate) fn is_instant(&self) -> bool {
        self.active && !self.capturing_world && self.duration_scale == 0.0
    }

    pub(super) fn stop(&mut self) {
        *self = Self::default();
    }
}

/// Finite story animations share one pacing policy. Standalone systems/tests
/// without the playback resource retain normal time.
#[derive(SystemParam)]
pub(crate) struct StoryTime<'w> {
    time: Res<'w, Time>,
    clock: Option<Res<'w, Time<super::clock::SceneClock>>>,
    pacing: Option<Res<'w, FastForward>>,
    host_pause: Option<Res<'w, crate::stage_inspect::HostPauseState>>,
    host_seek: Option<Res<'w, crate::runtime_control::HostSeekTarget>>,
}

impl StoryTime<'_> {
    pub(crate) fn settles_paused_stage(&self) -> bool {
        let paused = self.host_pause.as_ref().map_or_else(
            || self.clock.as_ref().is_some_and(|c| c.context().paused),
            |p| p.paused,
        );
        paused
            && self
                .host_seek
                .as_ref()
                .is_some_and(|s| s.current.is_some() || s.settle_paused_transitions_frames > 0)
    }

    /// Scene time pauses with the story, but ambient effects do not speed up during skip.
    pub(crate) fn scene_delta(&self) -> Duration {
        self.clock.as_ref().map_or(self.time.delta(), |clock| clock.delta())
    }

    pub(crate) fn delta(&self) -> Duration {
        if self.pacing.as_ref().is_some_and(|p| p.active && p.capturing_world) { return Duration::ZERO; }
        if self.settles_paused_stage() {
            return Duration::from_nanos(i64::MAX as u64);
        }
        if self.clock.as_ref().is_some_and(|clock| clock.context().instant) {
            return Duration::from_nanos(i64::MAX as u64);
        }
        let delta = self.scene_delta();
        let Some(pacing) = self.pacing.as_deref().filter(|p| p.active) else { return delta };
        if delta.is_zero() { return delta; }
        if pacing.is_instant() { return Duration::from_nanos(i64::MAX as u64); }
        Duration::from_secs_f64((delta.as_secs_f64() / f64::from(pacing.duration_scale)).min(i64::MAX as f64 / 1e9))
    }
    pub(super) fn skips_dialogue_reveal(&self) -> bool {
        self.settles_paused_stage()
            || (self.pacing.as_ref().is_some_and(|p| p.reveal_dialogue)
                && self.clock.as_ref().is_none_or(|clock| !clock.context().paused))
    }
    pub(crate) fn suppresses_effects(&self) -> bool {
        self.clock.as_ref().is_some_and(|clock| clock.context().suppress_effects)
    }
    /// Finish a visual transition at its authored endpoint without changing any
    /// explicit dialogue, audio, delay, or modal clock.
    pub(crate) fn transition_delta(&self) -> Duration {
        let delta = self.delta();
        if !delta.is_zero() && self.suppresses_effects() { Duration::from_nanos(i64::MAX as u64) } else { delta }
    }
    pub(crate) fn delta_secs(&self) -> f32 {
        self.delta().as_secs_f32()
    }
}

pub(crate) fn cancel_latched_fast_forward(
    dialogue: &mut DialogueState,
    scene: &mut SceneSharedState,
    runtime: &mut ScriptRuntimeState,
) {
    let latched = scene.0.input_mode.fast_forward;
    dialogue.select_fast_forward(&mut scene.0.input_mode, false);
    if latched {
        runtime.synchronize_input_mode(&scene.0.input_mode);
    }
}

pub(crate) fn update_fast_forward(
    mut input: MessageReader<crate::input::HirakuActionInput>,
    mut pointers: MessageReader<crate::input::HirakuPointerInput>,
    mut scrolls: MessageReader<crate::input::HirakuScrollInput>,
    mut text: MessageReader<crate::input::HirakuTextInput>,
    mut dialogue: ResMut<DialogueState>,
    mut pacing: ResMut<FastForward>,
    choice: Res<SceneChoiceState>,
    screens: Res<ScreenUiState>,
    movies: Res<PendingMovieWaits>,
    mut runtime: ResMut<ScriptRuntimeState>,
    dependencies: Res<crate::dependencies::ScriptDependencies>,
    focus: Res<crate::input::HirakuTextFocus>,
    (mut history, settings, mut host_seek): (
        Option<ResMut<super::DialogueHistoryState>>,
        Option<Res<crate::UserSettings>>,
        Option<ResMut<crate::runtime_control::HostSeekTarget>>,
    ),
    mut scene: ResMut<SceneSharedState>,
    mut redraw: crate::redraw::Redraw,
) {
    use crate::input::{HirakuAction, HirakuPointerId, HirakuPointerPhase};
    scene.0.input_mode.clamp_playback();
    dialogue.apply_input_mode(&scene.0.input_mode);
    let movie_blocks_skip = !scene.0.input_mode.permissions.skip_movie && movies.is_waiting(&runtime);
    let input_captured = choice.waiting.is_some()
        || screens.interface_hidden
        || screens.has_modal()
        || movie_blocks_skip
        || focus.0.is_some();
    let permitted = scene.0.input_mode.enabled && scene.0.input_mode.permissions.fast_forward;
    let mut touch_press = false;
    let mut interrupt = false;
    let mut action_interrupt = false;
    for pointer in pointers.read() {
        if pointer.phase == HirakuPointerPhase::Press {
            match pointer.pointer {
                HirakuPointerId::Touch(_) => touch_press = true,
                HirakuPointerId::Pointer(_) => interrupt = true,
            }
        }
    }
    for scroll in scrolls.read() {
        interrupt |= scroll.delta != Vec2::ZERO;
    }
    interrupt |= !text.is_empty();
    text.clear();
    for event in input.read() {
        if let HirakuAction::FastForwardHeld(down) = event.0 { dialogue.hold_down = down; }
        action_interrupt |= !matches!(event.0, HirakuAction::FastForwardHeld(false)
            | HirakuAction::Focus(crate::input::FocusCommand::Release));
        match event.0 {
            HirakuAction::FastForwardHeld(false) => dialogue.fast_forward_held = false,
            HirakuAction::FastForwardHeld(true) if permitted && !input_captured => {
                // Hold fast-forward and latched fast-forward are mutually exclusive:
                // entering hold clears any latched skip and forward seek.
                cancel_latched_fast_forward(&mut dialogue, &mut scene, &mut runtime);
                dialogue.fast_forward_held = true;
            }
            HirakuAction::ToggleFastForward if permitted && !input_captured => {
                // Mutual exclusion: while hold fast-forward is active, do not
                // latch or interrupt it with button/toggle skip.
                if !dialogue.fast_forward_held {
                    let enabled = !scene.0.input_mode.fast_forward;
                    dialogue.select_fast_forward(&mut scene.0.input_mode, enabled);
                    runtime.synchronize_input_mode(&scene.0.input_mode);
                    // A host may report both the physical press and its explicit
                    // toggle. Toggle the pre-press mode, not the cancelled mode.
                    interrupt = false;
                    touch_press = false;
                }
            }
            HirakuAction::RestoreInterface | HirakuAction::Focus(crate::input::FocusCommand::Release) => (),
            HirakuAction::ToggleFastForward | HirakuAction::FastForwardHeld(true)
            | HirakuAction::NextDialogue | HirakuAction::Back | HirakuAction::Choice(_)
            | HirakuAction::InterruptFastForward | HirakuAction::Focus(_) => {
                cancel_latched_fast_forward(&mut dialogue, &mut scene, &mut runtime);
            }
        }
    }
    if interrupt || touch_press {
        // Any input interrupts latched fast-forward, while never interrupting
        // hold-based fast-forward (Ctrl / RT / touch long-press).
        cancel_latched_fast_forward(&mut dialogue, &mut scene, &mut runtime);
    }
    if dialogue.fast_forward_held && scene.0.input_mode.fast_forward {
        cancel_latched_fast_forward(&mut dialogue, &mut scene, &mut runtime);
    }
    if (interrupt || action_interrupt || touch_press || !permitted) && history.as_deref().is_some_and(|h| h.seek.forward.is_some())
        && let Some(history) = history.as_mut() {
        history.seek.forward = None;
    }
    let policy = settings.as_deref().map(|s| s.reading).unwrap_or_default();
    let can_skip = policy.skip_unread || scene.0.reading.is_none_or(|page| page.previously_read);
    if !can_skip {
        if scene.0.input_mode.fast_forward {
            scene.0.input_mode.fast_forward = false;
            dialogue.apply_input_mode(&scene.0.input_mode);
            runtime.synchronize_input_mode(&scene.0.input_mode);
        }
        if !policy.force_skip_unread { dialogue.fast_forward_held = false; }
    }
    let mut host_seeking = false;
    if let Some(seek_res) = host_seek.as_mut() {
        host_seeking = matches!(
            seek_res.evaluate_step(
                crate::storage::storage_ready(),
                dependencies.loading,
                Some(&runtime),
                dialogue.waiting.is_some(),
                choice.waiting.is_some(),
                screens.has_modal(),
                false,
            ),
            crate::runtime_control::HostSeekStep::WaitingForReady
                | crate::runtime_control::HostSeekStep::ContinueFastForward
        );
    }

    if host_seeking {
        pacing.interruptible = true;
        pacing.active = !dependencies.loading;
        pacing.reveal_dialogue = false;
        pacing.capturing_world = false;
        pacing.text_only = false;
        pacing.duration_scale = 0.0;
        redraw.request();
        return;
    }

    let seek = history.as_deref().is_some_and(|h| h.seek.forward.is_some());
    let requested = permitted && !screens.interface_hidden && !movie_blocks_skip
        && (scene.0.input_mode.fast_forward || dialogue.fast_forward_held || seek && !input_captured);
    pacing.interruptible = scene.0.input_mode.fast_forward || seek;
    pacing.active = requested && !dependencies.loading;
    pacing.reveal_dialogue = pacing.active && !seek && !input_captured;
    // A dependency wait suspends progress, not a hold already on screen.
    // Do not start a capture until the requested story can actually advance.
    let text_only = requested && policy.text_only_skip && !seek && !input_captured
        && (!dependencies.loading || pacing.text_only);
    pacing.capturing_world = text_only && !pacing.text_only;
    pacing.text_only = text_only;
    pacing.duration_scale = if seek || dialogue.fast_forward_held { 0.0 } else { policy.skip_time_scale };
    if pacing.active && !input_captured {
        redraw.request();
    } else if !requested || input_captured {
        dialogue.fast_forward_elapsed = 0.0;
    }
}

/// Use normal completion paths so seq/par and .await() receive their tokens.
pub(crate) fn skip_voices(
    pacing: Res<FastForward>,
    mut commands: Commands,
    mut voices: ResMut<VoiceState>,
    mut animations: ResMut<AnimationState>,
    sounds: Query<(Entity, &super::audio_runtime::SfxCompletion), Without<super::story_loops::StoryLoop>>,
) {
    if pacing.active {
        super::audio_runtime::finish_all_voices(&mut commands, &mut animations, &mut voices);
        for (entity, completion) in &sounds {
            if let Some(id) = &completion.animation_id {
                animations.completed.insert(*id);
                commands.entity(entity).try_despawn();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{HirakuAction, HirakuActionInput};

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<DialogueState>()
            .init_resource::<FastForward>()
            .init_resource::<SceneChoiceState>()
            .init_resource::<SceneSharedState>()
            .init_resource::<ScreenUiState>()
            .init_resource::<PendingMovieWaits>()
            .init_resource::<ScriptRuntimeState>()
            .init_resource::<crate::dependencies::ScriptDependencies>()
            .init_resource::<crate::input::HirakuTextFocus>()
            .add_message::<HirakuActionInput>()
            .add_message::<crate::input::HirakuPointerInput>()
            .add_message::<crate::input::HirakuScrollInput>()
            .add_message::<crate::input::HirakuTextInput>()
            .insert_resource(FrontendState {
                startup_script: "startup.hks".into(),
                notice: None,
                runtime_started: false,
            })
            .configure_sets(
                PreUpdate,
                crate::HirakuRuntimeSystems.run_if(crate::runtime_initialized),
            )
            .add_systems(
                PreUpdate,
                update_fast_forward.in_set(crate::HirakuRuntimeSystems),
            );
        app
    }

    #[test]
    fn pacing_waits_for_stage_initialization() {
        let mut app = app();
        let world = app.world_mut();
        let frontend = world
            .remove_resource::<FrontendState>()
            .expect("frontend fixture");
        let dialogue = world
            .remove_resource::<DialogueState>()
            .expect("dialogue fixture");
        let choice = world
            .remove_resource::<SceneChoiceState>()
            .expect("choice fixture");
        let screens = world
            .remove_resource::<ScreenUiState>()
            .expect("screen fixture");

        // Asset loading can take multiple frames; stage resources do not exist yet.
        app.update();
        app.update();
        assert!(!app.world().resource::<FastForward>().active);

        let world = app.world_mut();
        world.insert_resource(dialogue);
        world.insert_resource(choice);
        world.insert_resource(screens);
        world.insert_resource(frontend);
        world.write_message(HirakuActionInput(HirakuAction::ToggleFastForward));
        app.update();
        assert!(app.world().resource::<FastForward>().active);
    }

    #[test]
    fn joined_movie_accepts_normal_skip_only_when_script_permits_it() {
        use crate::script::story::{StoryRuntimeEvent, StoryRuntime, VideoCommand, compile_story_bytecode};
        let mut app = app();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<hiraku_video::VideoAsset>().init_resource::<hiraku_video::VideoPlayer>();
        let code = compile_story_bytecode("op.hks", "let film = movie(\"op\")\nfilm.await()").unwrap();
        let mut runtime = app.world_mut().resource_mut::<ScriptRuntimeState>();
        runtime.start_story(StoryRuntime::new(code).unwrap());
        let Some(StoryRuntimeEvent::TaskEffect { instance, .. }) = runtime.story_mut().unwrap().step().unwrap()
            else { panic!("expected movie") };
        let done = runtime.register_effect_request(instance).unwrap();
        assert!(runtime.story_mut().unwrap().step().unwrap().is_none());
        app.add_systems(Startup, move |mut commands: Commands| {
            super::super::video_runtime::dispatch_video_command(VideoCommand::Play {
                path: "op.webm".into(), layout: Default::default(), done: Some(done), hold_frame: true,
                instance: Some(instance), operation: 1,
            }, &mut commands);
        });
        app.world_mut().write_message(HirakuActionInput(HirakuAction::ToggleFastForward));
        app.update();
        assert!(app.world().resource::<PendingMovieWaits>().is_waiting(app.world().resource::<ScriptRuntimeState>()));
        assert!(app.world().resource::<FastForward>().active);
        app.world_mut().resource_mut::<SceneSharedState>().0.input_mode.permissions.skip_movie = false;
        app.update();
        assert!(!app.world().resource::<FastForward>().active);
        app.world_mut().write_message(HirakuActionInput(HirakuAction::InterruptFastForward));
        app.update();
        app.world_mut().resource_mut::<SceneSharedState>().0.input_mode.permissions.skip_movie = true;
        app.update();
        assert!(!app.world().resource::<FastForward>().active, "an interruption while the movie was protected still counts");
    }

    #[test]
    fn fast_forward_permission_does_not_block_regular_dialogue_input() {
        let mut app = app();
        app.init_resource::<SceneSharedState>();
        app.world_mut()
            .resource_mut::<SceneSharedState>()
            .0
            .input_mode
            .permissions
            .fast_forward = false;
        app.world_mut()
            .write_message(HirakuActionInput(HirakuAction::ToggleFastForward));
        app.update();
        assert!(!app.world().resource::<FastForward>().active);
        assert!(
            app.world()
                .resource::<SceneSharedState>()
                .0
                .input_mode
                .permissions
                .advance
        );
        app.world_mut()
            .resource_mut::<SceneSharedState>()
            .0
            .input_mode
            .permissions
            .fast_forward = true;
        app.update();
        assert!(!app.world().resource::<FastForward>().active);
    }

    #[test]
    fn skipped_present_lines_are_visible_to_the_ui_on_their_first_frame() {
        use crate::scene::{DialogueCharSpan, DialogueHistoryState, ScriptResponseMessage,
            animate_dialogue_text_reveal, clock::SceneClock, dialogue::set_dialogue_model_reveal,
            update_builtin_ui_models};
        use crate::{state::StoredValue, ui::UiModels};
        for (start, force) in [(HirakuAction::ToggleFastForward, false),
            (HirakuAction::FastForwardHeld(true), false), (HirakuAction::FastForwardHeld(true), true)] {
            let mut app = app();
            app.init_resource::<crate::UserSettings>().init_resource::<AnimationState>()
                .init_resource::<Time<SceneClock>>().init_resource::<DialogueHistoryState>()
                .init_resource::<UiModels>().add_message::<ScriptResponseMessage>()
                .add_systems(Update, (animate_dialogue_text_reveal, update_builtin_ui_models).chain());
            let mut settings = app.world_mut().resource_mut::<crate::UserSettings>();
            settings.reading.skip_time_scale = 0.5;
            settings.reading.force_skip_unread = force;
            app.world_mut().write_message(HirakuActionInput(start));
            for (line, native, paused, read) in [
                ("甲", false, false, true), ("乙", true, false, true),
                ("丙", true, true, true), ("丁", true, false, false),
            ] {
                let world = app.world_mut();
                let mut clock = world.resource_mut::<Time<SceneClock>>();
                clock.context_mut().paused = paused;
                clock.advance_by(if paused { Duration::ZERO } else { Duration::from_millis(1) });
                let mut scene = world.resource_mut::<SceneSharedState>();
                scene.0.reading = Some(crate::state::ReadingPage { previously_read: read, ..Default::default() });
                scene.0.dialogue = Some(crate::state::DialogueSnapshot { text: line.into(), ..Default::default() });
                let span = native.then(|| world.spawn((TextColor(Color::NONE),
                    DialogueCharSpan { target_alpha: 0.75, age: 0.0, revealed: false })).id());
                let mut state = world.resource_mut::<DialogueState>();
                set_dialogue_model_reveal(&mut state, line, 0, None);
                if let Some(span) = span { state.reveal.as_mut().unwrap().spans.push(span); }
                assert!(state.waiting.is_none(), "present does not install an advance wait");
                app.update();
                let visible = !paused && (read || force);
                let models = app.world().resource::<UiModels>();
                assert_eq!(models.get("dialogue.fullyRevealed"), Some(&StoredValue::Bool(visible)));
                assert_eq!(models.get("dialogue.revealedCharacters"), Some(&StoredValue::Int(i64::from(visible))));
                if let Some(span) = span {
                    assert_eq!(app.world().get::<TextColor>(span).unwrap().0.alpha(), if visible { 0.75 } else { 0.0 });
                }
            }
        }
    }

    #[test]
    fn voice_completion_releases_sequential_and_parallel_waits() {
        let mut app = App::new();
        app.insert_resource(FastForward { active: true, ..Default::default() })
            .init_resource::<VoiceState>()
            .init_resource::<AnimationState>()
            .add_systems(Update, skip_voices);
        let alice = app.world_mut().spawn_empty().id();
        let bob = app.world_mut().spawn_empty().id();
        {
            let mut voices = app.world_mut().resource_mut::<VoiceState>();
            voices.active = Some(ActiveVoice {
                entity: alice,
                animation_id: Some(crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(1))),
            });
            voices.concurrent.insert(
                bob,
                ActiveVoice {
                    entity: bob,
                    animation_id: Some(crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(2))),
                },
            );
        }
        app.update();
        assert!(app.world().get_entity(alice).is_err());
        assert!(app.world().get_entity(bob).is_err());
        let animations = app.world().resource::<AnimationState>();
        assert!(animations.completed.contains(&crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(1))));
        assert!(animations.completed.contains(&crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(2))));
        app.update(); // Finishing twice must not submit duplicate responses.
        assert_eq!(app.world().resource::<AnimationState>().completed.len(), 2);
    }

    #[test]
    fn hold_and_latched_fast_forward_are_mutually_exclusive_and_only_latched_is_interruptible() {
        let mut app = app();
        // Idle: not active, not interruptible.
        app.update();
        assert!(!app.world().resource::<FastForward>().active);
        assert!(!app.world().resource::<FastForward>().is_interruptible());

        // Toggle latched skip ON -> active & interruptible.
        app.world_mut().write_message(HirakuActionInput(HirakuAction::ToggleFastForward));
        app.update();
        assert!(app.world().resource::<FastForward>().active);
        assert!(app.world().resource::<FastForward>().is_interruptible());

        // Starting hold skip while latched is ON clears latched (mutual exclusion) -> non-interruptible.
        app.world_mut().write_message(HirakuActionInput(HirakuAction::FastForwardHeld(true)));
        app.update();
        assert!(app.world().resource::<FastForward>().active);
        assert!(!app.world().resource::<FastForward>().is_interruptible());
        assert!(!app.world().resource::<SceneSharedState>().0.input_mode.fast_forward);

        // Toggle while held is ignored (mutual exclusion: hold wins and is not interrupted).
        app.world_mut().write_message(HirakuActionInput(HirakuAction::ToggleFastForward));
        app.update();
        assert!(app.world().resource::<FastForward>().active);
        assert!(!app.world().resource::<FastForward>().is_interruptible());
        assert!(!app.world().resource::<SceneSharedState>().0.input_mode.fast_forward);

        // Unrelated interrupts do not cancel hold fast-forward.
        app.world_mut().write_message(HirakuActionInput(HirakuAction::InterruptFastForward));
        app.world_mut().write_message(crate::input::HirakuPointerInput {
            pointer: crate::input::HirakuPointerId::Pointer(0),
            uv: Vec2::splat(0.5),
            phase: crate::input::HirakuPointerPhase::Press,
        });
        app.world_mut().write_message(crate::input::HirakuScrollInput {
            pointer: crate::input::HirakuPointerId::Pointer(0),
            uv: Vec2::splat(0.5),
            delta: Vec2::Y,
            unit: crate::input::HirakuScrollUnit::Line,
        });
        app.update();
        assert!(app.world().resource::<FastForward>().active);
        assert!(!app.world().resource::<FastForward>().is_interruptible());

        // Releasing hold stops fast-forward cleanly (does not return to latched).
        app.world_mut().write_message(HirakuActionInput(HirakuAction::FastForwardHeld(false)));
        app.update();
        assert!(!app.world().resource::<FastForward>().active);
        assert!(!app.world().resource::<FastForward>().is_interruptible());

        // Latched skip IS interrupted by InterruptFastForward.
        app.world_mut().write_message(HirakuActionInput(HirakuAction::ToggleFastForward));
        app.update();
        assert!(app.world().resource::<FastForward>().active);
        assert!(app.world().resource::<FastForward>().is_interruptible());
        app.world_mut().write_message(HirakuActionInput(HirakuAction::InterruptFastForward));
        app.update();
        assert!(!app.world().resource::<FastForward>().active);
        assert!(!app.world().resource::<FastForward>().is_interruptible());
    }

    #[test]
    fn held_fast_forward_sets_zero_duration_scale_while_latched_keeps_skip_time_scale() {
        let mut app = app();
        app.init_resource::<crate::UserSettings>();
        {
            let mut settings = app.world_mut().resource_mut::<crate::UserSettings>();
            settings.reading.skip_time_scale = 0.5;
            settings.reading.text_only_skip = true;
        }
        app.world_mut().resource_mut::<SceneSharedState>().0.reading = Some(crate::state::ReadingPage {
            previously_read: true,
            ..Default::default()
        });

        // Latched ToggleFastForward preserves configured `skip_time_scale`.
        app.world_mut().write_message(HirakuActionInput(HirakuAction::ToggleFastForward));
        app.update();
        let pacing = app.world().resource::<FastForward>();
        assert!(pacing.active);
        assert!(pacing.is_interruptible());
        assert_eq!(pacing.duration_scale, 0.5);
        assert!(!pacing.is_instant());

        // Switching to Held FastForward forces `duration_scale == 0.0`.
        // Because `text_only_skip` was already active from the previous frame,
        // `capturing_world` is false and `is_instant()` is immediately true.
        app.world_mut().write_message(HirakuActionInput(HirakuAction::FastForwardHeld(true)));
        app.update();
        let pacing = app.world().resource::<FastForward>();
        assert!(pacing.active);
        assert!(!pacing.is_interruptible());
        assert_eq!(pacing.duration_scale, 0.0);
        assert!(pacing.is_instant());

        // Releasing hold and starting fresh on a cold `text_only_skip` frame delays
        // `is_instant()` for the single world-capture frame, then becomes instant.
        app.world_mut().write_message(HirakuActionInput(HirakuAction::FastForwardHeld(false)));
        app.update();
        assert!(!app.world().resource::<FastForward>().active);

        app.world_mut().write_message(HirakuActionInput(HirakuAction::FastForwardHeld(true)));
        app.update();
        let pacing = app.world().resource::<FastForward>();
        assert!(pacing.active);
        assert!(pacing.capturing_world);
        assert_eq!(pacing.duration_scale, 0.0);
        assert!(!pacing.is_instant(), "world capture frame must present entry stage before going instant");

        app.update();
        let pacing = app.world().resource::<FastForward>();
        assert!(pacing.active);
        assert!(!pacing.capturing_world);
        assert_eq!(pacing.duration_scale, 0.0);
        assert!(pacing.is_instant());
    }

    #[test]
    fn unread_stop_halts_immediately_on_first_unread_page_without_overshooting() {
        use crate::scene::{
            PointerClick, ScriptRequestId, ScriptResponseMessage, advance_dialogue_on_input,
            dialogue::PendingDialogueAdvance,
        };

        for start in [HirakuAction::ToggleFastForward, HirakuAction::FastForwardHeld(true)] {
            let mut app = app();
            app.init_resource::<crate::UserSettings>()
                .init_resource::<AnimationState>()
                .init_resource::<VoiceState>()
                .add_message::<PointerClick>()
                .add_message::<ScriptResponseMessage>()
                .add_systems(Update, advance_dialogue_on_input);

            {
                let mut settings = app.world_mut().resource_mut::<crate::UserSettings>();
                settings.reading.skip_unread = false;
                settings.reading.force_skip_unread = false;
                settings.reading.skip_time_scale = 0.0;
            }

            // Page 1 (read) -> advances immediately.
            app.world_mut().resource_mut::<SceneSharedState>().0.reading = Some(crate::state::ReadingPage {
                previously_read: true,
                ..Default::default()
            });
            app.world_mut().resource_mut::<DialogueState>().waiting = Some(PendingDialogueAdvance {
                animation_id: None,
                request: Some(ScriptRequestId(1)),
            });
            app.world_mut().write_message(HirakuActionInput(start));
            app.world_mut().resource_mut::<Time>().advance_by(Duration::from_millis(16));
            app.update();
            assert!(
                app.world().resource::<DialogueState>().waiting.is_none(),
                "read page 1 should advance under {start:?}"
            );
            assert!(app.world().resource::<FastForward>().active);

            // Page 2 (first unread page) arrives -> must stop immediately without advancing!
            app.world_mut().resource_mut::<SceneSharedState>().0.reading = Some(crate::state::ReadingPage {
                previously_read: false,
                ..Default::default()
            });
            app.world_mut().resource_mut::<DialogueState>().waiting = Some(PendingDialogueAdvance {
                animation_id: None,
                request: Some(ScriptRequestId(2)),
            });
            app.world_mut().resource_mut::<Time>().advance_by(Duration::from_millis(16));
            app.update();

            assert!(!app.world().resource::<FastForward>().active);
            assert!(!app.world().resource::<SceneSharedState>().0.input_mode.fast_forward);
            assert!(!app.world().resource::<DialogueState>().fast_forward_enabled);
            assert!(!app.world().resource::<DialogueState>().fast_forward_held);
            assert_eq!(
                app.world()
                    .resource::<DialogueState>()
                    .waiting
                    .as_ref()
                    .and_then(|w| w.request),
                Some(ScriptRequestId(2)),
                "first unread page must never be overshot under {start:?}"
            );

            // Subsequent frames with large elapsed time still remain halted on the unread line.
            app.world_mut().resource_mut::<Time>().advance_by(Duration::from_secs(5));
            app.update();
            assert_eq!(
                app.world()
                    .resource::<DialogueState>()
                    .waiting
                    .as_ref()
                    .and_then(|w| w.request),
                Some(ScriptRequestId(2))
            );
        }
    }
}
