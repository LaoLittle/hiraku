use crate::scene::{ActiveVoice, AnimationState, AudioCatalog, AudioPlayer, AudioSink, AudioSinkPlayback, AudioSource, PreludeLoopAudio, SceneSharedState, StageState, UserSettings, VoiceState, Volume, tween_fraction};
use bevy::prelude::*;
use crate::audio::tempo::{VoiceAudio, VoiceTempo};

#[derive(Component, Clone)]
pub(crate) struct BgmChannel {
    pub(crate) path: String,
    pub(crate) volume: f32,
    pub(crate) looped: bool,
}

/// The effect owning the current explicit main-score gain ramp. Playback
/// entrance/exit fades are not reconnected as volume operations.
#[derive(Component)]
pub(super) struct MainBgmGain(pub(super) Option<crate::script::story::EffectInstanceId>);

/// Holds both file handles until the continuous prelude/loop source can be built.
#[derive(Component)]
pub(crate) struct BgmPrelude {
    pub(crate) prelude_audio: Handle<AudioSource>,
    pub(crate) loop_audio: Handle<AudioSource>,
    pub(crate) start_volume: f32,
    pub(crate) looped: bool,
}

#[derive(Component)]
pub(crate) struct AudioFade {
    pub(crate) from: f32,
    pub(crate) to: f32,
    pub(crate) timer: Timer,
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
}

impl AudioFade {
    pub(crate) fn value(&self) -> f32 {
        self.from + (self.to - self.from) * tween_fraction(&self.timer)
    }

    fn advance(&mut self, delta: std::time::Duration, animations: &mut AnimationState) -> f32 {
        self.timer.tick(delta);
        if self.timer.is_finished() && let Some(id) = self.animation_id.take() {
            animations.completed.insert(id);
        }
        self.value()
    }
}

/// Playback entrance/exit, independent of the channel's live authored gain.
#[derive(Component)]
pub(crate) struct SfxEnvelope(pub(crate) AudioFade);

/// One channel command may own several independent fades. Its public token
/// completes only after every captured instance settles.
#[derive(Component)]
pub(crate) struct AudioFadeGroup {
    pub(crate) token: crate::script::story::AnimationId,
    pub(crate) members: Vec<(Entity, crate::script::story::AnimationId)>,
}

#[derive(Component)]
pub(crate) struct VoiceChannel {
    #[allow(dead_code)]
    pub(crate) path: String,
    pub(crate) volume: f32,
    pub(crate) character: Option<String>,
}

#[derive(Component)]
pub(crate) struct PendingVoice(pub(crate) Handle<AudioSource>);

pub(crate) fn prepare_voices(
    mut commands: Commands, files: Res<Assets<AudioSource>>, mut audio: ResMut<Assets<VoiceAudio>>,
    voices: Query<(Entity, &PendingVoice, &VoiceTempo)>,
) {
    for (entity, pending, tempo) in &voices {
        if let Some(file) = files.get(&pending.0) {
            let source = audio.add(VoiceAudio { file: file.clone(), tempo: tempo.clone() });
            commands.entity(entity).try_insert(bevy::audio::AudioPlayer(source)).try_remove::<PendingVoice>();
        }
    }
}

pub(crate) struct BgmDuck {
    pub(crate) level: f32,
    start: f32,
    target: f32,
    elapsed: f32,
}
impl Default for BgmDuck {
    fn default() -> Self { Self { level: 1.0, start: 1.0, target: 1.0, elapsed: 0.3 } }
}
impl BgmDuck {
    fn advance(&mut self, target: f32, seconds: f32) {
        if self.target != target {
            self.start = self.level;
            self.target = target;
            self.elapsed = 0.0;
        }
        self.elapsed = (self.elapsed + seconds).min(0.3);
        self.level = if self.elapsed >= 0.3 { target } else {
            self.start + (target - self.start) * (self.elapsed / 0.3)
        };
    }
}

pub(crate) fn update_bgm_duck(
    time: Res<Time<Real>>, settings: Res<UserSettings>, mut voices: ResMut<VoiceState>,
    dialogue: Option<Res<crate::scene::DialogueState>>, sinks: Query<&AudioSink, With<VoiceChannel>>,
    mut redraw: crate::redraw::Redraw,
) {
    let speaking = settings.duck_bgm && (dialogue.as_deref().is_some_and(|d| d.speech.playing)
        || sinks.iter().any(|s| !s.empty() && !s.is_paused()));
    let target = if speaking { settings.duck_bgm_level } else { 1.0 };
    if voices.duck.level != target || voices.duck.target != target {
        voices.duck.advance(target, time.delta_secs());
        redraw.request();
    }
}

/// UI narration replaces only the preceding guide, never the story's voice or wait token.
#[derive(Component)]
pub(crate) struct GuideChannel;

#[derive(Component)]
pub(crate) struct SfxChannel {
    pub(crate) volume: f32,
}

#[derive(Component)]
pub(crate) struct NamedSfxChannel(pub(crate) String);

#[derive(Component)]
pub(crate) struct StopSoundAfterFade;

#[derive(Component)]
pub(crate) struct SfxCompletion {
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
}

/// Playback owns its ECS entity. There are no threads/channels or blocking
/// waits here; task joins observe completion through the animation tracker.
pub(crate) fn poll_sfx_playback(
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut animations: ResMut<AnimationState>,
    sounds: Query<(Entity, &AudioPlayer, Option<&AudioSink>, &SfxCompletion, Option<&AudioFade>, Option<&SfxEnvelope>)>,
) {
    if !sounds.is_empty() {
        redraw.request();
    }
    for (entity, player, sink, completion, fade, envelope) in &sounds {
        let failed = matches!(
            asset_server.get_load_state(player.0.id()),
            Some(bevy::asset::LoadState::Failed(_))
        );
        if failed || sink.is_some_and(|sink| sink.empty()) {
            if let Some(id) = &completion.animation_id {
                animations.completed.insert(*id);
            }
            if let Some(id) = fade.and_then(|fade| fade.animation_id.as_ref()) {
                animations.completed.insert(*id);
            }
            if let Some(id) = envelope.and_then(|e| e.0.animation_id) {
                animations.completed.insert(id);
            }
            commands.entity(entity).try_despawn();
        }
    }
}

pub(crate) fn poll_bgm_playback(
    mut commands: Commands,
    mut stage: ResMut<StageState>,
    mut shared_state: ResMut<SceneSharedState>,
    mut animations: ResMut<AnimationState>,
    asset_server: Res<AssetServer>,
    tracks: Query<(Entity, &BgmChannel, Option<&AudioSink>, Option<&AudioPlayer>, Option<&BgmPrelude>, Option<&AudioFade>)>,
) {
    for (entity, track, sink, player, prelude, fade) in &tracks {
        let failed = |handle: &Handle<AudioSource>| matches!(asset_server.get_load_state(handle.id()), Some(bevy::asset::LoadState::Failed(_)));
        let failed = player.is_some_and(|player| failed(&player.0))
            || prelude.is_some_and(|prelude| failed(&prelude.prelude_audio) || failed(&prelude.loop_audio));
        if failed || (!track.looped && sink.is_some_and(AudioSinkPlayback::empty)) {
            if let Some(id) = fade.and_then(|fade| fade.animation_id.as_ref()) {
                animations.completed.insert(*id);
            }
            if stage.bgm == Some(entity) {
                stage.bgm = None;
                shared_state.0.bgm = None;
            }
            let name = stage
                .music_channels
                .iter()
                .find_map(|(name, active)| (*active == entity).then(|| name.clone()));
            if let Some(name) = name {
                stage.music_channels.remove(&name);
                shared_state.0.music_channels.remove(&name);
            }
            commands.entity(entity).try_despawn();
        }
    }
}

pub(crate) fn animate_audio_fades(
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
    time: crate::scene::playback::StoryTime,
    settings: Res<UserSettings>,
    voices: Option<Res<VoiceState>>,
    mut animations: ResMut<AnimationState>,
    groups: Query<(Entity, &AudioFadeGroup)>,
    mut sources: Query<(
        Entity,
        Option<&mut AudioSink>,
        Option<&mut AudioFade>,
        Option<&mut SfxEnvelope>,
        Option<&BgmChannel>,
        Option<&VoiceChannel>,
        Option<&SfxChannel>,
        Option<&StopSoundAfterFade>,
        Option<&SfxCompletion>,
    ), Or<(With<AudioFade>, With<SfxEnvelope>)>>,
) {
    if !sources.is_empty() || !groups.is_empty() {
        redraw.request();
    }
    for (entity, sink, mut fade, mut envelope, bgm, voice, sfx, stop, completion) in &mut sources {
        let Some(mut sink) = sink else {
            // Asset loading is asynchronous. The fade starts with audible playback, not while
            // the source is still waiting to be decoded.
            continue;
        };
        let gain = fade.as_mut().map_or_else(
            || sfx.map_or(1.0, |sound| sound.volume),
            |gain| gain.advance(time.delta(), &mut animations),
        );
        // The playback transition follows scene time, not skip acceleration.
        let level = envelope.as_mut().map_or(1.0, |e| e.0.advance(time.scene_delta(), &mut animations));
        let channel = if bgm.is_some() {
            settings.bgm_gain(voices.as_deref().map_or(1.0, |v| v.duck.level))
        } else if voice.is_some() {
            settings.voice_gain()
        } else if sfx.is_some() {
            settings.sfx_gain()
        } else {
            1.0
        };
        sink.set_volume(Volume::Linear(apply_volume_setting(
            gain * level,
            channel,
        )));

        let gain_done = fade.as_ref().is_some_and(|f| f.timer.is_finished());
        let envelope_done = envelope.as_ref().is_some_and(|e| e.0.timer.is_finished());
        if gain_done { commands.entity(entity).try_remove::<(AudioFade, MainBgmGain)>(); }
        if envelope_done { commands.entity(entity).try_remove::<SfxEnvelope>(); }
        if stop.is_some() && (envelope_done || (envelope.is_none() && gain_done)) {
            if let Some(id) = completion.and_then(|c| c.animation_id) {
                animations.completed.insert(id);
            }
            if let Some(id) = fade.and_then(|f| f.animation_id) {
                animations.completed.insert(id);
            }
            commands.entity(entity).try_despawn();
        }
    }
    for (entity, group) in &groups {
        if group.members.iter().all(|(entity, id)| animations.completed.contains(id)
            || sources.get(*entity).map_or(true, |source|
                source.2.and_then(|f| f.animation_id) != Some(*id)
                    && source.3.and_then(|e| e.0.animation_id) != Some(*id))) {
            animations.completed.insert(group.token);
            commands.entity(entity).try_despawn();
        }
    }
}

/// Waits until both files are cached, then starts one decoder with no ECS boundary switch.
pub(crate) fn prepare_bgm_preludes(
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
    file_audio: Res<Assets<AudioSource>>,
    mut prelude_loop_audio: ResMut<Assets<PreludeLoopAudio>>,
    preludes: Query<(Entity, &BgmPrelude)>,
) {
    if !preludes.is_empty() {
        redraw.request();
    }
    for (entity, prelude) in &preludes {
        let Some(prelude_source) = file_audio.get(&prelude.prelude_audio) else {
            continue;
        };
        let Some(loop_source) = file_audio.get(&prelude.loop_audio) else {
            continue;
        };

        let audio = prelude_loop_audio.add(PreludeLoopAudio::new(
            prelude_source.clone(),
            loop_source.clone(),
            prelude.looped,
        ));
        commands
            .entity(entity)
            .insert((
                bevy::audio::AudioPlayer(audio),
                PlaybackSettings::ONCE.with_volume(Volume::Linear(prelude.start_volume)),
            ))
            .try_remove::<BgmPrelude>();
    }
}

pub(crate) fn reconcile_restored_bgm(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    audio: Res<AudioCatalog>,
    user_settings: Res<UserSettings>,
    voices: Option<Res<VoiceState>>,
    pacing: Option<Res<super::playback::FastForward>>,
    tracks: Query<&BgmChannel>,
    mut stage: ResMut<StageState>,
) {
    if pacing.as_deref().is_some_and(|p| p.text_only) { return; }
    super::command_runtime::release_skipped_music(&mut commands, &mut stage, &tracks);
    let mut restored: Vec<_> = std::mem::take(&mut stage.pending_music_restore)
        .into_iter()
        .map(|(name, snapshot)| (Some(name), snapshot))
        .collect();
    if let Some(snapshot) = stage.pending_bgm_restore.take() {
        restored.push((None, snapshot));
    }
    for (channel, snapshot) in restored {
        let gain = if channel.is_none() { stage.pending_bgm_gain.take() } else { None };
        let gain = gain.map(|(saved, done)| {
            let mut fade = saved.restore();
            fade.animation_id = done;
            (fade, MainBgmGain(saved.owner))
        });
        let playback_volume = apply_volume_setting(
            gain.as_ref().map_or(snapshot.volume, |(fade, _)| fade.value()),
            user_settings.bgm_gain(voices.as_deref().map_or(1.0, |v| v.duck.level)),
        );
        let loop_audio = asset_server.load(snapshot.path.clone());
        let entity = if let Some(prelude) = audio
            .resolve_music_path(&snapshot.path)
            .and_then(|definition| definition.prelude.as_ref())
        {
            commands
                .spawn((
                    BgmChannel {
                        path: snapshot.path,
                        volume: snapshot.volume,
                        looped: snapshot.looped,
                    },
                    BgmPrelude {
                        prelude_audio: asset_server.load(prelude.clone()),
                        loop_audio,
                        start_volume: playback_volume,
                        looped: snapshot.looped,
                    },
                ))
                .id()
        } else {
            commands
                .spawn((
                    BgmChannel {
                        path: snapshot.path,
                        volume: snapshot.volume,
                        looped: snapshot.looped,
                    },
                    bevy::audio::AudioPlayer::<AudioSource>(loop_audio),
                    (if snapshot.looped {
                        PlaybackSettings::LOOP
                    } else {
                        PlaybackSettings::ONCE
                    })
                    .with_volume(Volume::Linear(playback_volume)),
                ))
                .id()
        };
        if let Some(gain) = gain { commands.entity(entity).insert(gain); }
        if let Some(channel) = channel {
            stage.music_channels.insert(channel, entity);
        } else {
            stage.bgm = Some(entity);
        }
    }
}

pub(crate) fn apply_live_audio_settings(
    settings: Res<UserSettings>,
    voices: Option<Res<VoiceState>>,
    mut last_duck: Local<f32>,
    mut sources: Query<(
        &mut PlaybackSettings, Option<&mut AudioSink>, Option<&BgmChannel>,
        Option<&VoiceChannel>, Option<&SfxChannel>, Has<GuideChannel>,
        Has<hiraku_video::MovieAudioTrack>, Option<&AudioFade>, Option<&SfxEnvelope>,
        Option<&VoiceTempo>,
    ), Or<(With<BgmChannel>, With<VoiceChannel>, With<SfxChannel>, With<GuideChannel>, With<hiraku_video::MovieAudioTrack>)>>,
) {
    let duck = voices.as_deref().map_or(1.0, |v| v.duck.level);
    let duck_changed = *last_duck != duck;
    *last_duck = duck;
    for (mut pending, mut sink, bgm, voice, sfx, guide, movie, fade, envelope, tempo) in &mut sources {
        if !settings.is_changed() && !(duck_changed && bgm.is_some()) && !pending.is_added()
            && !sink.as_ref().is_some_and(|s| s.is_added()) {
            continue;
        }
        let (authored, gain) = if let Some(bgm) = bgm {
            (bgm.volume, settings.bgm_gain(duck))
        } else if let Some(voice) = voice {
            if let Some(tempo) = tempo { tempo.set(settings.voice_speed); }
            (voice.volume, settings.voice_gain_for(voice.character.as_deref()))
        } else if let Some(sfx) = sfx {
            (sfx.volume, settings.sfx_gain())
        } else if guide {
            (1.0, settings.guide_gain())
        } else if movie {
            (1.0, settings.movie_gain())
        } else {
            continue;
        };
        let volume = fade.map_or(authored, AudioFade::value) * envelope.map_or(1.0, |e| e.0.value());
        pending.volume = Volume::Linear(apply_volume_setting(volume, gain));
        if let Some(sink) = &mut sink { sink.set_volume(pending.volume); }
    }
}

pub(super) fn apply_volume_setting(volume: f32, setting: f32) -> f32 {
    (volume * setting).clamp(0.0, 1.0)
}

pub(super) fn finish_active_voice(
    commands: &mut Commands,
    animations: &mut AnimationState,
    voice_state: &mut VoiceState,
) {
    let Some(active) = voice_state.active.take() else {
        return;
    };
    finish_voice(commands, animations, active);
}

pub(super) fn finish_all_voices(
    commands: &mut Commands,
    animations: &mut AnimationState,
    voice_state: &mut VoiceState,
) {
    finish_active_voice(commands, animations, voice_state);
    let concurrent = std::mem::take(&mut voice_state.concurrent);
    for active in concurrent.into_values() {
        finish_voice(commands, animations, active);
    }
}

pub(super) fn finish_voice(
    commands: &mut Commands,
    animations: &mut AnimationState,
    mut active: ActiveVoice,
) {
    commands.entity(active.entity).try_despawn();
    if let Some(animation_id) = active.animation_id.take() {
        animations.completed.insert(animation_id);
    }
}

pub(crate) fn poll_voice_playback(
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
    mut animations: ResMut<AnimationState>,
    mut voice_state: ResMut<VoiceState>,
    sinks: Query<&AudioSink>,
    players: Query<&PendingVoice>,
    assets: Res<AssetServer>,
) {
    if voice_state.active.is_some() || !voice_state.concurrent.is_empty() {
        redraw.request();
    }
    let finished = |entity| {
        sinks.get(entity).is_ok_and(|sink| sink.empty())
            || players.get(entity).is_ok_and(|player| {
                matches!(
                    assets.get_load_state(player.0.id()),
                    Some(bevy::asset::LoadState::Failed(_))
                )
            })
    };
    let exclusive_finished = voice_state
        .active
        .as_ref()
        .is_some_and(|active| finished(active.entity));
    if exclusive_finished {
        finish_active_voice(&mut commands, &mut animations, &mut voice_state);
    }

    let completed = voice_state
        .concurrent
        .keys()
        .copied()
        .filter(|entity| finished(*entity))
        .collect::<Vec<_>>();
    for entity in completed {
        if let Some(active) = voice_state.concurrent.remove(&entity) {
            finish_voice(&mut commands, &mut animations, active);
        }
    }
}

#[cfg(test)]
mod duck_tests {
    use super::BgmDuck;

    #[test]
    fn release_and_replay_reverse_from_the_current_mix_level() {
        let mut duck = BgmDuck::default();
        duck.advance(0.5, 0.15);
        assert_eq!(duck.level, 0.75);
        duck.advance(1.0, 0.15);
        assert_eq!(duck.level, 0.875);
        duck.advance(0.5, 0.3);
        assert_eq!(duck.level, 0.5);
        duck.advance(1.0, 0.3);
        assert_eq!(duck.level, 1.0);
    }
}
