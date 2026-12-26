//! Capability-specific audio builders and committed playback operations.
use super::{StoryHostContext, StoryEffect};
use hiraku_script::{ScriptDuration, ScriptType, SymbolId, Value};
use hiraku_script::native::{FromHksValue, HksScriptType, IntoHksValue, NativeError, NativeRegistry};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};

#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "MusicBuilder", handle_type = 40)]
struct MusicBuilder(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "SfxBuilder", handle_type = 41)]
struct SfxBuilder(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "NamedSfxBuilder", handle_type = 42)]
struct NamedSfxBuilder(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "VoiceBuilder", handle_type = 43)]
struct VoiceBuilder(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "AudioStopBuilder", handle_type = 44)]
struct AudioStopBuilder(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "AudioVolumeBuilder", handle_type = 45)]
struct AudioVolumeBuilder(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "MusicOperation", handle_type = 140)]
struct MusicOperation(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "SfxOperation", handle_type = 141)]
struct SfxOperation(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "VoiceOperation", handle_type = 142)]
struct VoiceOperation(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "AudioStopOperation", handle_type = 143)]
struct AudioStopOperation(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "AudioVolumeOperation", handle_type = 144)]
struct AudioVolumeOperation(u64);

#[derive(Clone, Debug, PartialEq, Eq)]
enum AudioStopTarget { Bgm, Named(String) }

impl HksScriptType for AudioStopTarget {
    fn hks_script_type<C>(registry: &mut NativeRegistry<C>) -> ScriptType {
        ScriptType::Enum {
            name: registry.define_type("AudioStopTarget"),
            arguments: Vec::new(),
            variants: [
                ("bgm".into(), Vec::new()),
                ("named".into(), vec![ScriptType::String]),
            ].into_iter().collect(),
        }
    }
}

impl AudioStopTarget {
    fn decode(value: &Value, expected: SymbolId) -> Result<Self, NativeError> {
        let Value::Typed { type_id, value } = value else {
            return Err(NativeError::TypeMismatch("AudioStopTarget"));
        };
        if *type_id != expected { return Err(NativeError::TypeMismatch("AudioStopTarget")); }
        let Value::Tuple(fields) = value.as_ref() else {
            return Err(NativeError::TypeMismatch("AudioStopTarget"));
        };
        match fields.as_slice() {
            [Value::Symbol(variant)] if variant == "bgm" => Ok(Self::Bgm),
            [Value::Symbol(variant), Value::String(channel)] if variant == "named" => {
                nonempty(channel)?;
                Ok(Self::Named(channel.clone()))
            }
            _ => Err(NativeError::TypeMismatch("AudioStopTarget")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum Channel { Music, Sfx, Voice }
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct PendingSound {
    channel: Channel,
    path: String,
    volume: f32,
    #[serde(default)]
    suppressed: bool,
    fade_in: Option<Duration>,
    channel_name: Option<String>,
    looped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    voices: Option<std::num::NonZeroU8>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum PendingAudio {
    Playback(PendingSound),
    Stop { channel: Option<String>, duration: Duration },
    Volume { channel: Option<String>, volume: f32, duration: Duration },
}
#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SoundState {
    next: u64,
    pending: BTreeMap<u64, PendingAudio>,
}
impl SoundState {
    pub(crate) fn discard_builders(&mut self) { self.pending.clear(); }
    pub(crate) fn has_pending_builders(&self) -> bool { !self.pending.is_empty() }
    fn insert(&mut self, pending: PendingAudio) -> Result<u64, NativeError> {
        let id = self.next.checked_add(1).ok_or_else(|| NativeError::message("audio handles exhausted"))?;
        self.next = id;
        self.pending.insert(id, pending);
        Ok(id)
    }
    fn begin(&mut self, channel: Channel, path: String) -> Result<u64, NativeError> {
        nonempty(&path)?;
        self.insert(PendingAudio::Playback(PendingSound {
            channel, path, volume: 1.0, suppressed: false, fade_in: None, channel_name: None,
            looped: channel == Channel::Music,
            voices: None,
        }))
    }
    fn sound(&mut self, id: u64, channel: Channel, named: bool) -> Result<&mut PendingSound, NativeError> {
        match self.pending.get_mut(&id) {
            Some(PendingAudio::Playback(sound)) if sound.channel == channel
                && (channel != Channel::Sfx || sound.channel_name.is_some() == named) => Ok(sound),
            _ => Err(NativeError::message("invalid or already committed audio builder")),
        }
    }
}
fn nonempty(value: &str) -> Result<(), NativeError> {
    if value.trim().is_empty() { Err(NativeError::message("audio key or channel must not be empty")) } else { Ok(()) }
}
fn gain(value: f64) -> Result<f32, NativeError> {
    if (0.0..=1.0).contains(&value) { Ok(value as f32) } else { Err(NativeError::message("audio volume must be between 0 and 1")) }
}
fn commit_sound(context: &mut StoryHostContext, id: u64, channel: Channel, named: bool) -> Result<u64, NativeError> {
    let sound = context.sound.sound(id, channel, named)?;
    if sound.voices.is_some() && sound.looped {
        return Err(NativeError::message("a looping sound cannot use a rotating voice pool"));
    }
    let Some(PendingAudio::Playback(sound)) = context.sound.pending.remove(&id) else { unreachable!() };
    let PendingSound { channel, path, volume, fade_in, channel_name, looped, voices, suppressed } = sound;
    let effect = match channel {
        Channel::Music => StoryEffect::PlayBgm { channel: channel_name, path, volume, fade_in, looped },
        Channel::Sfx => match channel_name {
            Some(channel) => StoryEffect::PlaySfxChannel { channel, path, volume, fade_in, looped, voices },
            None => StoryEffect::PlaySfx { path, volume, fade_in },
        },
        Channel::Voice => StoryEffect::PlayVoice { path, volume, suppressed, channel: channel_name },
    };
    let operation = context.submit_operation([effect], Value::Unit)?;
    let kind = match channel { Channel::Music => 140, Channel::Sfx => 141, Channel::Voice => 142 };
    context.register_operation_kind(operation, kind)?;
    Ok(operation)
}
pub(crate) fn register(registry: &mut NativeRegistry<StoryHostContext>) {
    api::register_hks(registry).expect("audio API registration must be consistent");
    channel_api::register_hks(registry).expect("audio channel API registration must be consistent");
    guide_api::register_hks(registry).expect("guide channel API registration must be consistent");
    let target_id = registry.define_type("AudioStopTarget");
    let target = AudioStopTarget::hks_script_type(registry);
    let result = AudioStopBuilder::hks_script_type(registry);
    let stop = registry.register_selector_raw_fn("audio", "stop", hiraku_script::NativeEffect::Effect,
        move |context, call| {
            let [target] = call.arguments.as_slice() else {
                return Err(NativeError::Arity { expected: 1, actual: call.arguments.len() });
            };
            let channel = match AudioStopTarget::decode(&target.value, target_id)? {
                AudioStopTarget::Bgm => None,
                AudioStopTarget::Named(channel) => Some(channel),
            };
            context.sound.insert(PendingAudio::Stop { channel, duration: Duration::ZERO })
                .map(|id| AudioStopBuilder(id).into_hks_value())
        }).expect("typed audio stop registers once");
    registry.set_signature(stop, hiraku_script::FunctionSignature {
        receiver: None, parameters: vec![target.clone()], variadic: None, result,
        auto_bounds: Vec::new(),
    }).expect("audio stop exposes its target enum schema");
    registry.set_authoring_metadata(
        stop,
        hiraku_script::NativeAuthoringMeta::new()
            .with_display_label("Stop Audio")
            .with_category("Audio")
            .with_parameters(vec![
                hiraku_script::NativeParamAuthoringMeta::from_rust_ident("target")
                    .with_display_label("Target"),
            ]),
    ).expect("audio stop authoring metadata");
    let volume = registry.register_selector_raw_fn("audio", "volume", hiraku_script::NativeEffect::Effect,
        move |context, call| {
            let [target, volume] = call.arguments.as_slice() else {
                return Err(NativeError::Arity { expected: 2, actual: call.arguments.len() });
            };
            let volume = gain(f64::from_hks_value(&volume.value)?)?;
            let channel = match &target.value {
                Value::String(name) => { nonempty(name)?; Some(name.clone()) }
                value => match AudioStopTarget::decode(value, target_id)? {
                    AudioStopTarget::Bgm => None,
                    AudioStopTarget::Named(name) => Some(name),
                },
            };
            context.sound.insert(PendingAudio::Volume { channel, volume, duration: Duration::ZERO })
                .map(|id| AudioVolumeBuilder(id).into_hks_value())
        }).expect("typed audio volume registers once");
    let result = AudioVolumeBuilder::hks_script_type(registry);
    registry.set_signature(volume, hiraku_script::FunctionSignature {
        receiver: None, parameters: vec![ScriptType::Union(vec![ScriptType::String, target]), ScriptType::Float],
        variadic: None, result,
        auto_bounds: Vec::new(),
    }).expect("audio volume exposes named channels and the main score");
    registry.set_authoring_metadata(
        volume,
        hiraku_script::NativeAuthoringMeta::new()
            .with_display_label("Set Audio Volume")
            .with_category("Audio")
            .with_parameters(vec![
                hiraku_script::NativeParamAuthoringMeta::from_rust_ident("target")
                    .with_display_label("Target"),
                hiraku_script::NativeParamAuthoringMeta::from_rust_ident("volume")
                    .with_display_label("Volume")
                    .with_subtype("multiplier")
                    .with_range(hiraku_script::NativeRangeMeta {
                        min: hiraku_script::AuthoringFloat(0.0),
                        max: hiraku_script::AuthoringFloat(1.0),
                        step: Some(hiraku_script::AuthoringFloat(0.01)),
                        soft_min: Some(hiraku_script::AuthoringFloat(0.0)),
                        soft_max: Some(hiraku_script::AuthoringFloat(1.0)),
                        unit: None,
                        decimals: Some(2),
                    }),
            ]),
    ).expect("audio volume authoring metadata");
    registry.removed_function("stopBgm", "use audio.stop(.bgm).time(duration)").expect("removed music stop diagnostic");
    registry.removed_function("stopVoice", "use audio.stopVoice()").expect("removed voice stop diagnostic");
    for owner in ["MusicBuilder", "NamedSfxBuilder"] {
        registry.removed_selector(owner, "looping", "use .looped()").expect("removed audio loop modifier");
    }
    for owner in ["MusicBuilder", "SfxBuilder", "NamedSfxBuilder"] {
        registry.removed_selector(owner, "fadeIn", "use .time(duration)").expect("removed audio fade");
        registry.removed_selector(owner, "fade", "use .time(duration)").expect("removed audio fade");
    }
    for (name, help) in [
        ("audio.stop", "use audio.stop(.bgm) or audio.stop(.named(channel)), then .time(duration)"),
        ("audio.volume", "use audio.volume(channel, volume).time(duration)"),
        ("MusicBuilder.time", "time requires Duration; use .time(200ms)"),
        ("SfxBuilder.time", "time requires Duration; use .time(200ms)"),
        ("NamedSfxBuilder.time", "time requires Duration; use .time(200ms)"),
        ("AudioStopBuilder.time", "time requires Duration; use .time(200ms)"),
        ("AudioVolumeBuilder.time", "time requires Duration; use .time(200ms)"),
    ] {
        registry.set_migration_hint(hiraku_script::native::stable_builtin_id(name), help).expect("audio migration hint");
    }
}
#[hiraku_script::hks_module("playback", effect = effect)]
mod guide_api {
    use super::{NativeError, StoryEffect, StoryHostContext, nonempty};
    #[hks(name = "playGuide", label = "Play Guide Voice", category = "Audio")]
    fn play_guide(
        context: &mut StoryHostContext,
        #[hks(label = "Voice", asset = "voice")] name: String,
    ) -> Result<(), NativeError> {
        nonempty(&name)?;
        context.push_effect(StoryEffect::PlayGuide(name));
        Ok(())
    }
}

#[hiraku_script::hks_module("audio", effect = effect)]
mod channel_api {
    use crate::script::capabilities::sound::{NativeError, StoryEffect, StoryHostContext};
    #[hks(name = "stopVoice")]
    fn stop_voice(context: &mut StoryHostContext) -> Result<(), NativeError> {
        context.push_effect(StoryEffect::StopVoice); Ok(())
    }
    #[hks(name = "pauseVoice")]
    fn pause_voice(context: &mut StoryHostContext) -> Result<(), NativeError> {
        context.push_effect(StoryEffect::VoicePaused(true)); Ok(())
    }
    #[hks(name = "resumeVoice")]
    fn resume_voice(context: &mut StoryHostContext) -> Result<(), NativeError> {
        context.push_effect(StoryEffect::VoicePaused(false)); Ok(())
    }
}
#[hiraku_script::hks_module(effect = effect)]
mod api {
    use crate::script::capabilities::sound::{AudioStopBuilder, AudioStopOperation, AudioVolumeBuilder, AudioVolumeOperation, Channel, MusicBuilder, MusicOperation, NamedSfxBuilder, NativeError, PendingAudio, ScriptDuration, SfxBuilder, SfxOperation, StoryEffect, StoryHostContext, Value, VoiceBuilder, VoiceOperation, commit_sound, gain, nonempty};
    #[hks(name = "bgm", label = "Play Music", category = "Audio")]
    pub(crate) fn bgm(context: &mut StoryHostContext, #[hks(label = "Music", asset = "music")] path: String) -> Result<MusicBuilder, NativeError> {
        context.sound.begin(Channel::Music, path).map(MusicBuilder)
    }
    #[hks(name = "sfx", label = "Play SFX", category = "Audio")]
    fn sfx(context: &mut StoryHostContext, #[hks(label = "SFX", asset = "sfx")] path: String) -> Result<SfxBuilder, NativeError> {
        context.sound.begin(Channel::Sfx, path).map(SfxBuilder)
    }
    #[hks(name = "voice", label = "Play Voice", category = "Audio")]
    fn voice(context: &mut StoryHostContext, #[hks(label = "Voice", asset = "voice")] path: String) -> Result<VoiceBuilder, NativeError> {
        context.sound.begin(Channel::Voice, path).map(VoiceBuilder)
    }
    #[hks(name = "channel", selector = "MusicBuilder", receiver, label = "Channel", fluent(group = "Audio", order = 14))]
    fn music_channel(context: &mut StoryHostContext, builder: MusicBuilder, #[hks(label = "Channel")] name: String) -> Result<MusicBuilder, NativeError> {
        nonempty(&name)?; context.sound.sound(builder.0, Channel::Music, false)?.channel_name = Some(name); Ok(builder)
    }
    #[hks(name = "channel", selector = "SfxBuilder", receiver, label = "Channel", fluent(group = "Audio", order = 12))]
    fn sfx_channel(context: &mut StoryHostContext, builder: SfxBuilder, #[hks(label = "Channel")] name: String) -> Result<NamedSfxBuilder, NativeError> {
        nonempty(&name)?; context.sound.sound(builder.0, Channel::Sfx, false)?.channel_name = Some(name); Ok(NamedSfxBuilder(builder.0))
    }
    #[hks(name = "channel", selector = "NamedSfxBuilder", receiver, label = "Channel", fluent(group = "Audio", order = 12))]
    fn named_sfx_channel(context: &mut StoryHostContext, builder: NamedSfxBuilder, #[hks(label = "Channel")] name: String) -> Result<NamedSfxBuilder, NativeError> {
        nonempty(&name)?; context.sound.sound(builder.0, Channel::Sfx, true)?.channel_name = Some(name); Ok(builder)
    }
    #[hks(name = "looped", selector = "MusicBuilder", receiver, label = "Looped", fluent(group = "Audio", order = 12))]
    fn music_looped(context: &mut StoryHostContext, builder: MusicBuilder, #[hks(label = "Looped", seed = true)] enabled: Option<bool>) -> Result<MusicBuilder, NativeError> {
        context.sound.sound(builder.0, Channel::Music, false)?.looped = enabled.unwrap_or(true); Ok(builder)
    }
    #[hks(name = "looped", selector = "NamedSfxBuilder", receiver, label = "Looped", fluent(group = "Audio", order = 14))]
    fn sfx_looped(context: &mut StoryHostContext, builder: NamedSfxBuilder, #[hks(label = "Looped", seed = true)] enabled: Option<bool>) -> Result<NamedSfxBuilder, NativeError> {
        context.sound.sound(builder.0, Channel::Sfx, true)?.looped = enabled.unwrap_or(true); Ok(builder)
    }
    #[hks(name = "voices", selector = "NamedSfxBuilder", receiver, label = "Max Voices", fluent(group = "Audio", order = 16))]
    fn sfx_voices(context: &mut StoryHostContext, builder: NamedSfxBuilder, #[hks(label = "Voices", range(1, 255, step = 1, soft_min = 1, soft_max = 16), seed = 4)] count: i64) -> Result<NamedSfxBuilder, NativeError> {
        let count = u8::try_from(count).ok().and_then(std::num::NonZeroU8::new)
            .ok_or_else(|| NativeError::message("sound voices must be between 1 and 255"))?;
        context.sound.sound(builder.0, Channel::Sfx, true)?.voices = (count.get() > 1).then_some(count);
        Ok(builder)
    }
    #[hks(name = "time", selector = "AudioStopBuilder", receiver, label = "Fade Duration", fluent(group = "Timing", order = 10))]
    fn stop_time(context: &mut StoryHostContext, builder: AudioStopBuilder, #[hks(label = "Duration")] value: ScriptDuration) -> Result<AudioStopBuilder, NativeError> {
        let value = crate::script::capabilities::duration(value)?;
        match context.sound.pending.get_mut(&builder.0) {
            Some(PendingAudio::Stop { duration, .. }) => *duration = value,
            _ => return Err(NativeError::message("invalid or committed audio stop builder")),
        } Ok(builder)
    }
    #[hks(name = "time", selector = "AudioVolumeBuilder", receiver, label = "Fade Duration", fluent(group = "Timing", order = 10))]
    fn volume_time(context: &mut StoryHostContext, builder: AudioVolumeBuilder, #[hks(label = "Duration")] value: ScriptDuration) -> Result<AudioVolumeBuilder, NativeError> {
        let value = crate::script::capabilities::duration(value)?;
        match context.sound.pending.get_mut(&builder.0) {
            Some(PendingAudio::Volume { duration, .. }) => *duration = value,
            _ => return Err(NativeError::message("invalid or committed audio volume builder")),
        } Ok(builder)
    }
    #[hks(name = "commit", selector = "AudioStopBuilder", receiver, statement_commit)]
    fn stop_commit(context: &mut StoryHostContext, builder: AudioStopBuilder) -> Result<AudioStopOperation, NativeError> {
        if !matches!(context.sound.pending.get(&builder.0), Some(PendingAudio::Stop { .. })) {
            return Err(NativeError::message("invalid or committed audio stop builder"));
        }
        let Some(PendingAudio::Stop { channel, duration }) = context.sound.pending.remove(&builder.0) else { unreachable!() };
        let effect = match channel {
            Some(channel) => StoryEffect::StopSfxChannel { channel, duration },
            None => StoryEffect::StopBgm { duration },
        };
        let operation = context.submit_operation([effect], Value::Unit)?;
        context.register_operation_kind(operation, 143)?;
        Ok(AudioStopOperation(operation))
    }
    #[hks(name = "commit", selector = "AudioVolumeBuilder", receiver, statement_commit)]
    fn volume_commit(context: &mut StoryHostContext, builder: AudioVolumeBuilder) -> Result<AudioVolumeOperation, NativeError> {
        if !matches!(context.sound.pending.get(&builder.0), Some(PendingAudio::Volume { .. })) {
            return Err(NativeError::message("invalid or committed audio volume builder"));
        }
        let Some(PendingAudio::Volume { channel, volume, duration }) = context.sound.pending.remove(&builder.0) else { unreachable!() };
        let effect = match channel {
            Some(channel) => StoryEffect::SetSfxChannelVolume { channel, volume, seconds: duration.as_secs_f64() },
            None => StoryEffect::SetBgmVolume { volume, duration },
        };
        let operation = context.submit_operation([effect], Value::Unit)?;
        context.register_operation_kind(operation, 144)?;
        Ok(AudioVolumeOperation(operation))
    }
    #[hks(name = "volume", selector = "MusicBuilder", receiver, label = "Volume", fluent(group = "Audio", order = 10))]
    fn music_volume(context: &mut StoryHostContext, builder: MusicBuilder, #[hks(label = "Volume", subtype = "multiplier", range(0.0, 1.0, step = 0.01, soft_min = 0.0, soft_max = 1.0, decimals = 2), seed = 1.0)] volume: f64) -> Result<MusicBuilder, NativeError> {
        let volume = gain(volume)?;
        context.sound.sound(builder.0, Channel::Music, false)?.volume = volume; Ok(builder)
    }
    #[hks(name = "time", selector = "MusicBuilder", receiver, label = "Fade Duration", fluent(group = "Timing", order = 20))]
    pub(crate) fn music_time(context: &mut StoryHostContext, builder: MusicBuilder, #[hks(label = "Duration")] value: ScriptDuration) -> Result<MusicBuilder, NativeError> {
        let value = crate::script::capabilities::duration(value)?;
        context.sound.sound(builder.0, Channel::Music, false)?.fade_in = (!value.is_zero()).then_some(value); Ok(builder)
    }
    #[hks(name = "commit", selector = "MusicBuilder", receiver, statement_commit)]
    pub(crate) fn music_commit(context: &mut StoryHostContext, builder: MusicBuilder) -> Result<MusicOperation, NativeError> {
        commit_sound(context, builder.0, Channel::Music, false).map(MusicOperation)
    }
    #[hks(name = "await", selector = "MusicBuilder", receiver, effect = control)]
    fn music_await(context: &mut StoryHostContext, builder: MusicBuilder) -> Result<(), NativeError> {
        let operation = music_commit(context, builder)?;
        context.validate_operation_kind(operation.0, 140)?;
        context.await_operation(operation.0)
    }
    #[hks(name = "volume", selector = "SfxBuilder", receiver, label = "Volume", fluent(group = "Audio", order = 10))]
    fn sfx_volume(context: &mut StoryHostContext, builder: SfxBuilder, #[hks(label = "Volume", subtype = "multiplier", range(0.0, 1.0, step = 0.01, soft_min = 0.0, soft_max = 1.0, decimals = 2), seed = 1.0)] volume: f64) -> Result<SfxBuilder, NativeError> {
        let volume = gain(volume)?;
        context.sound.sound(builder.0, Channel::Sfx, false)?.volume = volume; Ok(builder)
    }
    #[hks(name = "time", selector = "SfxBuilder", receiver, label = "Fade Duration", fluent(group = "Timing", order = 20))]
    fn sfx_time(context: &mut StoryHostContext, builder: SfxBuilder, #[hks(label = "Duration")] value: ScriptDuration) -> Result<SfxBuilder, NativeError> {
        let value = crate::script::capabilities::duration(value)?;
        context.sound.sound(builder.0, Channel::Sfx, false)?.fade_in = (!value.is_zero()).then_some(value); Ok(builder)
    }
    #[hks(name = "commit", selector = "SfxBuilder", receiver, statement_commit)]
    fn sfx_commit(context: &mut StoryHostContext, builder: SfxBuilder) -> Result<SfxOperation, NativeError> {
        commit_sound(context, builder.0, Channel::Sfx, false).map(SfxOperation)
    }
    #[hks(name = "await", selector = "SfxBuilder", receiver, effect = control)]
    fn sfx_await(context: &mut StoryHostContext, builder: SfxBuilder) -> Result<(), NativeError> {
        let operation = sfx_commit(context, builder)?;
        context.validate_operation_kind(operation.0, 141)?;
        context.await_operation(operation.0)
    }
    #[hks(name = "volume", selector = "NamedSfxBuilder", receiver, label = "Volume", fluent(group = "Audio", order = 10))]
    fn named_sfx_volume(context: &mut StoryHostContext, builder: NamedSfxBuilder, #[hks(label = "Volume", subtype = "multiplier", range(0.0, 1.0, step = 0.01, soft_min = 0.0, soft_max = 1.0, decimals = 2), seed = 1.0)] volume: f64) -> Result<NamedSfxBuilder, NativeError> {
        let volume = gain(volume)?;
        context.sound.sound(builder.0, Channel::Sfx, true)?.volume = volume; Ok(builder)
    }
    #[hks(name = "time", selector = "NamedSfxBuilder", receiver, label = "Fade Duration", fluent(group = "Timing", order = 20))]
    fn named_sfx_time(context: &mut StoryHostContext, builder: NamedSfxBuilder, #[hks(label = "Duration")] value: ScriptDuration) -> Result<NamedSfxBuilder, NativeError> {
        let value = crate::script::capabilities::duration(value)?;
        context.sound.sound(builder.0, Channel::Sfx, true)?.fade_in = (!value.is_zero()).then_some(value); Ok(builder)
    }
    #[hks(name = "commit", selector = "NamedSfxBuilder", receiver, statement_commit)]
    fn named_sfx_commit(context: &mut StoryHostContext, builder: NamedSfxBuilder) -> Result<SfxOperation, NativeError> {
        commit_sound(context, builder.0, Channel::Sfx, true).map(SfxOperation)
    }
    #[hks(name = "await", selector = "NamedSfxBuilder", receiver, effect = control)]
    fn named_sfx_await(context: &mut StoryHostContext, builder: NamedSfxBuilder) -> Result<(), NativeError> {
        let operation = named_sfx_commit(context, builder)?;
        context.validate_operation_kind(operation.0, 141)?;
        context.await_operation(operation.0)
    }
    /// Retain the recording for dialogue history without starting a playback operation.
    #[hks(name = "enabled", selector = "VoiceBuilder", receiver, label = "Enabled", fluent(group = "Audio", order = 14))]
    fn voice_enabled(context: &mut StoryHostContext, builder: VoiceBuilder, #[hks(label = "Enabled", seed = true)] enabled: bool) -> Result<VoiceBuilder, NativeError> {
        context.sound.sound(builder.0, Channel::Voice, false)?.suppressed = !enabled; Ok(builder)
    }
    #[hks(name = "channel", selector = "VoiceBuilder", receiver, label = "Channel", fluent(group = "Audio", order = 12))]
    fn voice_channel(context: &mut StoryHostContext, builder: VoiceBuilder, #[hks(label = "Channel")] name: String) -> Result<VoiceBuilder, NativeError> {
        nonempty(&name)?;
        context.sound.sound(builder.0, Channel::Voice, false)?.channel_name = Some(name);
        Ok(builder)
    }
    #[hks(name = "volume", selector = "VoiceBuilder", receiver, label = "Volume", fluent(group = "Audio", order = 10))]
    fn voice_volume(context: &mut StoryHostContext, builder: VoiceBuilder, #[hks(label = "Volume", subtype = "multiplier", range(0.0, 1.0, step = 0.01, soft_min = 0.0, soft_max = 1.0, decimals = 2), seed = 1.0)] volume: f64) -> Result<VoiceBuilder, NativeError> {
        let volume = gain(volume)?;
        context.sound.sound(builder.0, Channel::Voice, false)?.volume = volume; Ok(builder)
    }
    #[hks(name = "commit", selector = "VoiceBuilder", receiver, statement_commit)]
    fn voice_commit(context: &mut StoryHostContext, builder: VoiceBuilder) -> Result<VoiceOperation, NativeError> {
        commit_sound(context, builder.0, Channel::Voice, false).map(VoiceOperation)
    }
    #[hks(name = "await", selector = "VoiceBuilder", receiver, effect = control)]
    fn voice_await(context: &mut StoryHostContext, builder: VoiceBuilder) -> Result<(), NativeError> {
        let operation = voice_commit(context, builder)?;
        context.validate_operation_kind(operation.0, 142)?;
        context.await_operation(operation.0)
    }
    #[hks(name = "await", selector = "AudioStopBuilder", receiver, effect = control)]
    fn stop_await(context: &mut StoryHostContext, builder: AudioStopBuilder) -> Result<(), NativeError> {
        let operation = stop_commit(context, builder)?;
        context.validate_operation_kind(operation.0, 143)?;
        context.await_operation(operation.0)
    }
    #[hks(name = "await", selector = "AudioVolumeBuilder", receiver, effect = control)]
    fn volume_await(context: &mut StoryHostContext, builder: AudioVolumeBuilder) -> Result<(), NativeError> {
        let operation = volume_commit(context, builder)?;
        context.validate_operation_kind(operation.0, 144)?;
        context.await_operation(operation.0)
    }
    #[hks(name = "await", selector = "MusicOperation", receiver, effect = control)]
    fn music_operation_await(context: &mut StoryHostContext, operation: MusicOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(operation.0, 140)?;
        context.await_operation(operation.0)
    }
    #[hks(name = "cancel", selector = "MusicOperation", receiver, effect = control)]
    fn music_operation_cancel(context: &mut StoryHostContext, operation: MusicOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(operation.0, 140)?;
        context.cancel_operation(operation.0)
    }
    #[hks(name = "await", selector = "SfxOperation", receiver, effect = control)]
    pub(crate) fn sfx_operation_await(context: &mut StoryHostContext, operation: SfxOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(operation.0, 141)?;
        context.await_operation(operation.0)
    }
    #[hks(name = "cancel", selector = "SfxOperation", receiver, effect = control)]
    fn sfx_operation_cancel(context: &mut StoryHostContext, operation: SfxOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(operation.0, 141)?;
        context.cancel_operation(operation.0)
    }
    #[hks(name = "await", selector = "VoiceOperation", receiver, effect = control)]
    fn voice_operation_await(context: &mut StoryHostContext, operation: VoiceOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(operation.0, 142)?;
        context.await_operation(operation.0)
    }
    #[hks(name = "cancel", selector = "VoiceOperation", receiver, effect = control)]
    pub(crate) fn voice_operation_cancel(context: &mut StoryHostContext, operation: VoiceOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(operation.0, 142)?;
        context.cancel_operation(operation.0)
    }
    #[hks(name = "await", selector = "AudioStopOperation", receiver, effect = control)]
    fn audiostop_operation_await(context: &mut StoryHostContext, operation: AudioStopOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(operation.0, 143)?;
        context.await_operation(operation.0)
    }
    #[hks(name = "cancel", selector = "AudioStopOperation", receiver, effect = control)]
    fn audiostop_operation_cancel(context: &mut StoryHostContext, operation: AudioStopOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(operation.0, 143)?;
        context.cancel_operation(operation.0)
    }
    #[hks(name = "await", selector = "AudioVolumeOperation", receiver, effect = control)]
    fn audiovolume_operation_await(context: &mut StoryHostContext, operation: AudioVolumeOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(operation.0, 144)?;
        context.await_operation(operation.0)
    }
    #[hks(name = "cancel", selector = "AudioVolumeOperation", receiver, effect = control)]
    fn audiovolume_operation_cancel(context: &mut StoryHostContext, operation: AudioVolumeOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(operation.0, 144)?;
        context.cancel_operation(operation.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::capabilities::compile_story_bytecode;
    

    #[test]
    fn capabilities_reject_unsupported_modifiers_before_submission() {
        for source in [
            "voice(\"voice/alice\").time(1s)",
            "voice(\"voice/alice\").looped()",
            "sfx(\"sound/bell\").looped()",
            "audio.stop(.bgm).volume(0.5)",
            "audio.stop(.named(\"alice\")).looped()",
            "audio.stop(\"alice\")",
            "stopBgm()",
            "stopVoice()",
            "audio.stopVoice().await()",
            "audio.stopVoice().time(1s)",
            "audio.stop(.voice)",
            "audio.stop(.named(1))",
            "bgm(\"theme\").looping()",
            "sfx(\"wind\").channel(\"ambient\").looping()",
            "bgm(\"theme\").fadeIn(200)",
            "audio.stop(.named(\"alice\"), 200)",
            "audio.volume(\"alice\", 0.5, 2)",
            "let op = bgm(\"theme\")\nop.time(1s)",
        ] {
            assert!(compile_story_bytecode("audio.hks", source).is_err(), "{source}");
        }
        compile_story_bytecode("audio.hks",
            "bgm(\"theme\").channel(\"music\").looped(false).volume(0.5).time(1ms)\nsfx(\"wind\").channel(\"ambient\").looped().time(1s)\nvoice(\"alice\").channel(\"alice\").volume(0.5)\naudio.volume(\"ambient\", 0.2).time(1s)\naudio.stop(.named(\"ambient\")).time(1ms)\naudio.stop(.bgm).time(1ms)\naudio.stopVoice()").unwrap();
    }

    #[test]
    fn pending_audio_is_detached_once_and_duration_is_exact() {
        let mut context = StoryHostContext::default();
        let builder = api::bgm(&mut context, "theme".into()).unwrap();
        let builder = api::music_time(&mut context, builder, ScriptDuration::from_nanos(1)).unwrap();
        let snapshot = context.sound.clone();
        assert!(api::music_time(&mut context, builder, ScriptDuration::from_nanos(-1)).is_err());
        assert_eq!(context.sound, snapshot);
        let _operation = api::music_commit(&mut context, builder).unwrap();
        assert!(api::music_commit(&mut context, builder).is_err());
        assert!(context.sound.pending.is_empty());
    }

}

#[cfg(test)]
mod stop_tests {
    use super::*;
    use crate::script::capabilities::compile_story_bytecode;
    use crate::script::{story::{StoryRuntime, StoryRuntimeEvent}};

    #[test]
    fn music_and_named_sound_stop_futures_survive_snapshot_during_the_fade() {
        for (source, expected) in [
            ("audio.stop(.bgm).time(3s).await()\nlog(\"finished\")",
                StoryEffect::StopBgm { duration: Duration::from_secs(3) }),
            ("audio.stop(.named(\"ambient\")).time(0.000000001s).await()\nlog(\"finished\")",
                StoryEffect::StopSfxChannel { channel: "ambient".into(), duration: Duration::from_nanos(1) }),
            ("audio.volume(.bgm, 0.35).time(250ms).await()\nlog(\"finished\")",
                StoryEffect::SetBgmVolume { volume: 0.35, duration: Duration::from_millis(250) }),
        ] {
            let code = compile_story_bytecode("audio.hks", source).unwrap();
            let mut runtime = StoryRuntime::new(code.clone()).unwrap();
            let Some(StoryRuntimeEvent::TaskEffect { effect, .. }) = runtime.step().unwrap() else { panic!("stop operation") };
            assert_eq!(effect, expected);
            assert!(runtime.step().unwrap().is_none());
            let bytes = hiraku_script::bhson::to_vec(&runtime.snapshot().unwrap()).unwrap();
            let mut restored = StoryRuntime::restore(code, hiraku_script::bhson::from_slice(&bytes).unwrap()).unwrap();
            let Some(StoryRuntimeEvent::TaskEffect { instance, effect, .. }) = restored.step().unwrap() else { panic!("restored stop operation") };
            assert_eq!(effect, expected);
            restored.complete_task_effect(instance).unwrap();
            assert!(matches!(restored.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Log(message))) if message == "finished"));
        }
    }

    #[test]
    fn voice_stop_is_immediate_unit_and_does_not_create_an_operation() {
        let code = compile_story_bytecode("audio.hks", "audio.stopVoice()\nlog(\"finished\")").unwrap();
        let mut runtime = StoryRuntime::new(code).unwrap();
        assert!(matches!(runtime.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::StopVoice))));
        assert!(matches!(runtime.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Log(message))) if message == "finished"));
    }
}

#[cfg(test)]
mod opaque_kind_tests {
    

}

#[cfg(test)]
mod operation_kind_tests {
    use super::*;

    #[test]
    fn forged_operation_kind_does_not_publish_control_actions() {
        let mut context = StoryHostContext::default();
        let builder = api::bgm(&mut context, "theme".into()).unwrap();
        let operation = api::music_commit(&mut context, builder).unwrap();
        assert!(api::sfx_operation_await(&mut context, SfxOperation(operation.0)).is_err());
        assert!(api::voice_operation_cancel(&mut context, VoiceOperation(operation.0)).is_err());
        assert!(context.operation_action.is_none());
        assert!(context.validate_operation_kind(operation.0, 140).is_ok());
    }
}
