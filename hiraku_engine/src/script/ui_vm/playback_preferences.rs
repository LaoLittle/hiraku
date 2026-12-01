//! Durable story pacing and audio mix, independent of scenario saves.
#[hiraku_script::hks_module("playback", effect = effect)]
mod api {
    use crate::script::ui_vm::{UiEffectHandle, UiVmContext};
    use crate::storage::{PreferenceChange, UserSettings};
    use crate::ui::UiEffect;
    use hiraku_script::native::NativeError;

    fn change(context: &mut UiVmContext, value: PreferenceChange) -> Result<UiEffectHandle, NativeError> {
        UserSettings::default().apply(&value).map_err(NativeError::message)?;
        Ok(context.insert_effect(UiEffect::SetPreference(value)))
    }

    #[hks(name = "storyDurationScale", effect = query)]
    fn story_duration_scale(context: &mut UiVmContext) -> Result<f64, NativeError> {
        Ok(f64::from(context.values.preferences().story_duration_scale))
    }

    #[hks(name = "setStoryDurationScale")]
    fn set_story_duration_scale(context: &mut UiVmContext, value: f64) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::StoryDurationScale(value as f32))
    }

    #[hks(name = "voiceSpeed", effect = query)]
    fn voice_speed(context: &mut UiVmContext) -> Result<f64, NativeError> {
        Ok(f64::from(context.values.preferences().voice_speed))
    }

    #[hks(name = "setVoiceSpeed")]
    fn set_voice_speed(context: &mut UiVmContext, value: f64) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::VoiceSpeed(value as f32))
    }

    #[hks(name = "syncVoiceSpeed", effect = query)]
    fn sync_voice_speed(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().sync_voice_speed)
    }

    #[hks(name = "setSyncVoiceSpeed")]
    fn set_sync_voice_speed(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::SyncVoiceSpeed(value))
    }

    #[hks(name = "cutVoiceOnAdvance", effect = query)]
    fn cut_voice_on_advance(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().cut_voice_on_advance)
    }

    #[hks(name = "setCutVoiceOnAdvance")]
    fn set_cut_voice_on_advance(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::CutVoiceOnAdvance(value))
    }

    #[hks(name = "duckBgm", effect = query)]
    fn duck_bgm(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().duck_bgm)
    }

    #[hks(name = "setDuckBgm")]
    fn set_duck_bgm(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::DuckBgm(value))
    }

    #[hks(name = "duckBgmLevel", effect = query)]
    fn duck_bgm_level(context: &mut UiVmContext) -> Result<f64, NativeError> {
        Ok(f64::from(context.values.preferences().duck_bgm_level))
    }

    #[hks(name = "setDuckBgmLevel")]
    fn set_duck_bgm_level(context: &mut UiVmContext, value: f64) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::DuckBgmLevel(value as f32))
    }

    #[hks(name = "movieVolume", effect = query)]
    fn movie_volume(context: &mut UiVmContext) -> Result<f64, NativeError> {
        Ok(f64::from(context.values.preferences().movie_volume))
    }

    #[hks(name = "setMovieVolume")]
    fn set_movie_volume(context: &mut UiVmContext, value: f64) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::MovieVolume(value as f32))
    }

    #[hks(name = "movieMuted", effect = query)]
    fn movie_muted(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().movie_muted)
    }

    #[hks(name = "setMovieMuted")]
    fn set_movie_muted(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::MovieMuted(value))
    }

    #[hks(name = "guideVolume", effect = query)]
    fn guide_volume(context: &mut UiVmContext) -> Result<f64, NativeError> {
        Ok(f64::from(context.values.preferences().guide_volume))
    }

    #[hks(name = "setGuideVolume")]
    fn set_guide_volume(context: &mut UiVmContext, value: f64) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::GuideVolume(value as f32))
    }

    #[hks(name = "guideMuted", effect = query)]
    fn guide_muted(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().guide_muted)
    }

    #[hks(name = "setGuideMuted")]
    fn set_guide_muted(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::GuideMuted(value))
    }

    #[hks(name = "masterMuted", effect = query)]
    fn master_muted(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().master_muted)
    }

    #[hks(name = "setMasterMuted")]
    fn set_master_muted(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::MasterMuted(value))
    }

    #[hks(name = "bgmMuted", effect = query)]
    fn bgm_muted(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().bgm_muted)
    }

    #[hks(name = "setBgmMuted")]
    fn set_bgm_muted(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::BgmMuted(value))
    }

    #[hks(name = "sfxMuted", effect = query)]
    fn sfx_muted(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().sfx_muted)
    }

    #[hks(name = "setSfxMuted")]
    fn set_sfx_muted(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::SfxMuted(value))
    }

    #[hks(name = "voiceMuted", effect = query)]
    fn voice_muted(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().voice_muted)
    }

    #[hks(name = "setVoiceMuted")]
    fn set_voice_muted(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::VoiceMuted(value))
    }

    #[hks(name = "playGuide")]
    fn play_guide(context: &mut UiVmContext, name: String) -> Result<UiEffectHandle, NativeError> {
        if name.is_empty() { return Err(NativeError::message("guide voice name must not be empty")); }
        Ok(context.insert_effect(UiEffect::PlayGuide { name }))
    }
}

pub(super) fn register(registry: &mut hiraku_script::native::NativeRegistry<crate::script::ui_vm::UiVmContext>) {
    api::register_hks(registry).expect("playback preference API registers once");
}
