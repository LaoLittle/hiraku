//! Only named story loops participate in checkpoints. Transient requests, sinks and
//! UI-owned playback never cross a session boundary.
use std::collections::BTreeMap;
#[cfg(test)]
use std::time::Duration;

use bevy::{audio::Volume, prelude::*};
use serde::{Deserialize, Serialize};

use super::{AnimationState, AudioCatalog, AudioSource, SceneSharedState, UserSettings};
use super::audio_runtime::{AudioFade, AudioFadeGroup, NamedSfxChannel, SfxChannel, SfxCompletion, SfxEnvelope, StopSoundAfterFade, apply_volume_setting};
use crate::script::story::{AnimationId, EffectInstanceId};
use crate::state::AudioGainRamp as Ramp;

#[derive(Component)]
pub(crate) struct StoryLoop {
    pub owner: EffectInstanceId,
    pub key: String,
    pub gain_owner: Option<EffectInstanceId>,
    pub stop_owner: Option<EffectInstanceId>,
}

impl Ramp {
    pub(crate) fn capture(fade: &AudioFade, owner: Option<EffectInstanceId>) -> Self {
        Self { from: fade.from, to: fade.to, duration: fade.timer.duration(), elapsed: fade.timer.elapsed(), owner }
    }

    pub(crate) fn restore(self) -> AudioFade {
        let mut timer = Timer::new(self.duration, TimerMode::Once);
        timer.set_elapsed(self.elapsed);
        AudioFade { from: self.from, to: self.to, timer, animation_id: None }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct LoopSnapshot {
    /// Catalog key, never an arbitrary path supplied by a save file.
    pub(crate) key: String,
    pub(crate) owner: EffectInstanceId,
    pub(crate) volume: f32,
    gain: Option<Ramp>,
    envelope: Option<Ramp>,
    stopping: bool,
}

impl LoopSnapshot {
    pub(crate) fn playing(key: String, owner: EffectInstanceId, volume: f32) -> Self {
        Self { key, owner, volume, gain: None, envelope: None, stopping: false }
    }

    fn valid(&self) -> bool {
        let level = |v| (0.0..=1.0).contains(&v);
        !self.key.trim().is_empty() && level(self.volume)
            && self.gain.iter().chain(&self.envelope).all(|ramp|
                level(ramp.from) && level(ramp.to) && ramp.elapsed <= ramp.duration)
            && self.gain.is_none_or(|ramp| ramp.to == self.volume)
            && self.envelope.is_none_or(|ramp| ramp.to == if self.stopping { 0.0 } else { 1.0 })
            && (!self.stopping || self.envelope.is_some())
    }
}

/// Validate every scene revision, including nested history/seek checkpoints.
pub(crate) fn deserialize<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<String, LoopSnapshot>, D::Error> {
    let sounds = BTreeMap::<String, LoopSnapshot>::deserialize(deserializer)?;
    let mut owners = std::collections::BTreeSet::new();
    for (channel, sound) in &sounds {
        if channel.trim().is_empty() || !sound.valid() || !owners.insert(sound.owner) {
            return Err(serde::de::Error::custom("invalid named story loop"));
        }
    }
    Ok(sounds)
}

/// Sample after deferred audio commands and both fade clocks, before *any*
/// checkpoint consumer. A stopped/failed/cancelled player has no entry, even
/// when the VM has not yet consumed the completion of its play operation.
pub(crate) fn capture(
    mut shared: ResMut<SceneSharedState>,
    sounds: Query<(&NamedSfxChannel, &StoryLoop, &SfxChannel, Option<&AudioFade>, Option<&SfxEnvelope>, Has<StopSoundAfterFade>)>,
) {
    let mut live = 0;
    for (name, sound, channel, gain, envelope, stopping) in &sounds {
        live += 1;
        let gain = gain.map(|fade| Ramp::capture(fade, sound.gain_owner));
        let envelope = envelope.map(|fade| Ramp::capture(&fade.0, sound.stop_owner));
        if let Some(saved) = shared.0.story_loops.get(&name.0) && saved.owner == sound.owner {
            if saved.volume != channel.volume || saved.gain != gain || saved.envelope != envelope || saved.stopping != stopping {
                let saved = shared.0.story_loops.get_mut(&name.0).expect("existing loop");
                saved.volume = channel.volume;
                saved.gain = gain;
                saved.envelope = envelope;
                saved.stopping = stopping;
            }
        } else {
            shared.0.story_loops.insert(name.0.clone(), LoopSnapshot {
                key: sound.key.clone(), owner: sound.owner, volume: channel.volume, gain, envelope, stopping,
            });
        }
    }
    if shared.0.story_loops.len() != live {
        shared.0.story_loops.retain(|channel, _| sounds.iter().any(|(name, ..)| name.0 == *channel));
    }
}

pub(super) fn restore(commands: &mut Commands, saved: BTreeMap<String, LoopSnapshot>) {
    commands.queue(move |world: &mut World| {
        // Old unjoined one-shots and their pending asset loads must not bleed
        // into the new scene either. UI audio has its own mount lifetime.
        let old: Vec<_> = world.query_filtered::<Entity, Or<((With<SfxChannel>, With<SfxCompletion>), With<AudioFadeGroup>)>>().iter(world).collect();
        for entity in old { world.despawn(entity); }
        for (name, sound) in saved {
            let Some(definition) = world.resource::<AudioCatalog>().resolve_sfx(&sound.key) else {
                warn!("restored sound effect `{}` is not defined", sound.key);
                continue;
            };
            let audio = world.resource::<AssetServer>().load::<AudioSource>(definition.path.clone());
            let gain = sound.gain.map(Ramp::restore);
            let envelope = sound.envelope.map(Ramp::restore);
            let volume = apply_volume_setting(gain.as_ref().map_or(sound.volume, AudioFade::value)
                * envelope.as_ref().map_or(1.0, AudioFade::value), world.resource::<UserSettings>().sfx_gain());
            let mut player = world.spawn((NamedSfxChannel(name), StoryLoop {
                key: sound.key, owner: sound.owner, gain_owner: sound.gain.and_then(|r| r.owner),
                stop_owner: sound.envelope.and_then(|r| r.owner),
            }, SfxChannel { volume: sound.volume }, SfxCompletion { animation_id: None },
                bevy::audio::AudioPlayer(audio), PlaybackSettings::LOOP.with_volume(Volume::Linear(volume))));
            if let Some(gain) = gain { player.insert(gain); }
            if let Some(envelope) = envelope { player.insert(SfxEnvelope(envelope)); }
            if sound.stopping { player.insert(StopSoundAfterFade); }
        }
    });
}

pub(super) fn reconnect_play(world: &mut World, owner: EffectInstanceId, token: AnimationId) {
    for (sound, mut completion) in world.query::<(&StoryLoop, &mut SfxCompletion)>().iter_mut(world) {
        if sound.owner == owner {
            completion.animation_id = Some(token);
            return;
        }
    }
    // Stopped/replaced while its completion was still queued at checkpoint time.
    world.resource_mut::<AnimationState>().completed.insert(token);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::story::{ScriptRequestId, StoryRuntime, StoryRuntimeEvent, compile_story_bytecode};
    use hiraku_script::bhson;

    fn id(n: u64) -> EffectInstanceId { bhson::from_slice(&bhson::to_vec(&n).unwrap()).unwrap() }
    fn token(n: u64) -> AnimationId { AnimationId::new(ScriptRequestId(n)) }

    fn apply_restore(world: &mut World, scene: crate::state::SceneSnapshot) {
        let mut queue = bevy::ecs::world::CommandQueue::default();
        restore(&mut Commands::new(&mut queue, world), scene.into_data().story_loops);
        queue.apply(world);
    }

    #[test]
    fn named_story_loop_rollback_restores_only_the_live_player_and_both_ramps() {
        let mut builder = hiraku_hdp::PackageBuilder::new();
        builder.add_file("soundeffects/wind.sfx.hson", r#".{ name: "wind", audio: "wind.ogg" }"#.as_bytes()).unwrap();
        let package = builder.build(hiraku_hdp::PackOptions::default()).unwrap();
        let archive = hiraku_hdp::Archive::from_bytes(std::sync::Arc::<[u8]>::from(package.volumes.into_iter().next().unwrap())).unwrap();
        let store = crate::vfs::HdpArchiveStore::default();
        store.publish(std::sync::Arc::new(archive), "fixture.hdp".into()).unwrap();
        let vfs = crate::vfs::HdpVfs::new_with_config_and_store("", "hdp://fixture.hdp/settings.hson", "story.hks", store.clone());
        let mut app = App::new();
        app.register_asset_source("hdp", crate::vfs::hdp_asset_source_builder("", store));
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<AudioSource>()
            .insert_resource(crate::audio::load_audio_catalog(&vfs).unwrap())
            .init_resource::<SceneSharedState>()
            .init_resource::<UserSettings>()
            .init_resource::<AnimationState>()
            .add_systems(Update, capture);
        let ramp = |from, to, elapsed| {
            let mut timer = Timer::new(Duration::from_secs(1), TimerMode::Once);
            timer.set_elapsed(Duration::from_millis(elapsed));
            AudioFade { from, to, timer, animation_id: None }
        };
        let world = app.world_mut();
        let old = world.spawn((NamedSfxChannel("ambient".into()), SfxChannel { volume: 0.5 },
            StoryLoop { key: "wind".into(), owner: id(1), gain_owner: Some(id(2)), stop_owner: Some(id(3)) },
            SfxCompletion { animation_id: Some(token(1)) }, ramp(1.0, 0.5, 500),
            SfxEnvelope(ramp(1.0, 0.0, 250)), StopSoundAfterFade)).id();
        let transient = world.spawn((NamedSfxChannel("shot".into()), SfxChannel { volume: 1.0 },
            SfxCompletion { animation_id: Some(token(4)) })).id();
        let ui = world.spawn((NamedSfxChannel("ui".into()), SfxChannel { volume: 1.0 }, PlaybackSettings::LOOP)).id();
        app.update();
        let saved = app.world().resource::<SceneSharedState>().0.clone();
        assert_eq!(saved.story_loops.len(), 1);
        let encoded = bhson::to_vec(&saved).unwrap();
        app.world_mut().entity_mut(old).remove::<NamedSfxChannel>(); // detached replacement tail
        app.update();
        assert!(app.world().resource::<SceneSharedState>().0.story_loops.is_empty());
        let world = app.world_mut();
        apply_restore(world, bhson::from_slice(&encoded).unwrap());
        assert!(world.get_entity(old).is_err() && world.get_entity(transient).is_err());
        assert!(world.get_entity(ui).is_ok());
        let restored = world.query_filtered::<Entity, With<StoryLoop>>().single(world).unwrap();
        assert_eq!(world.get::<PlaybackSettings>(restored).unwrap().volume, Volume::Linear(0.75 * 0.75));
        assert!(world.get::<StopSoundAfterFade>(restored).is_some());
        assert_eq!(world.get::<AudioFade>(restored).unwrap().timer.remaining(), Duration::from_millis(500));
        assert_eq!(world.get::<SfxEnvelope>(restored).unwrap().0.timer.remaining(), Duration::from_millis(750));
        assert_eq!(world.get::<StoryLoop>(restored).unwrap().stop_owner, Some(id(3)));
        assert_eq!(world.get::<StoryLoop>(restored).unwrap().gain_owner, Some(id(2)));
        reconnect_play(world, id(1), token(11));
        reconnect_play(world, id(4), token(12));
        assert_eq!(world.get::<SfxCompletion>(restored).unwrap().animation_id, Some(token(11)));
        assert!(world.resource::<AnimationState>().completed.contains(&token(12)));
        apply_restore(world, saved);
        assert!(world.get_entity(restored).is_err());
        assert_eq!(world.query::<&StoryLoop>().iter(world).count(), 1);
    }

    #[test]
    fn named_story_loop_legacy_checkpoint_omission_settles_the_orphan_wait() {
        let code = compile_story_bytecode("story.hks",
            "sfx(\"wind\").channel(\"ambient\").looped().await()\nlog(\"resumed\")").unwrap();
        let mut story = StoryRuntime::new(code.clone()).unwrap();
        let Some(StoryRuntimeEvent::TaskEffect { instance, .. }) = story.step().unwrap() else { panic!("loop") };
        assert!(story.step().unwrap().is_none());
        let mut story = StoryRuntime::restore(code, story.snapshot().unwrap()).unwrap();
        let mut wire = bhson::parse(&bhson::to_vec(&crate::state::SceneSnapshot::default()).unwrap()).unwrap();
        let hiraku_script::hson::HsonValue::Map(fields) = &mut wire else { panic!("scene fields") };
        fields.shift_remove("story_loops");
        let scene = bhson::from_slice(&bhson::encode(&wire).unwrap()).unwrap();
        let mut world = World::new();
        world.init_resource::<AnimationState>();
        apply_restore(&mut world, scene);
        assert!(matches!(story.step().unwrap(), Some(StoryRuntimeEvent::TaskEffect { instance: restored, .. }) if restored == instance));
        let request = ScriptRequestId(20);
        story.bind_effect_request(request, instance).unwrap();
        reconnect_play(&mut world, instance, AnimationId::new(request));
        assert!(world.resource::<AnimationState>().completed.contains(&AnimationId::new(request)));
        story.consume_response(request, &crate::script::story::ScriptResponse::Continue).unwrap();
        assert!(matches!(story.step().unwrap(), Some(StoryRuntimeEvent::Effect(crate::script::capabilities::StoryEffect::Log(line))) if line == "resumed"));
        assert_eq!(world.query::<&StoryLoop>().iter(&world).count(), 0);
    }
}
