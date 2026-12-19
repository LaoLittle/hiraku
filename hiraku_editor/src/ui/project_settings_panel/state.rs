use super::persistence::{fmt_opt_f32, parse_opt_f32};
use super::*;

pub(super) const MAX_STARTUP_SCRIPT_CHIPS: usize = 60;

/// Top-level left-sidebar section inside the unified Preferences window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PreferencesSection {
    #[default]
    Editor,
    Project,
}

/// Request message to open the unified Preferences window on a specific sidebar section.
#[derive(Message, Clone, Copy, Debug, Default)]
pub struct OpenPreferencesRequest {
    pub section: PreferencesSection,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SettingsTab {
    #[default]
    General,
    Directories,
    InputPrinter,
    Localization,
    Preferences,
}

impl SettingsTab {
    pub(super) const ALL: [Self; 5] = [
        Self::General,
        Self::Directories,
        Self::InputPrinter,
        Self::Localization,
        Self::Preferences,
    ];

    pub(super) fn label(self) -> String {
        match self {
            Self::General => tr("project_settings.tab_general"),
            Self::Directories => tr("project_settings.tab_directories"),
            Self::InputPrinter => tr("project_settings.tab_input_printer"),
            Self::Localization => tr("project_settings.tab_localization"),
            Self::Preferences => tr("project_settings.tab_preferences"),
        }
    }
}

/// Resource storing draft edits and active section for the unified Preferences window.
#[derive(Resource, Default)]
pub struct ProjectSettingsPanelState {
    pub open: bool,
    pub section: PreferencesSection,
    pub(super) active_tab: SettingsTab,
    pub(super) doc: ProjectSettingsDocument,
    pub(super) canvas_preset: CanvasSizePreset,
    // Raw text buffers for numeric & helper inputs so users can type partial numbers smoothly.
    pub(super) canvas_w_text: String,
    pub(super) canvas_h_text: String,
    pub(super) startup_filter: String,
    pub(super) stick_threshold_text: String,
    pub(super) repeat_interval_text: String,
    pub(super) printer_hide_ms_text: String,
    // Add-language draft row.
    pub(super) new_lang_id: String,
    pub(super) new_lang_name: String,
    pub(super) new_lang_fallback: String,
    // Add-character-voice-volume draft row.
    pub(super) new_char_voice_id: String,
    pub(super) new_char_voice_vol: String,
    // Preference numeric buffers (empty = inherit engine default / omit key).
    pub(super) pref_master_vol: String,
    pub(super) pref_bgm_vol: String,
    pub(super) pref_voice_vol: String,
    pub(super) pref_sfx_vol: String,
    pub(super) pref_movie_vol: String,
    pub(super) pref_guide_vol: String,
    pub(super) pref_duck_bgm_level: String,
    pub(super) pref_text_interval: String,
    pub(super) pref_auto_delay: String,
    pub(super) pref_story_duration_scale: String,
    pub(super) pref_voice_speed: String,
    pub(super) pref_skip_time_scale: String,
    pub(super) status_message: Option<String>,
    pub(super) status_is_error: bool,
    pub dirty: bool,
    pub(super) startup_chips_dirty: bool,
    pub(super) pending_seed: bool,
    pub(super) pending_scroll_top: bool,
    pub(super) last_synced_icon_revision: u64,
    pub(super) last_hub_revision: u64,
    pub(super) last_lang_revision: u64,
    pub(super) last_theme_revision: u64,
}

impl ProjectSettingsPanelState {
    pub(super) fn load_from_project(&mut self, project: &EditorProject) {
        let settings_path = project.root.join("settings.hson");
        match ProjectSettingsDocument::load(&settings_path) {
            Ok(doc) => {
                self.doc = doc;
                self.status_message = None;
                self.status_is_error = false;
            }
            Err(err) => {
                let mut fallback = ProjectSettingsDocument::default();
                fallback.name = Some(project.name.clone());
                fallback.icon = project.settings_icon.clone();
                fallback.canvas_size = Some([project.canvas_size.0, project.canvas_size.1]);
                fallback.startup = Some(project.startup_script.clone());
                self.doc = fallback;
                self.status_message = Some(format!("Loaded fallback settings ({err})"));
                self.status_is_error = true;
            }
        }
        self.sync_buffers_from_doc();
        self.startup_filter.clear();
        self.new_lang_id.clear();
        self.new_lang_name.clear();
        self.new_lang_fallback.clear();
        self.new_char_voice_id.clear();
        self.new_char_voice_vol = "1.0".to_string();
        self.dirty = true;
        self.pending_scroll_top = true;
        self.last_synced_icon_revision = project.settings_icon_revision;
    }

    pub(super) fn sync_buffers_from_doc(&mut self) {
        let [w, h] = self.doc.canvas_size.unwrap_or([1920, 1080]);
        self.canvas_preset = CanvasSizePreset::from_dimensions((w, h));
        self.canvas_w_text = w.to_string();
        self.canvas_h_text = h.to_string();

        let gp = self.doc.gamepad_navigation.config_or_default();
        self.stick_threshold_text = format!("{}", gp.stick_threshold);
        self.repeat_interval_text = gp.repeat_interval_ms.to_string();
        self.printer_hide_ms_text = self.doc.printer.hide_duration_ms.to_string();

        let p = &self.doc.user_preferences;
        self.pref_master_vol = fmt_opt_f32(p.master_volume);
        self.pref_bgm_vol = fmt_opt_f32(p.bgm_volume);
        self.pref_voice_vol = fmt_opt_f32(p.voice_volume);
        self.pref_sfx_vol = fmt_opt_f32(p.sfx_volume);
        self.pref_movie_vol = fmt_opt_f32(p.movie_volume);
        self.pref_guide_vol = fmt_opt_f32(p.guide_volume);
        self.pref_duck_bgm_level = fmt_opt_f32(p.duck_bgm_level);
        self.pref_text_interval = fmt_opt_f32(p.text_interval);
        self.pref_auto_delay = fmt_opt_f32(p.auto_delay);
        self.pref_story_duration_scale = fmt_opt_f32(p.story_duration_scale);
        self.pref_voice_speed = fmt_opt_f32(p.voice_speed);
        self.pref_skip_time_scale = fmt_opt_f32(p.reading.skip_time_scale);
    }

    /// Parses all numeric string buffers back into `self.doc` before validation/save.
    pub(super) fn apply_numeric_buffers(&mut self) -> Result<(), String> {
        if let Some((w, h)) = self.canvas_preset.dimensions() {
            self.doc.canvas_size = Some([w, h]);
            self.canvas_w_text = w.to_string();
            self.canvas_h_text = h.to_string();
        } else {
            let (w, h) = validate_canvas_dimensions(&self.canvas_w_text, &self.canvas_h_text)?;
            self.doc.canvas_size = Some([w, h]);
        }

        if let GamepadNavigationDoc::Custom(ref mut cfg) = self.doc.gamepad_navigation {
            cfg.stick_threshold = self
                .stick_threshold_text
                .trim()
                .parse()
                .map_err(|_| {
                    format!(
                        "Invalid stickThreshold `{}`",
                        self.stick_threshold_text.trim()
                    )
                })?;
            cfg.repeat_interval_ms = self
                .repeat_interval_text
                .trim()
                .parse()
                .map_err(|_| {
                    format!(
                        "Invalid repeatIntervalMs `{}`",
                        self.repeat_interval_text.trim()
                    )
                })?;
        }

        let hide_trim = self.printer_hide_ms_text.trim();
        self.doc.printer.hide_duration_ms = if hide_trim.is_empty() {
            0
        } else {
            hide_trim
                .parse()
                .map_err(|_| format!("Invalid printer.hideDurationMs `{hide_trim}`"))?
        };

        let p = &mut self.doc.user_preferences;
        p.master_volume = parse_opt_f32(&self.pref_master_vol, "masterVolume")?;
        p.bgm_volume = parse_opt_f32(&self.pref_bgm_vol, "bgmVolume")?;
        p.voice_volume = parse_opt_f32(&self.pref_voice_vol, "voiceVolume")?;
        p.sfx_volume = parse_opt_f32(&self.pref_sfx_vol, "sfxVolume")?;
        p.movie_volume = parse_opt_f32(&self.pref_movie_vol, "movieVolume")?;
        p.guide_volume = parse_opt_f32(&self.pref_guide_vol, "guideVolume")?;
        p.duck_bgm_level = parse_opt_f32(&self.pref_duck_bgm_level, "duckBgmLevel")?;
        p.text_interval = parse_opt_f32(&self.pref_text_interval, "textInterval")?;
        p.auto_delay = parse_opt_f32(&self.pref_auto_delay, "autoDelay")?;
        p.story_duration_scale =
            parse_opt_f32(&self.pref_story_duration_scale, "storyDurationScale")?;
        p.voice_speed = parse_opt_f32(&self.pref_voice_speed, "voiceSpeed")?;
        p.reading.skip_time_scale =
            parse_opt_f32(&self.pref_skip_time_scale, "reading.skipTimeScale")?;

        Ok(())
    }
}

#[derive(Component, Default, Clone, Copy)]
pub struct ProjectSettingsBackdrop;

#[derive(Component, Default, Clone, Copy)]
pub struct ProjectSettingsFrame;

#[derive(Component, Default, Clone, Copy)]
pub struct ProjectSettingsHeader;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct PreferencesSidebar;

#[derive(Component, Clone, Copy)]
pub(super) struct PreferencesSectionBtn(pub(super) PreferencesSection);

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ProjectSettingsTabsBar;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ProjectSettingsFooter;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ProjectSettingsScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ProjectSettingsBody;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ProjectSettingsStatusText;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct StartupScriptChipsContainer;

#[derive(Component, Clone, Copy)]
pub(super) struct SettingsTabBtn(pub(super) SettingsTab);

#[derive(Component, Clone)]
pub(super) struct InitialSettingsFieldValue(pub(super) String);

#[derive(Component, Clone)]
pub(super) struct SettingsFieldInput(pub(super) SettingsFieldKey);

#[derive(Clone, Debug)]
pub(super) enum SettingsFieldKey {
    Name,
    Id,
    Icon,
    CanvasW,
    CanvasH,
    Startup,
    StartupFilter,
    TexturesDir,
    CharactersDir,
    BackgroundsDir,
    BgmDir,
    SoundeffectsDir,
    VoiceDir,
    MoviesDir,
    ResRoot,
    FontsPath,
    StickThreshold,
    RepeatIntervalMs,
    PrinterHideMs,
    LocOriginal,
    LocLangId(usize),
    LocLangName(usize),
    LocLangFallback(usize),
    NewLangId,
    NewLangName,
    NewLangFallback,
    PrefMasterVol,
    PrefBgmVol,
    PrefVoiceVol,
    PrefSfxVol,
    PrefMovieVol,
    PrefGuideVol,
    PrefDuckBgmLevel,
    PrefTextInterval,
    PrefAutoDelay,
    PrefStoryDurationScale,
    PrefVoiceSpeed,
    PrefSkipTimeScale,
    CharVoiceVol(String),
    NewCharVoiceId,
    NewCharVoiceVol,
}

#[derive(Component, Clone, Copy)]
pub(super) struct CanvasPresetBtn(pub(super) CanvasSizePreset);

#[derive(Component, Clone)]
pub(super) struct StartupScriptChip(pub(super) String);

#[derive(Component, Clone, Copy)]
pub(super) enum SettingsBoolToggle {
    KeyboardFocus,
    RenderingHdr,
    GpNintendoConfirmEast,
    GpLeftTriggerConfirms,
    GpRightTriggerSkips,
    GpCardinalNav,
    PrinterClearOnAdvance,
    LocalizationEnabled,
    PrefMasterMuted,
    PrefBgmMuted,
    PrefVoiceMuted,
    PrefSfxMuted,
    PrefMovieMuted,
    PrefGuideMuted,
    PrefDuckBgm,
    PrefSyncVoiceSpeed,
    PrefCutVoiceOnAdvance,
    PrefScreenEffects,
    PrefFullscreen,
    PrefHighlightRead,
    PrefSkipUnread,
    PrefSkipAfterChoice,
    PrefAutoAfterChoice,
}

#[derive(Component, Clone, Copy)]
pub(super) struct TonemappingModeChip(pub(super) hiraku_engine::TonemappingMode);

#[derive(Component, Clone, Copy)]
pub(super) struct DebandDitherChip(pub(super) Option<bool>);

#[derive(Component, Clone, Copy)]
pub(super) enum GamepadModeChip {
    Disabled,
    EnabledDefault,
    Custom,
}

#[derive(Component, Clone)]
pub(super) struct SetOriginalLangChip(pub(super) String);

#[derive(Component, Clone, Copy)]
pub(super) struct RemoveLangBtn(pub(super) usize);

#[derive(Component, Clone)]
pub(super) struct RemoveCharVoiceVolBtn(pub(super) String);

#[derive(Component, Clone)]
pub(super) struct QuickFillCharVoiceChip(pub(super) String);

#[derive(Component, Clone)]
pub(super) struct AutoVoiceCycleChip(pub(super) Option<String>);
