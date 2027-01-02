use std::collections::BTreeMap;

use bevy::prelude::Resource;
use hiraku_script::hson;
use hiraku_storage::BufferedStorage as PlatformStorage;
use serde::{Deserialize, Serialize};

use super::StorageError;
use super::storage_base_path;

const USER_SETTINGS_PATH: &str = "hiraku.hson";
const USER_SETTINGS_KEY: &str = "hiraku";

mod reading;
pub use reading::{AutoVoice, ReadingPreferences};

/// User preferences are independent of story saves. Hosts consume display
/// preferences; dialogue and audio systems consume their own fields.
#[derive(Clone, Debug, PartialEq, Resource, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UserSettings {
    /// Host capability, never persisted or controlled by a story save.
    #[serde(skip)]
    pub display_available: bool,
    /// Hardware probe or an observed physical touch, not the user's layout choice.
    #[serde(skip)]
    pub touch_available: bool,
    /// Runtime synthesizer availability is not a preference or part of a save.
    #[serde(skip)]
    pub speech_available: bool,
    pub speak_unvoiced: bool,
    pub master_volume: f32,
    pub bgm_volume: f32,
    pub voice_volume: f32,
    pub sfx_volume: f32,
    pub master_muted: bool,
    pub bgm_muted: bool,
    pub voice_muted: bool,
    pub sfx_muted: bool,
    pub character_voice_volumes: BTreeMap<String, f32>,
    pub character_voice_muted: BTreeMap<String, bool>,
    /// Duration multiplier for the story clock. Zero finishes finite story delays immediately.
    pub story_duration_scale: f32,
    pub voice_speed: f32,
    pub sync_voice_speed: bool,
    pub cut_voice_on_advance: bool,
    pub duck_bgm: bool,
    /// Fraction of the ordinary BGM gain retained while a voice plays.
    pub duck_bgm_level: f32,
    pub movie_volume: f32,
    pub movie_muted: bool,
    pub guide_volume: f32,
    pub guide_muted: bool,
    /// Seconds per character at ordinary authored pacing; zero reveals instantly.
    pub text_interval: f32,
    /// Seconds after reveal and voice completion before automatic advancement.
    pub auto_delay: f32,
    pub reading: ReadingPreferences,
    pub fullscreen: bool,
    pub window_width: u32,
    pub window_height: u32,
    pub four_three: bool,
    /// Internal physical-to-logical render scale factor (e.g. `0.5`, `1.0`, `1.5`, `2.0`).
    /// Decouples offscreen render resolution from authored logical design `canvasSize`.
    pub render_scale: f32,
    pub screen_effects: bool,
    pub always_on_top: bool,
    pub cursor_hide_seconds: u32,
    pub pause_inactive: bool,
    pub taskbar_preview: bool,
    /// A declared `settings.hson` language id; `None` reads the scripts' own text.
    pub language: Option<String>,
    /// A second declared language shown beside `language`; `None` is off.
    pub secondary_language: Option<String>,
    #[serde(skip)]
    pub host_display: HostDisplayCapabilities,
}

/// Advertised by the active presentation backend, never restored from disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostDisplayCapabilities {
    pub window_level: bool,
    pub cursor_visibility: bool,
    pub taskbar_preview: bool,
    pub focus: bool,
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            display_available: false,
            touch_available: false,
            speech_available: false,
            speak_unvoiced: false,
            master_volume: 1.0,
            bgm_volume: 1.0,
            voice_volume: 1.0,
            sfx_volume: 1.0,
            master_muted: false,
            bgm_muted: false,
            voice_muted: false,
            sfx_muted: false,
            character_voice_volumes: BTreeMap::new(),
            character_voice_muted: BTreeMap::new(),
            story_duration_scale: 1.0,
            voice_speed: 1.0,
            sync_voice_speed: false,
            cut_voice_on_advance: false,
            duck_bgm: false,
            duck_bgm_level: 1.0,
            movie_volume: 1.0,
            movie_muted: false,
            guide_volume: 1.0,
            guide_muted: false,
            text_interval: 1.0 / Self::DEFAULT_TEXT_CPS,
            auto_delay: 2.0,
            reading: ReadingPreferences::default(),
            fullscreen: false,
            window_width: 1600,
            window_height: 900,
            four_three: false,
            render_scale: 1.0,
            screen_effects: true,
            always_on_top: false,
            cursor_hide_seconds: 0,
            pause_inactive: false,
            taskbar_preview: true,
            language: None,
            secondary_language: None,
            host_display: Default::default(),
        }
    }
}

/// Typed requests shared by UI and other embedding clients.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PreferenceChange {
    MasterVolume(f32),
    MasterMuted(bool),
    BgmMuted(bool),
    VoiceMuted(bool),
    SfxMuted(bool),
    CharacterVoiceVolume { character: String, volume: f32 },
    CharacterVoiceMuted { character: String, muted: bool },
    SpeakUnvoiced(bool),
    StoryDurationScale(f32),
    VoiceSpeed(f32),
    SyncVoiceSpeed(bool),
    CutVoiceOnAdvance(bool),
    DuckBgm(bool),
    DuckBgmLevel(f32),
    MovieVolume(f32),
    MovieMuted(bool),
    GuideVolume(f32),
    GuideMuted(bool),
    TextInterval(f32),
    AutoDelay(f32),
    HighlightRead(bool),
    SkipUnread(bool),
    ForceSkipUnread(bool),
    SkipAfterChoice(bool),
    AutoAfterChoice(bool),
    AutoSkipRead(bool),
    SkipTimeScale(f32),
    TextOnlySkip(bool),
    AutoVoice(AutoVoice),
    Theater(bool),
    Fullscreen(bool),
    Resolution { width: u32, height: u32 },
    FourThree(bool),
    RenderScale(f32),
    ScreenEffects(bool),
    AlwaysOnTop(bool),
    CursorHideSeconds(u32),
    PauseInactive(bool),
    TaskbarPreview(bool),
    Language(String),
    SecondaryLanguage(Option<String>),
}

impl UserSettings {
    pub(crate) const DEFAULT_TEXT_CPS: f32 = 30.0;

    pub(crate) fn text_interval_seconds(&self) -> f32 {
        self.text_interval
    }

    fn bus_gain(&self, volume: f32, muted: bool) -> f32 {
        if muted || self.master_muted { 0.0 } else { volume * self.master_volume }
    }

    pub(crate) fn bgm_gain(&self, duck: f32) -> f32 {
        self.bus_gain(self.bgm_volume * duck, self.bgm_muted)
    }

    pub(crate) fn voice_gain(&self) -> f32 { self.bus_gain(self.voice_volume, self.voice_muted) }
    pub(crate) fn character_voice_volume(&self, character: &str) -> f32 {
        self.character_voice_volumes.get(character).copied().unwrap_or(1.0)
    }
    pub(crate) fn character_voice_muted(&self, character: &str) -> bool {
        self.character_voice_muted.get(character).copied().unwrap_or(false)
    }
    pub(crate) fn voice_gain_for(&self, character: Option<&str>) -> f32 {
        let Some(character) = character else {
            return self.voice_gain();
        };
        if self.character_voice_muted(character) {
            return 0.0;
        }
        self.bus_gain(
            self.voice_volume * self.character_voice_volume(character),
            self.voice_muted,
        )
    }
    pub(crate) fn sfx_gain(&self) -> f32 { self.bus_gain(self.sfx_volume, self.sfx_muted) }
    pub(crate) fn movie_gain(&self) -> f32 { self.bus_gain(self.movie_volume, self.movie_muted) }
    pub(crate) fn guide_gain(&self) -> f32 { self.bus_gain(self.guide_volume, self.guide_muted) }

    pub fn apply(&mut self, change: &PreferenceChange) -> Result<(), String> {
        match *change {
            PreferenceChange::FourThree(value) => self.four_three = value,
            PreferenceChange::RenderScale(value) => {
                self.render_scale = bounded(
                    value,
                    crate::HirakuCanvas::MIN_RENDER_SCALE,
                    crate::HirakuCanvas::MAX_RENDER_SCALE,
                )?;
            }
            PreferenceChange::ScreenEffects(value) => self.screen_effects = value,
            PreferenceChange::AlwaysOnTop(value) => self.always_on_top = value,
            PreferenceChange::CursorHideSeconds(value) => self.cursor_hide_seconds = value,
            PreferenceChange::PauseInactive(value) => self.pause_inactive = value,
            PreferenceChange::TaskbarPreview(value) => self.taskbar_preview = value,
            // Membership is checked against `settings.hson` by the caller.
            PreferenceChange::Language(ref value) => self.language = Some(value.clone()),
            PreferenceChange::SecondaryLanguage(ref value) => self.secondary_language = value.clone(),
            PreferenceChange::MasterVolume(value) => self.master_volume = bounded(value, 0.0, 1.0)?,
            PreferenceChange::MasterMuted(value) => self.master_muted = value,
            PreferenceChange::BgmMuted(value) => self.bgm_muted = value,
            PreferenceChange::VoiceMuted(value) => self.voice_muted = value,
            PreferenceChange::SfxMuted(value) => self.sfx_muted = value,
            PreferenceChange::CharacterVoiceVolume { ref character, volume } => {
                if character.trim().is_empty() {
                    return Err("voice character must not be empty".into());
                }
                self.character_voice_volumes
                    .insert(character.clone(), bounded(volume, 0.0, 1.0)?);
            }
            PreferenceChange::CharacterVoiceMuted { ref character, muted } => {
                if character.trim().is_empty() {
                    return Err("voice character must not be empty".into());
                }
                self.character_voice_muted.insert(character.clone(), muted);
            }
            PreferenceChange::SpeakUnvoiced(value) => self.speak_unvoiced = value,
            PreferenceChange::StoryDurationScale(value) => {
                self.story_duration_scale = bounded(value, 0.0, 2.0)?;
                if self.sync_voice_speed {
                    self.voice_speed = value.recip().clamp(1.0, 3.0);
                }
            }
            PreferenceChange::VoiceSpeed(value) => {
                let speed = bounded(value, 1.0, 3.0)?;
                if !self.sync_voice_speed {
                    self.voice_speed = speed;
                }
            }
            PreferenceChange::SyncVoiceSpeed(value) => {
                self.sync_voice_speed = value;
                if value {
                    self.voice_speed = self.story_duration_scale.recip().clamp(1.0, 3.0);
                }
            }
            PreferenceChange::CutVoiceOnAdvance(value) => self.cut_voice_on_advance = value,
            PreferenceChange::DuckBgm(value) => self.duck_bgm = value,
            PreferenceChange::DuckBgmLevel(value) => self.duck_bgm_level = bounded(value, 0.0, 1.0)?,
            PreferenceChange::MovieVolume(value) => self.movie_volume = bounded(value, 0.0, 1.0)?,
            PreferenceChange::MovieMuted(value) => self.movie_muted = value,
            PreferenceChange::GuideVolume(value) => self.guide_volume = bounded(value, 0.0, 1.0)?,
            PreferenceChange::GuideMuted(value) => self.guide_muted = value,
            PreferenceChange::TextInterval(value) => {
                self.text_interval = bounded(value, 0.0, 10.0)?;
            }
            PreferenceChange::AutoDelay(value) => self.auto_delay = bounded(value, 0.0, 10.0)?,
            PreferenceChange::HighlightRead(v) => self.reading.highlight_read = v,
            PreferenceChange::SkipUnread(v) => self.reading.skip_unread = v,
            PreferenceChange::ForceSkipUnread(v) => self.reading.force_skip_unread = v,
            PreferenceChange::SkipAfterChoice(v) => self.reading.skip_after_choice = v,
            PreferenceChange::AutoAfterChoice(v) => self.reading.auto_after_choice = v,
            PreferenceChange::AutoSkipRead(v) => self.reading.auto_skip_read = v,
            PreferenceChange::SkipTimeScale(v) => self.reading.skip_time_scale = bounded(v, 0.0, 1.0)?,
            PreferenceChange::TextOnlySkip(v) => self.reading.text_only_skip = v,
            PreferenceChange::AutoVoice(v) => self.reading.auto_voice = v,
            PreferenceChange::Theater(v) => self.reading.theater = v,
            PreferenceChange::Fullscreen(value) => self.fullscreen = value,
            PreferenceChange::Resolution { width, height } => {
                if !(640..=7680).contains(&width) || !(360..=4320).contains(&height) {
                    return Err("window resolution must be between 640x360 and 7680x4320".into());
                }
                self.window_width = width;
                self.window_height = height;
            }
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), String> {
        bounded(self.reading.skip_time_scale, 0.0, 1.0)?;
        for value in [
            self.master_volume,
            self.bgm_volume,
            self.voice_volume,
            self.sfx_volume,
            self.duck_bgm_level,
            self.movie_volume,
            self.guide_volume,
        ]
        .into_iter()
        .chain(self.character_voice_volumes.values().copied())
        {
            bounded(value, 0.0, 1.0)?;
        }
        bounded(self.story_duration_scale, 0.0, 2.0)?;
        bounded(self.voice_speed, 1.0, 3.0)?;
        bounded(self.text_interval, 0.0, 10.0)?;
        bounded(self.auto_delay, 0.0, 10.0)?;
        bounded(
            self.render_scale,
            crate::HirakuCanvas::MIN_RENDER_SCALE,
            crate::HirakuCanvas::MAX_RENDER_SCALE,
        )?;
        let mut checked = self.clone();
        checked.apply(&PreferenceChange::Resolution {
            width: self.window_width,
            height: self.window_height,
        })
    }
}

fn bounded(value: f32, min: f32, max: f32) -> Result<f32, String> {
    if value.is_finite() && (min..=max).contains(&value) {
        Ok(value)
    } else {
        Err(format!(
            "setting must be finite and between {min} and {max}"
        ))
    }
}

fn overlay_preferences(base: &mut hson::HsonMap, saved: hson::HsonMap) {
    for (key, value) in saved {
        match (base.get_mut(&key), value) {
            (Some(hson::HsonValue::Map(old)), hson::HsonValue::Map(new)) => overlay_preferences(old, new),
            (_, value) => { base.insert(key, value); }
        }
    }
}

pub(crate) fn read_user_settings(defaults: hson::HsonMap) -> Result<UserSettings, StorageError> {
    read_user_settings_at(&storage_base_path(), defaults)
}

pub(crate) fn read_user_settings_at(
    base: &std::path::Path,
    mut defaults: hson::HsonMap,
) -> Result<UserSettings, StorageError> {
    if let Some(payload) = settings_storage_at(base).read(USER_SETTINGS_KEY)? {
        let source = std::str::from_utf8(&payload)
            .map_err(|error| StorageError::HsonData(format!("settings are not UTF-8: {error}")))?;
        let saved = hson::from_str::<hson::HsonMap>(source).map_err(|error| {
            StorageError::HsonData(error.render_with_options(
                USER_SETTINGS_PATH, source, hiraku_script::RenderOptions::terminal(),
            ))
        })?;
        overlay_preferences(&mut defaults, saved);
    }
    let settings = hson::from_value::<UserSettings>(hson::HsonValue::Map(defaults))
        .map_err(|error| StorageError::HsonData(error.to_string()))?;
    settings.validate().map_err(StorageError::HsonData)?;
    Ok(settings)
}

pub(crate) fn write_user_settings(settings: &UserSettings) -> Result<(), StorageError> {
    settings.validate().map_err(StorageError::HsonData)?;
    let payload =
        hson::to_string(settings).map_err(|error| StorageError::HsonData(error.to_string()))?;
    settings_storage().enqueue_write(USER_SETTINGS_KEY, payload.as_bytes())?;
    Ok(())
}

pub(super) fn settings_storage() -> PlatformStorage {
    settings_storage_at(&storage_base_path())
}

fn settings_storage_at(base: &std::path::Path) -> PlatformStorage {
    PlatformStorage::new(base.join("config"), "hiraku.config", "hson")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linked_voice_speed_obeys_voice_limits_including_instant_story_speed() {
        let mut settings = UserSettings::default();
        settings.apply(&PreferenceChange::SyncVoiceSpeed(true)).unwrap();
        for (duration, speed) in [(2.0, 1.0), (0.5, 2.0), (0.0, 3.0)] {
            settings.apply(&PreferenceChange::StoryDurationScale(duration)).unwrap();
            assert_eq!(settings.voice_speed, speed);
        }
        settings.apply(&PreferenceChange::SyncVoiceSpeed(false)).unwrap();
        settings.apply(&PreferenceChange::VoiceSpeed(1.5)).unwrap();
        assert_eq!(settings.story_duration_scale, 0.0);
        assert_eq!(settings.voice_speed, 1.5);
    }

    #[test]
    fn project_preferences_fill_fields_absent_from_older_user_files() {
        let mut defaults = hson::from_str(".{ reading: .{ highlightRead: true }, bgmVolume: 0.4 }").unwrap();
        let saved = hson::from_str(".{ reading: .{ autoAfterChoice: false }, bgmVolume: 0.75 }").unwrap();
        overlay_preferences(&mut defaults, saved);
        let settings: UserSettings = hson::from_value(hson::HsonValue::Map(defaults)).unwrap();
        assert_eq!(settings.bgm_volume, 0.75);
        assert!(settings.reading.highlight_read);
        assert!(!settings.reading.auto_after_choice);
    }
    #[test]
    fn preferences_roundtrip_without_a_filesystem() {
        let mut settings = UserSettings::default();
        settings
            .apply(&PreferenceChange::TextInterval(0.02))
            .expect("valid interval");
        settings
            .apply(&PreferenceChange::MasterVolume(0.5))
            .expect("valid volume");
        settings
            .apply(&PreferenceChange::CharacterVoiceVolume {
                character: "atr".into(),
                volume: 0.8,
            })
            .expect("valid character volume");
        settings
            .apply(&PreferenceChange::CharacterVoiceMuted {
                character: "cat".into(),
                muted: true,
            })
            .expect("valid character mute");
        let encoded = hson::to_string(&settings).expect("serialize preferences");
        assert!(encoded.contains("textInterval"));
        let decoded: UserSettings = hson::from_str(&encoded).expect("deserialize preferences");
        assert_eq!(decoded.text_interval, 0.02);
        assert_eq!(decoded.master_volume, 0.5);
        assert_eq!(decoded.character_voice_volume("atr"), 0.8);
        assert_eq!(decoded.character_voice_volume("unknown"), 1.0);
        assert!(decoded.character_voice_muted("cat"));
        assert_eq!(decoded.voice_gain_for(Some("atr")), 0.4);
        assert_eq!(decoded.voice_gain_for(Some("cat")), 0.0);
        decoded.validate().expect("valid persisted preferences");
    }
    #[test]
    fn invalid_preferences_do_not_mutate_existing_values() {
        let mut settings = UserSettings::default();
        assert!(
            settings
                .apply(&PreferenceChange::TextInterval(f32::NAN))
                .is_err()
        );
        assert!(settings.apply(&PreferenceChange::AutoDelay(-1.0)).is_err());
        assert_eq!(settings.text_interval, 1.0 / UserSettings::DEFAULT_TEXT_CPS);
        assert_eq!(settings.auto_delay, 2.0);
    }

    #[test]
    fn render_scale_persists_defaults_on_legacy_configs_and_rejects_invalid_values() {
        // Legacy hiraku.hson omitting `renderScale` must default cleanly to 1.0.
        let legacy: UserSettings =
            hson::from_str(".{ bgmVolume: 0.6, fourThree: true }").expect("legacy settings");
        assert_eq!(legacy.render_scale, 1.0);
        legacy.validate().expect("legacy settings validate");

        let mut settings = UserSettings::default();
        assert_eq!(settings.render_scale, 1.0);
        for valid in [0.25, 0.5, 1.0, 1.5, 2.0, 4.0] {
            settings
                .apply(&PreferenceChange::RenderScale(valid))
                .expect("valid render scale");
            assert_eq!(settings.render_scale, valid);
        }
        settings
            .apply(&PreferenceChange::RenderScale(1.5))
            .expect("valid render scale");
        let encoded = hson::to_string(&settings).expect("serialize settings");
        assert!(encoded.contains("renderScale"));
        let decoded: UserSettings = hson::from_str(&encoded).expect("deserialize settings");
        assert_eq!(decoded.render_scale, 1.5);
        decoded.validate().expect("roundtrip validates");

        for invalid in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.1, 8.0] {
            assert!(
                settings.apply(&PreferenceChange::RenderScale(invalid)).is_err(),
                "expected invalid render scale {invalid} to be rejected"
            );
            assert_eq!(
                settings.render_scale, 1.5,
                "rejected render scale {invalid} must not mutate existing value"
            );
        }
    }
}
