//! Synchronous UI audio commands, not story coroutine futures.
//! Drafts publish only through the native commit hook. The immutable receipt has
//! no await/cancel API: callback evaluation returns commands for later ECS dispatch.
use std::collections::BTreeMap;

use hiraku_script::native::{NativeError, NativeRegistry};

use crate::ui::UiEffect;
use crate::script::ui_vm::UiVmContext;

#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "UiSfxBuilder", handle_type = 0x5549_5342)]
struct SfxBuilder(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "UiNamedSfxBuilder", handle_type = 0x5549_4E42)]
struct NamedSfxBuilder(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "UiAudioCommand", handle_type = 0x5549_4143)]
struct AudioCommand(u64);

#[derive(Clone, Debug, PartialEq)]
struct Sound {
    name: String,
    volume: f32,
    channel: Option<String>,
    looped: bool,
}

#[derive(Default)]
pub(super) struct AudioDrafts {
    next: u64,
    pending: BTreeMap<u64, Sound>,
}

pub(super) fn gain(value: f64) -> Result<f32, NativeError> {
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(NativeError::message("UI sound volume must be between 0 and 1"));
    }
    Ok(value as f32)
}

fn sound(context: &mut UiVmContext, id: u64, named: bool) -> Result<&mut Sound, NativeError> {
    context.audio.pending.get_mut(&id)
        .filter(|sound| sound.channel.is_some() == named)
        .ok_or_else(|| NativeError::message("invalid or committed UI audio builder"))
}

fn channel(value: String) -> Result<String, NativeError> {
    if value.trim().is_empty() {
        return Err(NativeError::message("sound channel must not be empty"));
    }
    Ok(value)
}

fn commit(context: &mut UiVmContext, id: u64, named: bool) -> Result<AudioCommand, NativeError> {
    sound(context, id, named)?;
    let effect = context.next_effect.checked_add(1)
        .ok_or_else(|| NativeError::message("UI effect identities exhausted"))?;
    let sound = context.audio.pending.remove(&id).expect("validated audio draft");
    let command = match sound.channel {
        Some(channel) => UiEffect::PlaySfxChannel {
            name: sound.name, volume: sound.volume, channel, looped: sound.looped,
        },
        None => UiEffect::PlaySfx { name: sound.name, volume: sound.volume },
    };
    context.next_effect = effect;
    context.effects.insert(effect, command);
    Ok(AudioCommand(effect))
}

pub(super) fn register(registry: &mut NativeRegistry<UiVmContext>) {
    api::register_hks(registry).expect("UI audio command API registration");
    for old in ["channel", "looped"] {
        registry.removed_selector("UiEffect", old,
            "configure sfx(...).channel(...).looped(...) before binding; UI audio bindings are immutable commands")
            .expect("removed generic UI audio modifier");
    }
}

#[hiraku_script::hks_module(effect = effect)]
mod api {
    use hiraku_script::native::NativeError;
    use crate::script::ui_vm::UiVmContext;
    use crate::script::ui_vm::audio::{SfxBuilder, NamedSfxBuilder, AudioCommand, Sound, gain, sound, channel, commit};

    #[hks(name = "sfx", label = "Play UI SFX", category = "Audio")]
    pub(super) fn sfx(
        context: &mut UiVmContext,
        #[hks(label = "SFX", asset = "sfx")] name: String,
        #[hks(label = "Volume", subtype = "multiplier", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] volume: Option<f64>,
    ) -> Result<SfxBuilder, NativeError> {
        if name.trim().is_empty() {
            return Err(NativeError::message("UI sound effect name must not be empty"));
        }
        let volume = gain(volume.unwrap_or(1.0))?;
        let id = context.audio.next.checked_add(1)
            .ok_or_else(|| NativeError::message("UI audio builder identities exhausted"))?;
        context.audio.next = id;
        context.audio.pending.insert(id, Sound { name, volume, channel: None, looped: false });
        Ok(SfxBuilder(id))
    }

    #[hks(name = "volume", selector = "UiSfxBuilder", receiver, label = "Volume", fluent(group = "Audio", order = 10))]
    pub(super) fn volume(
        context: &mut UiVmContext,
        builder: SfxBuilder,
        #[hks(name = "volume", label = "Volume", subtype = "multiplier", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] value: f64,
    ) -> Result<SfxBuilder, NativeError> {
        let value = gain(value)?;
        sound(context, builder.0, false)?.volume = value;
        Ok(builder)
    }
    #[hks(name = "volume", selector = "UiNamedSfxBuilder", receiver, label = "Volume", fluent(group = "Audio", order = 10))]
    fn named_volume(
        context: &mut UiVmContext,
        builder: NamedSfxBuilder,
        #[hks(name = "volume", label = "Volume", subtype = "multiplier", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] value: f64,
    ) -> Result<NamedSfxBuilder, NativeError> {
        let value = gain(value)?;
        sound(context, builder.0, true)?.volume = value;
        Ok(builder)
    }
    #[hks(name = "channel", selector = "UiSfxBuilder", receiver, label = "Channel", fluent(group = "Audio", order = 12))]
    pub(super) fn named(
        context: &mut UiVmContext,
        builder: SfxBuilder,
        #[hks(name = "channel", label = "Channel")] value: String,
    ) -> Result<NamedSfxBuilder, NativeError> {
        let value = channel(value)?;
        sound(context, builder.0, false)?.channel = Some(value);
        Ok(NamedSfxBuilder(builder.0))
    }
    #[hks(name = "channel", selector = "UiNamedSfxBuilder", receiver, label = "Channel", fluent(group = "Audio", order = 12))]
    fn rename(
        context: &mut UiVmContext,
        builder: NamedSfxBuilder,
        #[hks(name = "channel", label = "Channel")] value: String,
    ) -> Result<NamedSfxBuilder, NativeError> {
        let value = channel(value)?;
        sound(context, builder.0, true)?.channel = Some(value);
        Ok(builder)
    }
    #[hks(name = "looped", selector = "UiNamedSfxBuilder", receiver, label = "Looped", fluent(group = "Audio", order = 14))]
    pub(super) fn looped(
        context: &mut UiVmContext,
        builder: NamedSfxBuilder,
        #[hks(label = "Looped", seed = true)] enabled: bool,
    ) -> Result<NamedSfxBuilder, NativeError> {
        sound(context, builder.0, true)?.looped = enabled;
        Ok(builder)
    }
    #[hks(name = "commit", selector = "UiSfxBuilder", receiver, statement_commit)]
    pub(super) fn commit_sfx(context: &mut UiVmContext, builder: SfxBuilder) -> Result<AudioCommand, NativeError> {
        commit(context, builder.0, false)
    }
    #[hks(name = "commit", selector = "UiNamedSfxBuilder", receiver, statement_commit)]
    pub(super) fn commit_named_sfx(context: &mut UiVmContext, builder: NamedSfxBuilder) -> Result<AudioCommand, NativeError> {
        commit(context, builder.0, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{glossary::TermCatalog, script::ui::UiContext, texture::TextureCatalog};
    use hiraku_script::{ScriptDuration, Value};

    fn context() -> UiVmContext { UiVmContext::new(UiContext::default(), TermCatalog::default()) }

    #[test]
    fn ui_audio_drafts_publish_once_and_validate_kind_before_effects() {
        let mut context = context();
        let builder = api::sfx(&mut context, "click".into(), None).unwrap();
        let builder = api::volume(&mut context, builder, 0.5).unwrap();
        assert!(context.effects.is_empty());
        let named = api::named(&mut context, builder, "ambient".into()).unwrap();
        let before = context.audio.pending.clone();
        assert!(api::commit_sfx(&mut context, builder).is_err());
        assert_eq!(context.audio.pending, before);
        let named = api::looped(&mut context, named, true).unwrap();
        api::commit_named_sfx(&mut context, named).unwrap();
        assert!(api::commit_named_sfx(&mut context, named).is_err());
        assert!(matches!(context.effects.values().next(),
            Some(UiEffect::PlaySfxChannel { looped: true, volume, .. }) if *volume == 0.5));
        assert_eq!(context.effects.len(), 1);
    }

    fn component(body: &str) -> Result<crate::ui::ScreenSpec, crate::script::ui_vm::UiVmError> {
        crate::script::ui_vm::evaluate_ui_component_named_with_args(
            "memory://audio.hks", &format!(
                "canvas {{}}.onUpdate {{ delta: Duration -> {body} }}"),
            UiContext::default(), &TextureCatalog::default(), &TermCatalog::default(), &[crate::state::StoredValue::Map(BTreeMap::new())],
        )
    }

    #[test]
    fn ui_audio_bindings_and_unsupported_capabilities_are_compile_rejected() {
        for body in [
            "let sound = sfx(\"click\"); sound.volume(0.5)",
            "let sound = sfx(\"click\"); sound.channel(\"ambient\")",
            "sfx(\"click\").looped(true)",
            "sfx(\"click\").await()",
            "let sound = sfx(\"click\"); sound.cancel()",
            "bgm(\"music\")",
            "voice(\"voice\")",
        ] {
            assert!(component(body).is_err(), "{body}");
        }
    }

    #[test]
    fn voice_recall_defaults_to_full_gain_and_rejects_invalid_requests() {
        for (body, valid) in [
            ("audio.playVoice(\"voice/one\")", true),
            ("audio.playVoice(\"\")", false),
            ("audio.playVoice(\"voice/one\", 1.5)", false),
        ] {
            let screen = component(body).unwrap();
            let result = crate::script::ui_vm::evaluate_ui_callback_with_args(
                screen.on_update.as_ref().unwrap(), &BTreeMap::new(),
                &crate::ui::UiModels::default(), vec![Value::Duration(ScriptDuration::ZERO)],
            );
            if valid {
                assert_eq!(result.unwrap().0, vec![UiEffect::PlayVoice { name: "voice/one".into(), volume: 1.0 }]);
            } else {
                assert!(result.is_err(), "{body}");
            }
        }
    }

    #[test]
    fn ui_audio_callback_emits_one_immutable_named_command() {
        let screen = component("sfx(\"click\").volume(0.5).channel(\"ambient\").looped(true)").unwrap();
        let (effects, _) = crate::script::ui_vm::evaluate_ui_callback_with_args(
            screen.on_update.as_ref().unwrap(), &BTreeMap::new(),
            &crate::ui::UiModels::default(), vec![Value::Duration(ScriptDuration::ZERO)],
        ).unwrap();
        assert!(matches!(effects.as_slice(),
            [UiEffect::PlaySfxChannel { looped: true, channel, volume, .. }]
                if channel == "ambient" && *volume == 0.5));
    }
    #[test]
    fn ui_audio_factory_tail_remains_a_draft_until_its_caller_commits() {
        let screen = crate::script::ui_vm::evaluate_ui_component_named_with_args(
            "memory://audio_factory.hks",
            r#"global var calls: Int = 0
fn sound() -> UiSfxBuilder { calls += 1; sfx("click").volume(0.5) }
canvas {}.onUpdate { delta: Duration ->
    sound().channel("ambient").looped(true)
}"#,
            UiContext::default(), &TextureCatalog::default(), &TermCatalog::default(), &[crate::state::StoredValue::Map(BTreeMap::new())],
        ).unwrap();
        let (effects, globals) = crate::script::ui_vm::evaluate_ui_callback_with_args(
            screen.on_update.as_ref().unwrap(), &BTreeMap::new(),
            &crate::ui::UiModels::default(), vec![Value::Duration(ScriptDuration::ZERO)],
        ).unwrap();
        assert_eq!(globals.get("audio_factory.calls"), Some(&Value::Int(1)));
        assert!(matches!(effects.as_slice(),
            [UiEffect::PlaySfxChannel { looped: true, volume, .. }] if *volume == 0.5));
    }

    #[test]
    fn ui_bgm_controls_emit_play_and_stop_effects() {
        let play_screen = component("audio.playBgm(\"bgm/theme\", 0.75)").unwrap();
        let (play_effects, _) = crate::script::ui_vm::evaluate_ui_callback_with_args(
            play_screen.on_update.as_ref().unwrap(), &BTreeMap::new(),
            &crate::ui::UiModels::default(), vec![Value::Duration(ScriptDuration::ZERO)],
        ).unwrap();
        assert_eq!(
            play_effects,
            vec![UiEffect::PlayBgm { name: "bgm/theme".into(), volume: 0.75 }]
        );

        let stop_screen = component("audio.stopBgm()").unwrap();
        let (stop_effects, _) = crate::script::ui_vm::evaluate_ui_callback_with_args(
            stop_screen.on_update.as_ref().unwrap(), &BTreeMap::new(),
            &crate::ui::UiModels::default(), vec![Value::Duration(ScriptDuration::ZERO)],
        ).unwrap();
        assert_eq!(stop_effects, vec![UiEffect::StopBgm]);
    }
}

