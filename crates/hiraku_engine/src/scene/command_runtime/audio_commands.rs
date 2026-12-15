use crate::scene::audio_runtime::{AudioFadeGroup, MainBgmGain, NamedSfxChannel, SfxChannel, SfxCompletion, SfxEnvelope, StopSoundAfterFade};
use crate::scene::command_runtime::{AnimationState, AudioCommand, SceneSharedState, StageState, UserSettings, VoiceState, finish_all_voices};
use bevy::prelude::*;
use std::time::Duration;
use crate::{scene::{audio_runtime::{AudioFade, BgmChannel, apply_volume_setting, BgmPrelude, finish_active_voice, VoiceChannel}, animation_runtime::tween_fraction, ActiveVoice}, script::story::{ScriptRequestId, VoicePlaybackMode}, state::AudioSnapshot};
use bevy::audio::Volume;
use crate::audio::EngineAudioSource as AudioSource;
use crate::scene::story_loops::{StoryLoop, reconnect_play};

fn discard_pending_gain(stage: &mut StageState, shared: &mut SceneSharedState, animations: &mut AnimationState) {
    if let Some((_, Some(token))) = stage.pending_bgm_gain.take() { animations.completed.insert(token); }
    shared.0.bgm_gain = None;
}

/// During text-only skip, keep playing the old score and fold commands into
/// the same logical music snapshots used by save/restore. No skipped clip
/// starts a decoder; only the score at the destination is reconciled.
pub(super) fn defer_skipped_music(command: AudioCommand, hold: bool, stage: &mut StageState,
    shared: &mut SceneSharedState, animations: &mut AnimationState) -> Option<AudioCommand> {
    let named = |stage: &StageState, name: &str| hold || stage.held_music.contains_key(name) || stage.pending_music_restore.contains_key(name);
    let main = hold || stage.held_bgm.is_some() || stage.pending_bgm_restore.is_some();
    match &command {
        AudioCommand::SetSfxChannelVolume { channel, volume, reconnect: false, .. } if named(stage, channel) => {
            if let Some(desired) = shared.0.music_channels.get_mut(channel) {
                if let Some(old) = stage.music_channels.remove(channel) { stage.held_music.insert(channel.clone(), old); }
                desired.volume = *volume;
                stage.pending_music_restore.insert(channel.clone(), desired.clone());
            }
            return Some(command); // The same name can address an independent SFX player.
        }
        AudioCommand::StopSfxChannel { channel, reconnect: false, .. }
        | AudioCommand::PlaySfx { channel: Some(channel), .. } if named(stage, channel) => {
            if let Some(old) = stage.music_channels.remove(channel) { stage.held_music.insert(channel.clone(), old); }
            stage.pending_music_restore.remove(channel);
            shared.0.music_channels.remove(channel);
            return Some(command);
        }
        _ => {}
    }
    match command {
        AudioCommand::SetBgmVolume { volume, owner, reconnect, animation_id, .. } if main => {
            if reconnect {
                if let Some((saved, token)) = &mut stage.pending_bgm_gain
                    && owner.is_some() && saved.owner == owner {
                    if !hold {
                        *token = animation_id;
                        return None;
                    }
                    discard_pending_gain(stage, shared, animations);
                }
            } else {
                discard_pending_gain(stage, shared, animations);
                if let Some(desired) = &mut shared.0.bgm {
                    if let Some(old) = stage.bgm.take() { stage.held_bgm = Some(old); }
                    desired.volume = volume;
                    stage.pending_bgm_restore.get_or_insert_with(|| desired.clone()).volume = volume;
                }
            }
            if let Some(id) = animation_id { animations.completed.insert(id); }
            None
        }
        AudioCommand::PlayBgm { channel, path, volume, looped, animation_id, .. }
            if channel.as_deref().map_or(main, |name| named(stage, name)) => {
            let desired = AudioSnapshot { path, volume, looped };
            if let Some(name) = channel {
                if let Some(old) = stage.music_channels.remove(&name) { stage.held_music.insert(name.clone(), old); }
                stage.pending_music_restore.insert(name.clone(), desired.clone());
                shared.0.music_channels.insert(name, desired);
            } else {
                discard_pending_gain(stage, shared, animations);
                if let Some(old) = stage.bgm.take() { stage.held_bgm = Some(old); }
                stage.pending_bgm_restore = Some(desired.clone());
                shared.0.bgm = Some(desired);
            }
            if let Some(id) = animation_id { animations.completed.insert(id); }
            None
        }
        AudioCommand::StopBgm { animation_id, .. } if main => {
            discard_pending_gain(stage, shared, animations);
            if let Some(old) = stage.bgm.take() { stage.held_bgm = Some(old); }
            stage.pending_bgm_restore = None;
            shared.0.bgm = None;
            if let Some(id) = animation_id { animations.completed.insert(id); }
            None
        }
        _ => Some(command),
    }
}

pub(in crate::scene) fn release_skipped_music(commands: &mut Commands, stage: &mut StageState, tracks: &Query<&BgmChannel>) {
    fn reuse(commands: &mut Commands, entity: Entity, tracks: &Query<&BgmChannel>, desired: Option<&AudioSnapshot>) -> bool {
        if let Some(desired) = desired && tracks.get(entity).is_ok_and(|track| track.path == desired.path && track.looped == desired.looped) {
            let volume = desired.volume;
            commands.queue(move |world: &mut World| retarget_music(world, entity, volume, None, None));
            return true;
        }
        retire_bgm(commands, entity);
        false
    }
    if let Some(old) = stage.held_bgm.take() && reuse(commands, old, tracks, stage.pending_bgm_restore.as_ref()) {
        stage.pending_bgm_restore = None;
        stage.bgm = Some(old);
    }
    for (name, old) in std::mem::take(&mut stage.held_music) {
        if reuse(commands, old, tracks, stage.pending_music_restore.get(&name)) {
            stage.pending_music_restore.remove(&name);
            stage.music_channels.insert(name, old);
        }
    }
}

pub(in crate::scene) fn stop_sfx_channel(world: &mut World, channel: &str, duration: Duration) {
    let entities = channel_entities(world, channel);
    stop_channel_players(world, channel, &entities, duration);
}

fn stop_channel_players(world: &mut World, channel: &str, entities: &[Entity], duration: Duration) {
    let music = stop_named_music(world, channel, duration);
    for &entity in entities {
        if Some(entity) != music { stop_sfx_instance(world, entity, duration); }
    }
}

fn stop_named_music(world: &mut World, channel: &str, duration: Duration) -> Option<Entity> {
    let music = world
        .resource_mut::<StageState>()
        .music_channels
        .remove(channel);
    if music.is_some() {
        world.resource_mut::<SceneSharedState>().0.music_channels.remove(channel);
        stop_music(world, music, duration, None);
    }
    music
}

fn stop_sfx_instance(world: &mut World, entity: Entity, duration: Duration) {
    if let Some(id) = world.get::<SfxEnvelope>(entity).and_then(|e| e.0.animation_id) {
        world.resource_mut::<AnimationState>().completed.insert(id);
    }
    if !duration.is_zero() && world.get::<AudioSink>(entity).is_some() {
        let level = world.get::<SfxEnvelope>(entity).map_or(1.0, |e| e.0.value());
        world.entity_mut(entity).insert((
            SfxEnvelope(AudioFade {
                from: level,
                to: 0.0,
                timer: Timer::new(duration, TimerMode::Once),
                animation_id: None,
            }),
            StopSoundAfterFade,
        ));
    } else {
        // Includes cancellation before AssetServer has produced a sink.
        let gain = world.get::<AudioFade>(entity).and_then(|f| f.animation_id);
        let play = world.get::<SfxCompletion>(entity).and_then(|s| s.animation_id);
        if gain.is_some() || play.is_some() {
            world.resource_mut::<AnimationState>().completed.extend([gain, play].into_iter().flatten());
        }
        world.despawn(entity);
    }
}

/// Every occupied slot remembers the cursor even if the current player ends
/// first. An empty pool leaves no entity or channel registry entry behind.
#[derive(Component, Clone, Copy)]
struct SfxPoolSlot { index: u8, cursor: u8, capacity: std::num::NonZeroU8 }

#[derive(Component)]
struct OutgoingLoop(String);

fn attach_named_sound(world: &mut World, entity: Entity, name: String, capacity: Option<std::num::NonZeroU8>, loop_fade: Duration) {
    stop_named_music(world, &name, Duration::ZERO);
    if let Some(old) = world.query::<(Entity, &OutgoingLoop)>().iter(world)
        .find_map(|(id, tail)| (tail.0 == name).then_some(id))
    {
        stop_sfx_instance(world, old, Duration::ZERO);
    }
    let players: Vec<_> = world.query::<(Entity, &NamedSfxChannel, Option<&SfxPoolSlot>)>()
        .iter(world).filter_map(|(id, channel, slot)| (channel.0 == name).then_some((id, slot.copied()))).collect();
    if let Some(capacity) = capacity {
        let cursor = players.iter().filter_map(|(_, slot)| *slot)
            .find(|slot| slot.capacity == capacity).map_or(0, |slot| slot.cursor);
        let busy = players.iter().any(|(id, slot)| slot.is_some_and(|s| s.capacity == capacity && s.index == cursor)
            && world.get::<AudioSink>(*id).is_none_or(|sink| !sink.empty()));
        let next = if busy { (cursor + 1) % capacity.get() } else { cursor };
        for (id, slot) in players {
            if slot.is_none_or(|s| s.capacity != capacity || s.index == next) {
                stop_sfx_instance(world, id, Duration::ZERO);
            } else if let Some(mut slot) = world.get_mut::<SfxPoolSlot>(id) {
                slot.cursor = next;
            }
        }
        world.entity_mut(entity).insert(SfxPoolSlot { index: next, cursor: next, capacity });
    } else {
        for (id, slot) in players {
            let fade = if slot.is_none() { loop_fade } else { Duration::ZERO };
            stop_sfx_instance(world, id, fade);
            if !fade.is_zero() && let Ok(mut old) = world.get_entity_mut(id)
                && let Some(channel) = old.take::<NamedSfxChannel>()
            {
                old.insert(OutgoingLoop(channel.0));
            }
        }
    }
    world.entity_mut(entity).insert(NamedSfxChannel(name));
}

fn set_sfx_channel_volume(world: &mut World, channel: &str, volume: f32, duration: Duration) -> Vec<Entity> {
    let mut entities: Vec<_> = world.query::<(Entity, &NamedSfxChannel, Option<&SfxPoolSlot>)>()
        .iter(world).filter_map(|(entity, name, slot)| {
            (name.0 == channel && slot.is_none_or(|s| s.index == s.cursor)).then_some(entity)
        }).collect();
    if let Some(&entity) = world.resource::<StageState>().music_channels.get(channel) { entities.push(entity); }
    for &entity in &entities {
        let from = world
            .get::<AudioFade>(entity)
            .map(AudioFade::value)
            .unwrap_or_else(|| {
                world
                    .get::<SfxChannel>(entity)
                    .map(|sound| sound.volume)
                    .or_else(|| world.get::<BgmChannel>(entity).map(|sound| sound.volume))
                    .unwrap_or(1.0)
            });
        if let Some(mut sound) = world.get_mut::<SfxChannel>(entity) {
            sound.volume = volume;
        }
        if let Some(mut sound) = world.get_mut::<BgmChannel>(entity) {
            sound.volume = volume;
            if let Some(sound) = world.resource_mut::<SceneSharedState>().0.music_channels.get_mut(channel) {
                sound.volume = volume;
            }
        }
        if let Some(id) = world
            .get::<AudioFade>(entity)
            .and_then(|fade| fade.animation_id)
        {
            world.resource_mut::<AnimationState>().completed.insert(id);
        }
        if duration.is_zero() {
            apply_audio_gain(world, entity, volume);
            world.entity_mut(entity).remove::<AudioFade>();
        } else {
            world.entity_mut(entity).insert(AudioFade {
                from,
                to: volume,
                timer: Timer::new(duration, TimerMode::Once),
                animation_id: None,
            });
        }
    }
    entities
}

fn apply_audio_gain(world: &mut World, entity: Entity, volume: f32) {
    let settings = world.resource::<UserSettings>();
    let gain = if world.get::<BgmChannel>(entity).is_some() {
        settings.bgm_gain(world.get_resource::<VoiceState>().map_or(1.0, |v| v.duck.level))
    } else { settings.sfx_gain() };
    let level = world.get::<SfxEnvelope>(entity).map_or(1.0, |e| e.0.value());
    let playback = apply_volume_setting(volume * level, gain);
    if let Some(mut sink) = world.get_mut::<AudioSink>(entity) { sink.set_volume(Volume::Linear(playback)); }
    if let Some(mut settings) = world.get_mut::<PlaybackSettings>(entity) { settings.volume = Volume::Linear(playback); }
    if let Some(mut prelude) = world.get_mut::<BgmPrelude>(entity) { prelude.start_volume = playback; }
}

fn channel_entities(world: &mut World, channel: &str) -> Vec<Entity> {
    let mut entities: Vec<_> = world.query::<(Entity, &NamedSfxChannel)>().iter(world)
        .filter_map(|(entity, name)| (name.0 == channel).then_some(entity)).collect();
    if let Some(&entity) = world.resource::<StageState>().music_channels.get(channel) { entities.push(entity); }
    entities
}

#[derive(Clone, Copy)]
enum ChannelChange { Volume, Stop }

fn track_fades(world: &mut World, entities: Vec<Entity>, done: Option<crate::script::story::AnimationId>, change: ChannelChange) {
    let Some(token) = done else { return; };
    let mut members = Vec::new();
    for entity in entities {
        let child = token.audio_source(entity);
        if matches!(change, ChannelChange::Stop) && let Some(mut envelope) = world.get_mut::<SfxEnvelope>(entity) {
            envelope.0.animation_id = Some(child);
        } else if let Some(mut fade) = world.get_mut::<AudioFade>(entity) {
            fade.animation_id = Some(child);
        } else {
            continue;
        }
        members.push((entity, child));
    }
    if members.is_empty() { world.resource_mut::<AnimationState>().completed.insert(token); }
    else { world.spawn(AudioFadeGroup { token, members }); }
}

fn retire_audio_instance(world: &mut World, entity: Entity) {
    let completion = world.get::<SfxCompletion>(entity).and_then(|sound| sound.animation_id);
    let fade = world.get::<AudioFade>(entity).and_then(|fade| fade.animation_id);
    let envelope = world.get::<SfxEnvelope>(entity).and_then(|e| e.0.animation_id);
    let (voice, voice_id) = {
        let mut state = world.resource_mut::<VoiceState>();
        let active = if state.active.as_ref().is_some_and(|active| active.entity == entity) {
            state.active.take()
        } else { state.concurrent.remove(&entity) };
        (active.is_some(), active.and_then(|active| active.animation_id))
    };
    let (music_name, unnamed) = {
        let mut stage = world.resource_mut::<StageState>();
        let unnamed = stage.bgm == Some(entity);
        if unnamed { stage.bgm = None; }
        let name = stage.music_channels.iter().find_map(|(name, &active)| (active == entity).then(|| name.clone()));
        if let Some(name) = &name { stage.music_channels.remove(name); }
        (name, unnamed)
    };
    if world.get::<BgmChannel>(entity).is_some() {
        let mut shared = world.resource_mut::<SceneSharedState>();
        if let Some(name) = music_name { shared.0.music_channels.remove(&name); }
        else if unnamed {
            shared.0.bgm = None;
        }
    }
    for id in [completion, fade, envelope, voice_id].into_iter().flatten() {
        world.resource_mut::<AnimationState>().completed.insert(id);
    }
    if voice || world.get_entity(entity).is_ok() { world.despawn(entity); }
}

fn freeze_audio_instance(world: &mut World, entity: Entity) {
    let Some(fade) = world.get::<AudioFade>(entity) else { return; };
    let volume = fade.value();
    if let Some(mut sound) = world.get_mut::<BgmChannel>(entity) { sound.volume = volume; }
    if let Some(mut sound) = world.get_mut::<SfxChannel>(entity) { sound.volume = volume; }
    let name = world.get::<NamedSfxChannel>(entity).map(|name| name.0.clone())
        .or_else(|| world.resource::<StageState>().music_channels.iter().find_map(|(name, &active)| (active == entity).then(|| name.clone())));
    if let Some(name) = name {
        if let Some(sound) = world.resource_mut::<SceneSharedState>().0.music_channels.get_mut(&name) { sound.volume = volume; }
    } else if world.resource::<StageState>().bgm == Some(entity) {
        let mut shared = world.resource_mut::<SceneSharedState>();
        if let Some(sound) = shared.0.bgm.as_mut() { sound.volume = volume; }
        shared.0.bgm_gain = None;
    }
    apply_audio_gain(world, entity, volume);
    world.entity_mut(entity).remove::<(AudioFade, MainBgmGain)>();
}

/// Cancel only the captured effect instance, never all sounds sharing its path.
pub(super) fn cancel_audio(world: &mut World, request: ScriptRequestId, effect: &crate::script::capabilities::StoryEffect) -> bool {
    use crate::script::capabilities::StoryEffect;
    if matches!(effect, StoryEffect::SetBgmVolume { .. }) {
        let token = crate::script::story::AnimationId::new(request);
        let stage = world.resource::<StageState>();
        if let Some(entity) = stage.bgm.or(stage.held_bgm)
            && world.get::<AudioFade>(entity).is_some_and(|fade| fade.animation_id == Some(token)) {
            freeze_audio_instance(world, entity);
        } else if let Some((saved, Some(id))) = stage.pending_bgm_gain && id == token {
            let level = saved.restore().value();
            let mut stage = world.resource_mut::<StageState>();
            stage.pending_bgm_gain = None;
            if let Some(track) = stage.pending_bgm_restore.as_mut() { track.volume = level; }
            let mut shared = world.resource_mut::<SceneSharedState>();
            shared.0.bgm_gain = None;
            if let Some(track) = shared.0.bgm.as_mut() { track.volume = level; }
        }
        world.resource_mut::<AnimationState>().completed.insert(token);
        return true;
    }
    if !matches!(effect, StoryEffect::PlayVoice { .. } | StoryEffect::PlaySfx { .. } |
        StoryEffect::PlaySfxChannel { .. } | StoryEffect::PlayBgm { .. } |
        StoryEffect::StopBgm { .. } | StoryEffect::StopSfxChannel { .. } |
        StoryEffect::SetSfxChannelVolume { .. }) { return false; }
    let token = crate::script::story::AnimationId::new(request);
    let group = world.query::<(Entity, &AudioFadeGroup)>().iter(world)
        .find_map(|(entity, group)| (group.token == token).then_some(entity));
    if let Some(entity) = group {
        let group = world.entity_mut(entity).take::<AudioFadeGroup>().expect("captured fade group");
        world.despawn(entity);
        for (entity, child) in group.members {
            let owns_gain = world.get::<AudioFade>(entity).and_then(|f| f.animation_id) == Some(child);
            let owns_envelope = world.get::<SfxEnvelope>(entity).and_then(|e| e.0.animation_id) == Some(child);
            if owns_gain && matches!(effect, StoryEffect::SetSfxChannelVolume { .. }) {
                freeze_audio_instance(world, entity);
            } else if owns_gain || owns_envelope {
                retire_audio_instance(world, entity);
            }
            world.resource_mut::<AnimationState>().completed.insert(child);
        }
    } else {
        let matches = |id: crate::script::story::AnimationId| id == token;
        let mut entities: Vec<_> = world.query_filtered::<(Entity, Option<&AudioFade>, Option<&SfxCompletion>), Or<(With<AudioFade>, With<SfxCompletion>)>>().iter(world)
            .filter_map(|(entity, fade, sound)| (fade.and_then(|fade| fade.animation_id).is_some_and(&matches)
                || sound.and_then(|sound| sound.animation_id).is_some_and(&matches)).then_some(entity)).collect();
        {
            let voices = world.resource::<VoiceState>();
            if let Some(active) = &voices.active && active.animation_id.is_some_and(&matches) { entities.push(active.entity); }
            entities.extend(voices.concurrent.values().filter(|active| active.animation_id.is_some_and(&matches)).map(|active| active.entity));
        }
        for entity in entities { if world.get_entity(entity).is_ok() { retire_audio_instance(world, entity); } }
    }
    world.resource_mut::<AnimationState>().completed.insert(token);
    true
}

fn retarget_music(
    world: &mut World,
    entity: Entity,
    volume: f32,
    duration: Option<Duration>,
    done: Option<crate::script::story::AnimationId>,
) {
    let Some(sound) = world.get::<BgmChannel>(entity) else {
        if let Some(id) = done {
            world.resource_mut::<AnimationState>().completed.insert(id);
        }
        return;
    };
    let from = world
        .get::<AudioFade>(entity)
        .map(AudioFade::value)
        .unwrap_or(sound.volume);
    if let Some(id) = world
        .get::<AudioFade>(entity)
        .and_then(|fade| fade.animation_id)
    {
        world.resource_mut::<AnimationState>().completed.insert(id);
    }
    world.entity_mut(entity).remove::<MainBgmGain>();
    world
        .get_mut::<BgmChannel>(entity)
        .expect("existing music")
        .volume = volume;
    let settings = world.resource::<UserSettings>();
    let gain = settings.bgm_gain(world.get_resource::<VoiceState>().map_or(1.0, |v| v.duck.level));
    let fading = duration.is_some_and(|duration| !duration.is_zero());
    let playback = apply_volume_setting(if fading { from } else { volume }, gain);
    if let Some(mut sink) = world.get_mut::<AudioSink>(entity) {
        sink.set_volume(Volume::Linear(playback));
    }
    if let Some(mut settings) = world.get_mut::<PlaybackSettings>(entity) {
        settings.volume = Volume::Linear(playback);
    }
    if let Some(mut prelude) = world.get_mut::<BgmPrelude>(entity) {
        prelude.start_volume = playback;
    }
    if fading {
        world.entity_mut(entity).insert(AudioFade {
            from,
            to: volume,
            timer: Timer::new(duration.expect("nonzero fade"), TimerMode::Once),
            animation_id: done,
        });
    } else {
        world.entity_mut(entity).remove::<AudioFade>();
        if let Some(id) = done {
            world.resource_mut::<AnimationState>().completed.insert(id);
        }
    }
}

fn retire_bgm(commands: &mut Commands, entity: Entity) {
    commands.queue(move |world: &mut World| {
        let completion = world
            .get::<AudioFade>(entity)
            .and_then(|fade| fade.animation_id);
        if let Some(id) = completion {
            world.resource_mut::<AnimationState>().completed.insert(id);
        }
        if let Ok(entity) = world.get_entity_mut(entity) {
            entity.despawn();
        }
    });
}

fn stop_music(world: &mut World, entity: Option<Entity>, duration: Duration, done: Option<crate::script::story::AnimationId>) {
    if let Some(entity) = entity {
        let previous_fade = world.get::<AudioFade>(entity);
        let previous_done = previous_fade.and_then(|fade| fade.animation_id);
        let volume = previous_fade
            .map(|fade| fade.from + (fade.to - fade.from) * tween_fraction(&fade.timer))
            .unwrap_or_else(|| {
                world
                    .get::<BgmChannel>(entity)
                    .map_or(1.0, |bgm| bgm.volume)
            });
        if let Some(id) = previous_done {
            world.resource_mut::<AnimationState>().completed.insert(id);
        }
        if !duration.is_zero() && world.get::<AudioSink>(entity).is_some() {
            world.entity_mut(entity).insert((
                AudioFade {
                    from: volume,
                    to: 0.0,
                    timer: Timer::new(duration, TimerMode::Once),
                    animation_id: done,
                },
                StopSoundAfterFade,
            ));
            return;
        }
        // Cancel loading/prelude preparation too: a stopped track must not
        // become audible later, and an absent sink must not strand its waiter.
        if let Ok(entity) = world.get_entity_mut(entity) {
            entity.despawn();
        }
    }
    if let Some(id) = done {
        world.resource_mut::<AnimationState>().completed.insert(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use crate::{scene::audio_runtime::{BgmChannel, AudioFade}, state::AudioSnapshot};
    use bevy::audio::Volume;

    #[test]
    fn voice_recall_replaces_the_player_on_the_voice_bus_at_user_gain() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<AudioSource>();
        let old = app.world_mut().spawn_empty().id();
        let mut voices = VoiceState::default();
        voices.active = Some(ActiveVoice { entity: old, animation_id: None });
        let settings = UserSettings {
            master_volume: 0.5,
            voice_volume: 0.25,
            character_voice_volumes: std::collections::BTreeMap::from([("atr".into(), 0.5)]),
            character_voice_muted: std::collections::BTreeMap::from([("muted".into(), true)]),
            ..default()
        };
        let assets = app.world().resource::<AssetServer>().clone();
        let mut queue = bevy::ecs::world::CommandQueue::default();
        dispatch_audio_command(
            AudioCommand::PlayVoice {
                path: "voices/one.ogg".into(), volume: 0.5, character: Some("atr".into()),
                mode: VoicePlaybackMode::Replay, animation_id: None,
            },
            &mut Commands::new(&mut queue, app.world()), &assets, &settings,
            &mut StageState::default(), &mut SceneSharedState::default(),
            &mut AnimationState::default(), &mut voices,
        );
        queue.apply(app.world_mut());
        let entity = voices.active.as_ref().unwrap().entity;
        assert!(app.world().get_entity(old).is_err());
        assert!(app.world().get::<crate::scene::audio_runtime::PendingVoice>(entity).is_some());
        assert!(app.world().get::<crate::scene::clock::UiVoiceReplay>(entity).is_some());
        assert_eq!(app.world().get::<VoiceChannel>(entity).unwrap().path, "voices/one.ogg");
        assert_eq!(app.world().get::<VoiceChannel>(entity).unwrap().character.as_deref(), Some("atr"));
        assert_eq!(app.world().get::<PlaybackSettings>(entity).unwrap().volume, Volume::Linear(0.03125));

        let muted_anim = crate::script::story::AnimationId::new(ScriptRequestId(9));
        let mut animations = AnimationState::default();
        dispatch_audio_command(
            AudioCommand::PlayVoice {
                path: "voices/muted.ogg".into(), volume: 1.0, character: Some("muted".into()),
                mode: VoicePlaybackMode::Exclusive, animation_id: Some(muted_anim),
            },
            &mut Commands::new(&mut queue, app.world()), &assets, &settings,
            &mut StageState::default(), &mut SceneSharedState::default(),
            &mut animations, &mut voices,
        );
        queue.apply(app.world_mut());
        assert!(animations.completed.contains(&muted_anim));
        assert_eq!(voices.active.unwrap().entity, entity);
    }

    #[test]
    fn named_music_gain_and_stop_do_not_affect_other_tracks() {
        let mut world = World::new();
        world.init_resource::<AnimationState>();
        world.init_resource::<StageState>();
        world.init_resource::<SceneSharedState>();
        for name in ["alice", "bob"] {
            let entity = world
                .spawn(BgmChannel {
                    path: format!("music/{name}"),
                    volume: 0.8,
                    looped: true,
                })
                .id();
            world
                .resource_mut::<StageState>()
                .music_channels
                .insert(name.into(), entity);
            world
                .resource_mut::<SceneSharedState>()
                .0
                .music_channels
                .insert(
                    name.into(),
                    AudioSnapshot {
                        path: format!("music/{name}"),
                        volume: 0.8,
                        looped: true,
                    },
                );
        }
        let alice = world.resource::<StageState>().music_channels["alice"];
        let bob = world.resource::<StageState>().music_channels["bob"];
        set_sfx_channel_volume(&mut world, "alice", 0.3, Duration::from_secs(2));
        assert_eq!(world.get::<BgmChannel>(alice).expect("music").volume, 0.3);
        assert!(world.get::<SfxChannel>(alice).is_none());
        assert_eq!(world.get::<AudioFade>(alice).expect("fade").from, 0.8);
        assert_eq!(
            world.get::<BgmChannel>(bob).expect("other music").volume,
            0.8
        );
        let decoded = crate::storage::roundtrip_scene(&world.resource::<SceneSharedState>().0).expect("music snapshot");
        assert_eq!(decoded.music_channels["alice"].volume, 0.3);
        assert_eq!(decoded.music_channels["bob"].path, "music/bob");
        stop_sfx_channel(&mut world, "alice", Duration::ZERO);
        assert!(world.get_entity(alice).is_err());
        assert!(world.get_entity(bob).is_ok());
        assert!(
            !world
                .resource::<SceneSharedState>()
                .0
                .music_channels
                .contains_key("alice")
        );
        assert_eq!(world.resource::<StageState>().music_channels["bob"], bob);
    }
    #[test]
    fn stopping_pending_sound_settles_only_its_named_channel() {
        let mut world = World::new();
        world.init_resource::<AnimationState>();
        world.init_resource::<StageState>();
        world.init_resource::<SceneSharedState>();
        let alice = world
            .spawn((
                NamedSfxChannel("alice".into()),
                SfxCompletion {
                    animation_id: Some(crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(8))),
                },
            ))
            .id();
        let bob = world
            .spawn((
                NamedSfxChannel("bob".into()),
                SfxCompletion {
                    animation_id: Some(crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(9))),
                },
            ))
            .id();
        stop_sfx_channel(&mut world, "alice", Duration::from_secs(1));
        assert!(world.get_entity(alice).is_err());
        assert!(world.get_entity(bob).is_ok());
        assert!(
            world
                .resource::<AnimationState>()
                .completed
                .contains(&crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(8)))
        );
        assert!(
            !world
                .resource::<AnimationState>()
                .completed
                .contains(&crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(9)))
        );
        stop_sfx_channel(&mut world, "alice", Duration::ZERO);
    }
}

/// Reissued operations observe only their own saved ramp. A one-shot,
/// replaced loop or stopped music track has already completed; addressing
/// its old channel again would modify an unrelated replacement.
fn rebind_loop_fades(world: &mut World, channel: &str, owner: Option<crate::script::story::EffectInstanceId>, token: Option<crate::script::story::AnimationId>, change: ChannelChange) {
    let entities = world.query::<(Entity, &NamedSfxChannel, &StoryLoop, Has<AudioFade>, Has<SfxEnvelope>)>().iter(world)
        .filter_map(|(entity, name, sound, gain, envelope)| (name.0 == channel && owner.is_some() && match change {
            ChannelChange::Volume => gain && sound.gain_owner == owner,
            ChannelChange::Stop => envelope && sound.stop_owner == owner,
        }).then_some(entity)).collect();
    track_fades(world, entities, token, change);
}

pub(super) fn dispatch_audio_command(
    command: AudioCommand,
    commands: &mut Commands,
    asset_server: &AssetServer,
    user_settings: &UserSettings,
    stage: &mut StageState,
    shared_state: &mut SceneSharedState,
    animations: &mut AnimationState,
    voice_state: &mut VoiceState,
) {
    match command {
        AudioCommand::SetBgmVolume { volume, duration, animation_id, owner, reconnect } => {
            let Some(entity) = stage.bgm else {
                if let Some(id) = animation_id { animations.completed.insert(id); }
                return;
            };
            if !reconnect && let Some(track) = shared_state.0.bgm.as_mut() { track.volume = volume; }
            commands.queue(move |world: &mut World| {
                if reconnect {
                    if owner.is_some() && world.get::<MainBgmGain>(entity).is_some_and(|ramp| ramp.0 == owner)
                        && let Some(mut fade) = world.get_mut::<AudioFade>(entity) {
                        fade.animation_id = animation_id;
                    } else if let Some(id) = animation_id {
                        world.resource_mut::<AnimationState>().completed.insert(id);
                    }
                } else {
                    retarget_music(world, entity, volume, Some(duration), animation_id);
                    if !duration.is_zero() && world.get::<AudioFade>(entity).is_some() {
                        world.entity_mut(entity).insert(MainBgmGain(owner));
                    }
                }
            });
        }
        AudioCommand::SetSfxChannelVolume {
            owner,
            reconnect,
            channel,
            volume,
            duration,
            animation_id,
        } => {
            commands.queue(move |world: &mut World| {
                if reconnect {
                    rebind_loop_fades(world, &channel, owner, animation_id, ChannelChange::Volume);
                    return;
                }
                let entities = set_sfx_channel_volume(world, &channel, volume, duration);
                for &entity in &entities {
                    if let Some(mut sound) = world.get_mut::<StoryLoop>(entity) { sound.gain_owner = owner; }
                }
                track_fades(world, entities, animation_id, ChannelChange::Volume);
            });
        }
        AudioCommand::StopSfxChannel { channel, fade, animation_id, owner, reconnect } => {
            commands.queue(move |world: &mut World| {
                if reconnect {
                    rebind_loop_fades(world, &channel, owner, animation_id, ChannelChange::Stop);
                    return;
                }
                let entities = channel_entities(world, &channel);
                stop_channel_players(world, &channel, &entities, fade);
                for &entity in &entities {
                    if let Some(mut sound) = world.get_mut::<StoryLoop>(entity) { sound.stop_owner = owner; }
                }
                track_fades(world, entities, animation_id, ChannelChange::Stop);
            });
        }
        AudioCommand::ReconnectSfxLoop { owner, token } => {
            commands.queue(move |world: &mut World| reconnect_play(world, owner, token));
        }
        AudioCommand::PlaySfx {
            story_loop,
            channel,
            looped,
            voices,
            path,
            volume,
            fade_in,
            animation_id,
        } => {
            let target_volume = apply_volume_setting(
                volume,
                user_settings.sfx_gain(),
            );
            let start_volume = if fade_in.is_some() {
                0.0
            } else {
                target_volume
            };
            let mut entity = commands.spawn((
                crate::scene::audio_runtime::SfxChannel { volume },
                crate::scene::audio_runtime::SfxCompletion { animation_id },
                bevy::audio::AudioPlayer::<AudioSource>(asset_server.load(path)),
                (if looped {
                    PlaybackSettings::LOOP
                } else {
                    PlaybackSettings::ONCE
                })
                .with_volume(Volume::Linear(start_volume)),
            ));
            if let Some((owner, key)) = story_loop {
                entity.insert(StoryLoop { key, owner, gain_owner: None, stop_owner: None });
            }
            if let Some(duration) = fade_in {
                entity.insert(SfxEnvelope(AudioFade {
                    from: 0.0,
                    to: 1.0,
                    timer: Timer::new(duration, TimerMode::Once),
                    animation_id: None,
                }));
            }
            if let Some(name) = channel {
                let id = entity.id();
                let loop_fade = if looped { fade_in.unwrap_or_default() } else { Duration::ZERO };
                commands.queue(move |world: &mut World| attach_named_sound(world, id, name, voices, loop_fade));
            }
        }
        AudioCommand::PlayBgm {
            channel,
            path,
            prelude,
            volume,
            looped,
            fade_in,
            animation_id,
        } => {
            if channel.is_none() && shared_state.0.bgm_gain.is_some() { shared_state.0.bgm_gain = None; }
            let current = match channel.as_ref() {
                Some(name) => shared_state
                    .0
                    .music_channels
                    .get(name)
                    .zip(stage.music_channels.get(name).copied()),
                None => shared_state.0.bgm.as_ref().zip(stage.bgm),
            };
            if let Some((snapshot, entity)) =
                current.filter(|(snapshot, _)| snapshot.path == path && snapshot.looped == looped)
            {
                let mut snapshot = snapshot.clone();
                snapshot.volume = volume;
                if let Some(name) = channel {
                    shared_state.0.music_channels.insert(name, snapshot);
                } else {
                    shared_state.0.bgm = Some(snapshot);
                }
                commands.queue(move |world: &mut World| {
                    retarget_music(world, entity, volume, fade_in, animation_id)
                });
                return;
            }
            let playback_volume = apply_volume_setting(
                volume,
                user_settings.bgm_gain(voice_state.duck.level),
            );
            let previous = match channel.as_ref() {
                Some(name) => stage.music_channels.remove(name),
                None => stage.bgm.take(),
            };
            if let Some(previous) = previous {
                retire_bgm(commands, previous);
            }
            let start_volume = if fade_in.is_some() {
                0.0
            } else {
                playback_volume
            };
            let loop_audio = asset_server.load(path.clone());
            let bgm = if let Some(prelude) = prelude {
                commands
                    .spawn((
                        BgmChannel {
                            path: path.clone(),
                            volume,
                            looped,
                        },
                        BgmPrelude {
                            prelude_audio: asset_server.load(prelude),
                            loop_audio,
                            start_volume,
                            looped,
                        },
                    ))
                    .id()
            } else {
                commands
                    .spawn((
                        BgmChannel {
                            path: path.clone(),
                            volume,
                            looped,
                        },
                        bevy::audio::AudioPlayer(loop_audio),
                        (if looped {
                            PlaybackSettings::LOOP
                        } else {
                            PlaybackSettings::ONCE
                        })
                        .with_volume(Volume::Linear(start_volume)),
                    ))
                    .id()
            };
            if let Some(fade_in) = fade_in {
                commands.entity(bgm).insert(AudioFade {
                    from: 0.0,
                    to: volume,
                    timer: Timer::new(fade_in, TimerMode::Once),
                    animation_id,
                });
            } else if let Some(animation_id) = animation_id {
                animations.completed.insert(animation_id);
            }
            let snapshot = AudioSnapshot {
                path,
                volume,
                looped,
            };
            if let Some(channel) = channel {
                stage.music_channels.insert(channel.clone(), bgm);
                shared_state.0.music_channels.insert(channel, snapshot);
            } else {
                stage.bgm = Some(bgm);
                shared_state.0.bgm = Some(snapshot);
            }
        }
        AudioCommand::StopBgm { fade, animation_id } => {
            let previous = stage.bgm.take();
            commands
                .queue(move |world: &mut World| stop_music(world, previous, fade, animation_id));
            shared_state.0.bgm = None;
            shared_state.0.bgm_gain = None;
        }
        AudioCommand::PlayGuide { path } => {
            if user_settings.guide_muted { return; }
            let audio = asset_server.load(path);
            let playback = PlaybackSettings::ONCE.with_volume(Volume::Linear(user_settings.guide_gain()));
            commands.queue(move |world: &mut World| {
                use crate::scene::audio_runtime::GuideChannel;
                if let Ok(previous) = world.query_filtered::<Entity, With<GuideChannel>>().single(world) {
                    world.despawn(previous);
                }
                world.spawn((GuideChannel, bevy::audio::AudioPlayer::<AudioSource>(audio), playback,
                    SfxCompletion { animation_id: None }));
            });
        }
        AudioCommand::StopVoice => {
            finish_all_voices(commands, animations, voice_state);
        }
        AudioCommand::VoicePaused(paused) => {
            shared_state.0.voice_paused = paused;
        }
        AudioCommand::PlayVoice {
            path,
            volume,
            character,
            mode,
            animation_id,
        } => {
            if character.as_deref().is_some_and(|name| user_settings.character_voice_muted(name)) {
                if let Some(id) = animation_id {
                    animations.completed.insert(id);
                }
                return;
            }
            let playback_volume = apply_volume_setting(
                volume,
                user_settings.voice_gain_for(character.as_deref()),
            );
            match mode {
                VoicePlaybackMode::Replay => finish_all_voices(commands, animations, voice_state),
                VoicePlaybackMode::Exclusive => finish_active_voice(commands, animations, voice_state),
                VoicePlaybackMode::Concurrent => {}
            }
            let tempo = crate::audio::tempo::VoiceTempo::default();
            tempo.set(user_settings.voice_speed);
            let voice = commands
                .spawn((
                    VoiceChannel {
                        path: path.clone(),
                        volume,
                        character,
                    },
                    crate::scene::audio_runtime::PendingVoice(asset_server.load(path)),
                    tempo,
                    PlaybackSettings {
                        paused: shared_state.0.voice_paused,
                        ..PlaybackSettings::ONCE.with_volume(Volume::Linear(playback_volume))
                    },
                ))
                .id();
            if mode == VoicePlaybackMode::Replay {
                commands.entity(voice).insert(crate::scene::clock::UiVoiceReplay);
            }
            let active = ActiveVoice {
                entity: voice,
                animation_id,
            };
            if shared_state.0.voice_paused {
                commands
                    .entity(voice)
                    .insert(crate::scene::clock::ManagedVoicePause);
            }
            match mode {
                VoicePlaybackMode::Exclusive | VoicePlaybackMode::Replay => voice_state.active = Some(active),
                VoicePlaybackMode::Concurrent => {
                    voice_state.concurrent.insert(voice, active);
                }
            }
        }
    }
}

#[cfg(test)]
mod operation_tests {
    use super::*;
    use crate::{scene::audio_runtime::AudioFade, script::story::ScriptRequestId};

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<AnimationState>()
            .init_resource::<UserSettings>()
            .init_resource::<VoiceState>()
            .init_resource::<StageState>()
            .init_resource::<SceneSharedState>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, crate::scene::audio_runtime::animate_audio_fades);
        app
    }

    fn fading_sound(world: &mut World, nanos: u64) -> Entity {
        let (player, _queue) = rodio::Player::new();
        world.spawn((
            AudioSink::new(player),
            SfxChannel { volume: 1.0 },
            AudioFade {
                from: 0.0, to: 1.0, timer: Timer::new(Duration::from_nanos(nanos), TimerMode::Once),
                animation_id: None,
            },
        )).id()
    }

    #[test]
    fn source_audio_envelope_multiplies_simultaneous_replay_and_gain() {
        let mut app = app();
        let second = Duration::from_secs(1);
        let (player, _output) = rodio::Player::new();
        let id = app.world_mut().spawn((
            AudioSink::new(player), SfxChannel { volume: 1.0 }, NamedSfxChannel("se".into()),
            SfxEnvelope(AudioFade { from: 0.0, to: 1.0, timer: Timer::new(second, TimerMode::Once), animation_id: None }),
        )).id();
        set_sfx_channel_volume(app.world_mut(), "se", 0.5, second);
        app.world_mut().resource_mut::<Time>().advance_by(second / 2);
        app.update();
        let level = |app: &App| app.world().get::<AudioSink>(id).unwrap().volume().to_linear();
        assert_eq!(level(&app), 0.375); // 50% entrance × 75% current gain
        stop_sfx_channel(app.world_mut(), "se", second);
        app.world_mut().resource_mut::<Time>().advance_by(second / 2);
        app.update();
        assert_eq!(level(&app), 0.125); // exit from 50% to 25%, gain reaches 50%
        assert!(app.world().get::<AudioFade>(id).is_none());
        app.update();
        assert!(app.world().get_entity(id).is_err());
    }

    #[test]
    fn cancelling_equal_sounds_preserves_other_instance_and_freezes_only_owned_volume() {
        let mut app = app();
        let first = app.world_mut().spawn(SfxCompletion { animation_id: Some(crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(1))) }).id();
        let second = app.world_mut().spawn(SfxCompletion { animation_id: Some(crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(2))) }).id();
        assert!(cancel_audio(app.world_mut(), ScriptRequestId(1),
            &crate::script::capabilities::StoryEffect::PlaySfx { path: "bell".into(), volume: 1.0, fade_in: None }));
        assert!(app.world().get_entity(first).is_err());
        assert!(app.world().get_entity(second).is_ok());
        let fading = fading_sound(app.world_mut(), 2);
        app.world_mut().get_mut::<AudioFade>(fading).unwrap().timer.tick(Duration::from_nanos(1));
        track_fades(app.world_mut(), vec![fading], Some(crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(3))), ChannelChange::Volume);
        assert!(cancel_audio(app.world_mut(), ScriptRequestId(3),
            &crate::script::capabilities::StoryEffect::SetSfxChannelVolume { channel: "ambient".into(), volume: 1.0, seconds: 1.0 }));
        assert!(app.world().get_entity(fading).is_ok());
        assert!(app.world().get::<AudioFade>(fading).is_none());
        assert_eq!(app.world().get::<SfxChannel>(fading).unwrap().volume, 0.5);
        assert!(app.world().get_entity(second).is_ok());
        let replaced = fading_sound(app.world_mut(), 2);
        let old = crate::script::story::AnimationId::new(ScriptRequestId(4));
        let replacement = crate::script::story::AnimationId::new(ScriptRequestId(5));
        track_fades(app.world_mut(), vec![replaced], Some(old), ChannelChange::Volume);
        track_fades(app.world_mut(), vec![replaced], Some(replacement), ChannelChange::Volume);
        assert!(cancel_audio(app.world_mut(), old.request(),
            &crate::script::capabilities::StoryEffect::SetSfxChannelVolume {
                channel: "ambient".into(), volume: 1.0, seconds: 1.0,
            }));
        assert_eq!(app.world().get::<AudioFade>(replaced).unwrap().animation_id,
            Some(replacement.audio_source(replaced)));
    }
}
