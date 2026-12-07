//! Engine-owned virtual scene time. Never pauses the embedding application's clock.
use bevy::prelude::*;

#[derive(Default, Debug)]
pub struct SceneClock {
    pub paused: bool,
    pub(crate) inactive: bool,
    resumed_this_frame: bool,
    pub(crate) suppress_effects: bool,
    /// At maximum speed, finite delays settle on the next active tick. Ambient loops retain
    /// a meaningful frame delta instead of accumulating an infinite elapsed time.
    pub(crate) instant: bool,
}

#[derive(Component)]
pub(crate) struct ScenePausePolicy(pub(crate) bool);

pub(crate) fn advance(
    time: Res<Time>,
    screens: Res<crate::ui::ScreenUiState>,
    paused_roots: Query<&super::ui_timers::UiTimersPaused>,
    policies: Query<&ScenePausePolicy>,
    dependencies: Option<Res<crate::dependencies::ScriptDependencies>>,
    settings: Option<Res<crate::storage::UserSettings>>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    lifecycle: Option<Res<Messages<bevy::window::AppLifecycle>>>,
    mut events: Local<bevy::ecs::message::MessageCursor<bevy::window::AppLifecycle>>,
    mut suspended: Local<bool>,
    mut redraw: crate::redraw::Redraw,
    mut clock: ResMut<Time<SceneClock>>,
) {
    let scoped_pause = screens
        .active_root
        .into_iter()
        .chain(screens.stack.iter().map(|(root, _)| *root))
        .any(|root| {
            policies.get(root).is_ok_and(|p| p.0) || paused_roots.get(root).is_ok_and(|p| p.0)
        });
    if let Some(lifecycle) = lifecycle {
        for &event in events.read(&lifecycle) {
            use bevy::window::AppLifecycle::*;
            *suspended = matches!(event, WillSuspend | Suspended);
        }
    }
    let was_inactive = clock.context().inactive;
    let inactive = settings.as_deref().is_some_and(|s| s.pause_inactive)
        && (*suspended || windows.single().is_ok_and(|w| !w.focused) || page_hidden());
    clock.context_mut().inactive = inactive;
    let resumed = was_inactive && !inactive;
    clock.context_mut().resumed_this_frame = resumed;
    if resumed { redraw.request(); }
    clock.context_mut().suppress_effects = settings.as_deref().is_some_and(|s| !s.screen_effects);
    let paused =
        inactive || resumed || scoped_pause || screens.pending_root.is_some() || dependencies.is_some_and(|d| d.loading);
    // Advance by a frame delta, never by wall time since the last unpaused tick.
    clock.context_mut().paused = paused;
    let scale = settings.as_deref().map_or(1.0, |s| s.story_duration_scale);
    clock.context_mut().instant = !paused && !was_inactive && scale == 0.0 && !time.delta().is_zero();
    clock.advance_by(if paused || was_inactive {
        std::time::Duration::ZERO
    } else if scale != 0.0 && scale != 1.0 {
        let seconds = time.delta_secs_f64() / f64::from(scale);
        std::time::Duration::from_secs_f64(seconds.min(i64::MAX as f64 / 1.0e9))
    } else {
        time.delta()
    });
}

#[cfg(target_arch = "wasm32")]
fn page_hidden() -> bool {
    thread_local! { static PAGE: Option<web_sys::Document> = web_sys::window().and_then(|w| w.document()); }
    PAGE.with(|page| page.as_ref().is_some_and(web_sys::Document::hidden))
}
#[cfg(not(target_arch = "wasm32"))]
fn page_hidden() -> bool { false }

pub(crate) fn foreground(clock: Res<Time<SceneClock>>) -> bool {
    !clock.context().inactive && !clock.context().resumed_this_frame
}

#[derive(Component)]
pub(crate) struct FocusPausedSink;

/// Pause only Hiraku-owned tracks. Keep pending players silent even if their
/// sink appears after focus was lost, and never resume a pre-paused player.
pub(crate) fn pause_background_audio(
    mut commands: Commands,
    clock: Res<Time<SceneClock>>,
    mut tracks: Query<(Entity, &mut bevy::audio::PlaybackSettings, Option<&bevy::audio::AudioSink>, Has<FocusPausedSink>),
        Or<(With<super::audio_runtime::BgmChannel>, With<super::audio_runtime::SfxChannel>,
            With<super::audio_runtime::GuideChannel>)>>,
) {
    use bevy::audio::AudioSinkPlayback;
    for (entity, mut playback, sink, owned) in &mut tracks {
        if clock.context().inactive && !sink.map_or(playback.paused, AudioSinkPlayback::is_paused) {
            if let Some(sink) = sink { sink.pause(); }
            playback.paused = true;
            commands.entity(entity).try_insert(FocusPausedSink);
        } else if !clock.context().inactive && owned {
            if let Some(sink) = sink { sink.play(); }
            playback.paused = false;
            commands.entity(entity).try_remove::<FocusPausedSink>();
        }
    }
}

#[derive(Component)]
pub(crate) struct ManagedVoicePause;

#[derive(Component)]
pub(crate) struct UiVoiceReplay;

pub(crate) fn advance_story_timers(
    clock: Res<Time<SceneClock>>,
    mut runtime: ResMut<crate::script::story::ScriptRuntimeState>,
    mut models: ResMut<crate::ui::UiModels>,
    mut redraw: crate::redraw::Redraw,
) {
    if let Some(story) = runtime.story_mut()
        && story.advance_time(if clock.context().instant {
            std::time::Duration::from_nanos(i64::MAX as u64)
        } else { clock.delta() })
    {
        redraw.request();
    }
    models.set_countdowns(
        runtime
            .story()
            .map(|story| story.named_countdowns())
            .unwrap_or_default(),
    );
}

pub(crate) fn pause_voices(
    clock: Res<Time<SceneClock>>,
    shared: Res<crate::state::SceneSharedState>,
    mut commands: Commands,
    mut voices: Query<
        (
            Entity,
            Option<&bevy::audio::AudioSink>,
            &mut bevy::audio::PlaybackSettings,
            Has<ManagedVoicePause>,
            Has<UiVoiceReplay>,
        ),
        With<super::audio_runtime::VoiceChannel>,
    >,
) {
    use bevy::audio::AudioSinkPlayback;
    for (entity, sink, mut settings, owned, replay) in &mut voices {
        let paused = clock.context().inactive || (clock.context().paused && !replay) || shared.0.voice_paused;
        let already_paused = sink.map_or(settings.paused, AudioSinkPlayback::is_paused);
        if paused && !already_paused {
            if let Some(sink) = sink {
                sink.pause();
            }
            settings.paused = true;
            commands.entity(entity).try_insert(ManagedVoicePause);
        } else if !paused && owned {
            if let Some(sink) = sink {
                sink.play();
            }
            settings.paused = false;
            commands.entity(entity).try_remove::<ManagedVoicePause>();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn inactive_focus_only_releases_sinks_it_paused() {
        use bevy::audio::{AudioSink, AudioSinkPlayback, PlaybackSettings};
        let mut app = App::new();
        app.init_resource::<Time<SceneClock>>().add_systems(Update, pause_background_audio);
        let mut spawn = |paused| {
            let (player, _queue) = rodio::Player::new();
            if paused { player.pause(); }
            app.world_mut().spawn((AudioSink::new(player), PlaybackSettings::ONCE, super::super::audio_runtime::SfxChannel { volume: 1.0 })).id()
        };
        let active = spawn(false);
        let intentional = spawn(true);
        app.world_mut().resource_mut::<Time<SceneClock>>().context_mut().inactive = true;
        app.update();
        assert!(app.world().get::<AudioSink>(active).unwrap().is_paused());
        assert!(app.world().get::<FocusPausedSink>(intentional).is_none());
        app.world_mut().resource_mut::<Time<SceneClock>>().context_mut().inactive = false;
        app.update();
        assert!(!app.world().get::<AudioSink>(active).unwrap().is_paused());
        assert!(app.world().get::<AudioSink>(intentional).unwrap().is_paused());
    }

    use super::*;

    #[test]
    fn voice_recall_plays_while_the_history_modal_pauses_the_story() {
        use bevy::audio::PlaybackSettings;
        let mut app = App::new();
        app.init_resource::<Time<SceneClock>>()
            .init_resource::<crate::state::SceneSharedState>()
            .add_systems(Update, pause_voices);
        let replay = app.world_mut().spawn((
            PlaybackSettings::ONCE,
            crate::scene::audio_runtime::VoiceChannel { path: "alice/one".into(), volume: 1.0, character: None },
            UiVoiceReplay,
        )).id();
        app.world_mut().resource_mut::<Time<SceneClock>>().context_mut().paused = true;
        app.update();
        assert!(!app.world().get::<PlaybackSettings>(replay).unwrap().paused);
        app.world_mut().resource_mut::<crate::state::SceneSharedState>().0.voice_paused = true;
        app.update();
        assert!(app.world().get::<PlaybackSettings>(replay).unwrap().paused);
    }

    #[test]
    fn a_voice_waiting_for_asset_decode_inherits_and_releases_the_pause() {
        use bevy::audio::PlaybackSettings;
        let mut app = App::new();
        app.init_resource::<Time<SceneClock>>()
            .init_resource::<crate::state::SceneSharedState>()
            .add_systems(Update, pause_voices);
        let pending = app
            .world_mut()
            .spawn((
                PlaybackSettings::ONCE,
                crate::scene::audio_runtime::VoiceChannel {
                    path: "alice".into(),
                    volume: 1.0,
                    character: None,
                },
            ))
            .id();
        app.world_mut()
            .resource_mut::<crate::state::SceneSharedState>()
            .0
            .voice_paused = true;
        app.update();
        assert!(
            app.world()
                .get::<PlaybackSettings>(pending)
                .expect("pending voice")
                .paused
        );
        assert!(app.world().get::<ManagedVoicePause>(pending).is_some());
        app.world_mut()
            .resource_mut::<crate::state::SceneSharedState>()
            .0
            .voice_paused = false;
        app.update();
        assert!(
            !app.world()
                .get::<PlaybackSettings>(pending)
                .expect("pending voice")
                .paused
        );
        assert!(app.world().get::<ManagedVoicePause>(pending).is_none());
    }

    #[test]
    fn story_countdown_pauses_with_modal_scene_time_and_requests_redraw_only_while_running() {
        use crate::script::{story::{ScriptRuntimeState, StoryRuntime, StoryRuntimeEvent}};
        let code = crate::script::capabilities::compile_story_bytecode(
            "alice.hks",
            r#"
            let timer = clock.countdown().time(5s).named("alice")
            narrate("Alice")
            log((timer.remaining() / 1s).toString())
        "#,
        )
        .expect("timer story");
        let mut story = StoryRuntime::new(code).expect("story");
        loop {
            match story.step().expect("step") {
                Some(StoryRuntimeEvent::Wait(_)) => break,
                Some(_) => (),
                None => panic!("expected dialogue wait"),
            }
        }
        let mut app = App::new();
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(story);
        app.init_resource::<Time>()
            .init_resource::<Time<SceneClock>>()
            .init_resource::<crate::ui::ScreenUiState>()
            .init_resource::<crate::ui::UiModels>()
            .insert_resource(runtime)
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, (advance, advance_story_timers).chain());
        let mut cursor =
            bevy::ecs::message::MessageCursor::<bevy::window::RequestRedraw>::default();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs(1));
        app.update();
        assert_eq!(
            app.world()
                .resource::<crate::ui::UiModels>()
                .countdowns
                .get("alice"),
            Some(&std::time::Duration::from_secs(4))
        );
        let revision = app.world().resource::<crate::ui::UiModels>().revision();
        assert_eq!(
            cursor
                .read(
                    app.world()
                        .resource::<Messages<bevy::window::RequestRedraw>>()
                )
                .count(),
            1
        );
        let modal = app.world_mut().spawn(ScenePausePolicy(true)).id();
        app.world_mut()
            .resource_mut::<crate::ui::ScreenUiState>()
            .active_root = Some(modal);
        for _ in 0..10 {
            app.update();
            assert_eq!(
                app.world().resource::<crate::ui::UiModels>().revision(),
                revision
            );
            assert_eq!(
                cursor
                    .read(
                        app.world()
                            .resource::<Messages<bevy::window::RequestRedraw>>()
                    )
                    .count(),
                0
            );
        }
        app.world_mut()
            .resource_mut::<crate::ui::ScreenUiState>()
            .active_root = None;
        app.update();
        assert_eq!(
            cursor
                .read(
                    app.world()
                        .resource::<Messages<bevy::window::RequestRedraw>>()
                )
                .count(),
            1
        );
        let mut runtime = app.world_mut().resource_mut::<ScriptRuntimeState>();
        let story = runtime.story_mut().expect("live story");
        story.resume(hiraku_script::Value::Unit).expect("advance");
        loop {
            match story.step().expect("step") {
                Some(StoryRuntimeEvent::Effect(crate::script::capabilities::StoryEffect::Log(
                    value,
                ))) => {
                    assert_eq!(value.parse::<f64>().expect("remaining"), 3.0);
                    break;
                }
                Some(_) => (),
                None => panic!("expected remaining time"),
            }
        }
        runtime.take_story();
        drop(runtime);
        app.update();
        assert!(
            app.world()
                .resource::<crate::ui::UiModels>()
                .countdowns
                .is_empty()
        );
    }
    #[test]
    fn pause_scope_survives_a_child_screen_without_pausing_host_time() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Time<SceneClock>>()
            .init_resource::<crate::ui::ScreenUiState>()
            .add_systems(Update, advance);
        let owner = app.world_mut().spawn(ScenePausePolicy(true)).id();
        let child = app.world_mut().spawn(ScenePausePolicy(false)).id();
        {
            let mut screens = app.world_mut().resource_mut::<crate::ui::ScreenUiState>();
            screens.stack.push((owner, None));
            screens.active_root = Some(child);
        }
        let delta = std::time::Duration::from_millis(16);
        app.world_mut().resource_mut::<Time>().advance_by(delta);
        app.update();
        assert!(app.world().resource::<Time<SceneClock>>().context().paused);
        assert_eq!(app.world().resource::<Time>().delta(), delta);
        app.world_mut()
            .resource_mut::<crate::ui::ScreenUiState>()
            .stack
            .clear();
        app.update();
        assert_eq!(app.world().resource::<Time<SceneClock>>().delta(), delta);
    }
}
