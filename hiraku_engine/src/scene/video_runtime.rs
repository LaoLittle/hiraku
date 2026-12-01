use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use bevy::prelude::*;
use hiraku_video::{VideoAsset, VideoEvent, VideoHeldFrameState, VideoPlaybackId, VideoPlayer};
use serde::{Deserialize, Serialize};
use crate::script::{story::{EffectInstanceId, ScriptRequestId, ScriptResponse, ScriptResponseMessage, ScriptRuntimeState, VideoCommand}};

/// Completed media remains scene presentation even after its operation settles.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MovieSnapshot {
    pub(crate) path: String,
    pub(crate) layout: hiraku_video::AlphaLayout,
    pub(crate) position: Duration,
    pub(crate) exit_remaining: Option<Duration>,
    pub(crate) exit_opacity: f32,
    pub(crate) movie_instance: Option<EffectInstanceId>,
    pub(crate) movie_operation: Option<u64>,
    pub(crate) exit_instances: Vec<EffectInstanceId>,
}
impl MovieSnapshot {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.path.trim().is_empty() { return Err("saved movie path must not be empty".into()); }
        if !self.exit_opacity.is_finite() || !(0.0..=1.0).contains(&self.exit_opacity) {
            return Err("saved movie opacity must be finite and within 0..1".into());
        }
        Ok(())
    }
}
struct MovieSource {
    path: String,
    layout: hiraku_video::AlphaLayout,
    instance: Option<EffectInstanceId>,
    operation: Option<u64>,
    exit_instances: Vec<EffectInstanceId>,
}
#[derive(Resource, Default)]
pub(crate) struct PendingMovieWaits {
    requests: BTreeMap<VideoPlaybackId, ScriptRequestId>,
    playbacks: BTreeSet<VideoPlaybackId>,
    held: BTreeSet<VideoPlaybackId>,
    stops: BTreeMap<ScriptRequestId, BTreeSet<VideoPlaybackId>>,
    sources: BTreeMap<VideoPlaybackId, MovieSource>,
    restored: Vec<MovieSnapshot>,
}
impl PendingMovieWaits {
    /// Compare borrowed source/frame values before allocating a new saved revision.
    pub(crate) fn snapshots_match(&self, player: &VideoPlayer, saved: &[MovieSnapshot]) -> bool {
        let mut saved = saved.iter();
        for (&id, source) in &self.sources {
            let Some(frame) = player.held_frame_state(id) else { continue };
            let Some(snapshot) = saved.next() else { return false };
            if snapshot.path != source.path
                || snapshot.layout != source.layout
                || snapshot.position != frame.position
                || snapshot.exit_remaining != frame.exit_remaining
                || snapshot.exit_opacity != frame.opacity
                || snapshot.movie_instance != source.instance
                || snapshot.movie_operation != source.operation
                || if frame.exit_remaining.is_some() {
                    snapshot.exit_instances != source.exit_instances
                } else {
                    !snapshot.exit_instances.is_empty()
                }
            {
                return false;
            }
        }
        saved.next().is_none()
    }
    pub(crate) fn snapshots(&self, player: &VideoPlayer) -> Vec<MovieSnapshot> {
        self.sources.iter().filter_map(|(&id, source)| {
            let frame = player.held_frame_state(id)?;
            Some(MovieSnapshot {
                path: source.path.clone(), layout: source.layout, position: frame.position,
                exit_remaining: frame.exit_remaining, exit_opacity: frame.opacity,
                movie_instance: source.instance,
                movie_operation: source.operation,
                exit_instances: if frame.exit_remaining.is_some() { source.exit_instances.clone() } else { Vec::new() },
            })
        }).collect()
    }
    fn materialize_restored(&mut self, assets: &AssetServer, player: &mut VideoPlayer) -> Result<(), String> {
        for saved in std::mem::take(&mut self.restored) {
            saved.validate()?;
            let layout = saved.layout;
            let asset: Handle<VideoAsset> = assets.load_builder()
                .with_settings(move |settings: &mut hiraku_video::VideoLoaderSettings| settings.layout = layout)
                .load(saved.path.clone());
            let id = player.restore_held_frame(asset, VideoHeldFrameState {
                position: saved.position, exit_remaining: saved.exit_remaining, opacity: saved.exit_opacity,
            }).map_err(str::to_owned)?;
            self.playbacks.insert(id);
            self.held.insert(id);
            self.sources.insert(id, MovieSource { path: saved.path, layout, instance: saved.movie_instance, operation: saved.movie_operation, exit_instances: saved.exit_instances });
        }
        Ok(())
    }
    pub(crate) fn cancel(&mut self, player: &mut VideoPlayer) {
        for playback in std::mem::take(&mut self.playbacks) { player.cancel(playback); }
        self.requests.clear(); self.held.clear(); self.stops.clear(); self.sources.clear(); self.restored.clear();
    }
    pub(crate) fn cancel_request(&mut self, request: ScriptRequestId, player: &mut VideoPlayer) {
        let playback = self.requests.iter().find_map(|(&id, &owner)| (owner == request).then_some(id));
        if let Some(id) = playback { self.requests.remove(&id); player.cancel(id); }
        if let Some(playbacks) = self.stops.remove(&request) { for id in playbacks { player.cancel(id); } }
    }
    pub(crate) fn is_waiting(&self, runtime: &ScriptRuntimeState) -> bool {
        self.requests.values().chain(self.stops.keys()).any(|&request| runtime.is_foreground_effect_request(request))
    }
    fn stop(&mut self, player: &mut VideoPlayer, duration: Duration, done: Option<ScriptRequestId>, instance: Option<EffectInstanceId>, target: Option<u64>) {
        let claimed: BTreeSet<_> = instance.into_iter().flat_map(|instance| self.sources.iter()
            .filter_map(move |(&id, source)| (source.exit_instances.contains(&instance)
                && target.map_or(true, |target| source.operation == Some(target))).then_some(id))).collect();
        let targets = if !claimed.is_empty() { claimed }
            else if let Some(target) = target {
                self.sources.iter().filter_map(|(&id, source)| (source.operation == Some(target)).then_some(id)).collect()
            } else { self.playbacks.clone() };
        for &id in &targets {
            let source = self.sources.get_mut(&id);
            let resumed = source.as_ref().is_some_and(|source| instance.is_some_and(|instance| source.exit_instances.contains(&instance)));
            if !resumed { player.stop(id, duration); }
            if let (Some(source), Some(instance)) = (source, instance) {
                if !source.exit_instances.contains(&instance) { source.exit_instances.push(instance); }
            }
        }
        if let Some(done) = done { self.stops.insert(done, targets); }
    }
}

/// Queue through the same ordered World command stream as scene restoration.
/// A Stop in the same batch must see media materialized by the preceding restore.
pub(super) fn dispatch_video_command(command: VideoCommand, commands: &mut Commands) {
    commands.queue(move |world: &mut World| movie_command_world(world, Some(command)));
}
pub(crate) fn restore_movies(commands: &mut Commands, movies: Vec<MovieSnapshot>) {
    commands.queue(move |world: &mut World| {
        world.resource_scope(|world, mut player: Mut<VideoPlayer>| {
            let mut waits = world.resource_mut::<PendingMovieWaits>();
            waits.cancel(&mut player);
            waits.restored = movies;
        });
        movie_command_world(world, None);
    });
}
fn movie_command_world(world: &mut World, command: Option<VideoCommand>) {
    let result = world.resource_scope(|world, mut player: Mut<VideoPlayer>| {
        world.resource_scope(|world, mut waits: Mut<PendingMovieWaits>| -> Result<Option<ScriptRequestId>, String> {
            let assets = world.resource::<AssetServer>();
            waits.materialize_restored(assets, &mut player)?;
            match command {
                None => (),
                Some(VideoCommand::Play { path, layout, done, hold_frame, instance, operation }) => {
                    let claimed = instance.and_then(|instance| waits.sources.iter()
                        .find_map(|(&id, source)| (source.instance == Some(instance)).then_some(id)));
                    if let Some(id) = claimed {
                        if let Some(done) = done {
                            if matches!(player.state(id), Some(hiraku_video::VideoPlaybackState::Finished | hiraku_video::VideoPlaybackState::Skipped)) {
                                return Ok(Some(done));
                            }
                            waits.requests.insert(id, done);
                        }
                    } else {
                        let asset: Handle<VideoAsset> = assets.load_builder()
                            .with_settings(move |settings: &mut hiraku_video::VideoLoaderSettings| settings.layout = layout).load(path.clone());
                        let id = if done.is_some() { player.play(asset) } else { player.play_under_ui(asset) };
                        if !player.set_hold_frame(id, hold_frame) { return Err("new movie refused hold-frame configuration".into()); }
                        waits.playbacks.insert(id);
                        if hold_frame { waits.held.insert(id); }
                        if let Some(done) = done { waits.requests.insert(id, done); }
                        waits.sources.insert(id, MovieSource { path, layout, instance, operation: (operation != 0).then_some(operation), exit_instances: Vec::new() });
                    }
                }
                Some(VideoCommand::Stop { duration, done, instance, target }) => waits.stop(&mut player, duration, done, instance, target),
            }
            Ok(None)
        })
    });
    match result {
        Ok(Some(request)) if world.resource::<ScriptRuntimeState>().owns_request(request) => {
            world.write_message(ScriptResponseMessage { request, response: ScriptResponse::Continue });
        }
        Ok(_) => (),
        Err(error) => {
            world.resource_scope(|world, mut player: Mut<VideoPlayer>| world.resource_mut::<PendingMovieWaits>().cancel(&mut player));
            world.resource_mut::<ScriptRuntimeState>().fail(format!("movie restoration failed: {error}"));
            world.resource_mut::<super::command_runtime::PendingScriptCommands>().discard_failed_story_commands();
        }
    }
}
pub(crate) fn sync_movie_clock(
    clock: Res<Time<super::clock::SceneClock>>, waits: Res<PendingMovieWaits>,
    pictures: Query<&super::video_pictures::VideoPicture>, mut player: ResMut<VideoPlayer>,
    pacing: Res<super::playback::FastForward>, runtime: Res<ScriptRuntimeState>, shared: Res<crate::state::SceneSharedState>,
    owners: Res<super::effect_wait::SceneEffectOwners>, effects: Query<&super::effect_wait::SceneEffectWait>,
    choice: Res<super::SceneChoiceState>, screens: Res<super::ScreenUiState>, focus: Res<crate::input::HirakuTextFocus>,
) {
    for &id in &waits.playbacks { player.set_suspended(id, clock.context().paused); }
    for picture in &pictures { player.set_suspended(picture.playback, clock.context().paused); }
    let mode = &shared.0.input_mode;
    if !pacing.active || pacing.capturing_world || pacing.duration_scale == 1.0 || clock.context().paused
        || !mode.enabled || !mode.permissions.fast_forward || !mode.permissions.skip_movie
        || choice.waiting.is_some() || screens.interface_hidden || screens.active_root.is_some()
        || screens.pending_root.is_some() || focus.0.is_some()
    { return; }
    for (&id, &request) in &waits.requests {
        if runtime.is_foreground_effect_request(request) { player.pace_frame(id, pacing.duration_scale); }
    }
    for (&request, ids) in &waits.stops {
        if runtime.is_foreground_effect_request(request) {
            for &id in ids { player.pace_frame(id, pacing.duration_scale); }
        }
    }
    if !pictures.is_empty() {
        super::video_pictures::pace_joined_shows(pacing.duration_scale, &mut player, &runtime, &shared, &owners, &effects, &pictures);
    }
}
pub(crate) fn complete_movie_waits(
    mut events: MessageReader<VideoEvent>, mut waits: ResMut<PendingMovieWaits>,
    mut runtime: ResMut<ScriptRuntimeState>, mut pending: ResMut<super::command_runtime::PendingScriptCommands>,
    mut responses: MessageWriter<ScriptResponseMessage>,
) {
    for event in events.read() {
        let (id, release) = match event {
            VideoEvent::Started { .. } => continue,
            VideoEvent::Finished { id } | VideoEvent::Skipped { id } => (*id, !waits.held.contains(id)),
            VideoEvent::Stopped { id } => (*id, true),
            VideoEvent::Failed { id, error } => {
                let owned = waits.playbacks.remove(id) || waits.requests.get(id).is_some_and(|request| runtime.owns_request(*request));
                waits.requests.remove(id); waits.held.remove(id); waits.sources.remove(id);
                for targets in waits.stops.values_mut() { targets.remove(id); }
                if owned { runtime.fail(format!("movie playback failed: {error}")); pending.discard_failed_story_commands(); }
                continue;
            }
        };
        if let Some(request) = waits.requests.remove(&id) && runtime.owns_request(request) {
            responses.write(ScriptResponseMessage { request, response: ScriptResponse::Continue });
        }
        if release {
            waits.playbacks.remove(&id); waits.held.remove(&id); waits.sources.remove(&id);
            for targets in waits.stops.values_mut() { targets.remove(&id); }
        }
    }
    waits.stops.retain(|&request, targets| {
        if targets.is_empty() {
            if runtime.owns_request(request) { responses.write(ScriptResponseMessage { request, response: ScriptResponse::Continue }); }
            false
        } else { runtime.owns_request(request) }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn natural_end_and_skip_retain_owned_frame_until_explicit_stop() {
        let mut app = App::new();
        app.init_resource::<PendingMovieWaits>().init_resource::<ScriptRuntimeState>()
            .init_resource::<crate::scene::command_runtime::PendingScriptCommands>()
            .add_message::<VideoEvent>().add_message::<ScriptResponseMessage>().add_systems(Update, complete_movie_waits);
        for (id, event) in [(VideoPlaybackId(1), VideoEvent::Finished { id: VideoPlaybackId(1) }), (VideoPlaybackId(2), VideoEvent::Skipped { id: VideoPlaybackId(2) })] {
            let mut waits = app.world_mut().resource_mut::<PendingMovieWaits>();
            waits.playbacks.insert(id); waits.held.insert(id);
            app.world_mut().write_message(event); app.update();
            assert!(app.world().resource::<PendingMovieWaits>().playbacks.contains(&id));
            app.world_mut().write_message(VideoEvent::Stopped { id }); app.update();
            assert!(!app.world().resource::<PendingMovieWaits>().playbacks.contains(&id));
        }
    }
    #[test]
    fn request_cancellation_targets_only_its_exact_playback_instance() {
        let mut player = VideoPlayer::default();
        let first = player.play(Handle::default()); let second = player.play(Handle::default());
        let mut waits = PendingMovieWaits::default();
        waits.playbacks.extend([first, second]); waits.requests.insert(first, ScriptRequestId(1)); waits.requests.insert(second, ScriptRequestId(2));
        waits.cancel_request(ScriptRequestId(1), &mut player);
        assert!(!waits.requests.contains_key(&first)); assert_eq!(waits.requests[&second], ScriptRequestId(2));
        assert_eq!(player.state(second), Some(&hiraku_video::VideoPlaybackState::Loading));
    }
}

#[cfg(test)]
mod restoration_tests {
    use super::*;

    #[test]
    fn completed_movie_presentation_and_exit_owners_round_trip_before_decoder_readiness() {
        let mut player = VideoPlayer::default();
        let frame = VideoHeldFrameState { position: Duration::from_millis(1250), exit_remaining: Some(Duration::from_nanos(7)), opacity: 0.25 };
        let code = crate::script::story::compile_story_bytecode("movies.hks", "movie(\"clip\")\nmovie.stop().time(1s)\nmovie(\"other\")").unwrap();
        let mut runtime = crate::script::story::StoryRuntime::new(code).unwrap();
        let mut effect = || match runtime.step().unwrap() {
            Some(crate::script::story::StoryRuntimeEvent::TaskEffect { instance, effect, .. }) => (instance, effect),
            event => panic!("expected movie operation, got {event:?}"),
        };
        let (movie, movie_effect) = effect();
        let (exit, _) = effect();
        let (other, other_effect) = effect();
        let crate::script::capabilities::StoryEffect::MovieBackground { operation: movie_operation, .. } = movie_effect else { panic!("first movie") };
        let crate::script::capabilities::StoryEffect::MovieBackground { operation: other_operation, .. } = other_effect else { panic!("second movie") };
        let first = player.restore_held_frame(Handle::default(), frame).unwrap();
        let mut waits = PendingMovieWaits::default();
        waits.playbacks.insert(first); waits.held.insert(first);
        waits.sources.insert(first, MovieSource { path: "clip".into(), layout: hiraku_video::AlphaLayout::Vertical, instance: Some(movie), operation: Some(movie_operation), exit_instances: vec![exit] });
        let snapshots = waits.snapshots(&player);
        assert_eq!(snapshots.len(), 1);
        let bytes = hiraku_script::bhson::to_vec(&snapshots).unwrap();
        let decoded: Vec<MovieSnapshot> = hiraku_script::bhson::from_slice(&bytes).unwrap();
        assert_eq!(decoded, snapshots);
        assert_eq!(decoded[0].position, frame.position);
        assert_eq!(decoded[0].exit_remaining, frame.exit_remaining);
        assert_eq!(decoded[0].exit_opacity, frame.opacity);
        assert_eq!(decoded[0].movie_instance, Some(movie));
        assert_eq!(decoded[0].exit_instances, vec![exit]);
        // Rebinding an existing stop must capture only its saved targets, not a
        // second movie which was never owned by that stop operation.
        let second = player.restore_held_frame(Handle::default(), VideoHeldFrameState { exit_remaining: None, opacity: 1.0, ..frame }).unwrap();
        waits.playbacks.insert(second); waits.held.insert(second);
        waits.sources.insert(second, MovieSource { path: "other".into(), layout: hiraku_video::AlphaLayout::Vertical, instance: Some(other), operation: Some(other_operation), exit_instances: Vec::new() });
        waits.stop(&mut player, Duration::from_secs(90), Some(ScriptRequestId(9)), Some(exit), Some(movie_operation));
        assert_eq!(waits.stops[&ScriptRequestId(9)], BTreeSet::from([first]));
        assert_eq!(player.held_frame_state(first), Some(frame));
        waits.stop(&mut player, Duration::ZERO, Some(ScriptRequestId(10)), None, Some(other_operation));
        assert_eq!(waits.stops[&ScriptRequestId(10)], BTreeSet::from([second]));
        waits.stop(&mut player, Duration::ZERO, Some(ScriptRequestId(11)), None, Some(u64::MAX));
        assert!(waits.stops[&ScriptRequestId(11)].is_empty());
        assert_eq!(player.state(first), Some(&hiraku_video::VideoPlaybackState::Loading));
    }
}

#[cfg(test)]
mod foreground_policy_tests {
    use super::*;

    #[test]
    fn tracked_detached_movie_and_stop_do_not_gate_input_until_actually_awaited() {
        for (source, stopping) in [
            ("let playback = movie(\"clip\")\nlog(\"detached\")\nplayback.await()", false),
            ("let stop = movie.stop().time(1s)\nlog(\"detached\")\nstop.await()", true),
        ] {
            let code = crate::script::story::compile_story_bytecode("movie.hks", source).unwrap();
            let mut story = crate::script::story::StoryRuntime::new(code).unwrap();
            let Some(crate::script::story::StoryRuntimeEvent::TaskEffect { instance, .. }) = story.step().unwrap() else { panic!("movie effect") };
            let mut runtime = ScriptRuntimeState::default();
            runtime.start_story(story);
            let request = runtime.register_effect_request(instance).unwrap();
            let mut waits = PendingMovieWaits::default();
            if stopping { waits.stops.insert(request, BTreeSet::new()); }
            else { waits.requests.insert(VideoPlaybackId(1), request); }
            assert!(!waits.is_waiting(&runtime));
            assert!(matches!(runtime.story_mut().unwrap().step().unwrap(),
                Some(crate::script::story::StoryRuntimeEvent::Effect(crate::script::capabilities::StoryEffect::Log(_)))));
            assert!(!waits.is_waiting(&runtime));
            assert!(runtime.story_mut().unwrap().step().unwrap().is_none());
            assert!(waits.is_waiting(&runtime));
            runtime.story_mut().unwrap().complete_task_effect(instance).unwrap();
            assert!(!waits.is_waiting(&runtime));
        }
    }
}
