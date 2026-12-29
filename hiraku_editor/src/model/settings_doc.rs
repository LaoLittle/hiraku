//! Structured, lossless `settings.hson` document model for Hiraku Editor.
//!
//! Covers the full `hiraku_engine::vfs::settings` and `hiraku_engine::storage::UserSettings`
//! schema (`name`, `id`, `icon`, `canvasSize`, `startup` / `boot.startup`, asset directories,
//! `keyboardFocus`, `gamepadNavigation`, `printer`, `blendSpace`, `rendering`, `localization`,
//! and `userPreferences`),
//! while preserving any unknown keys inside `userPreferences`, `userPreferences.reading`, and
//! the root map losslessly across parse -> edit -> serialize round trips.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use hiraku_script::hson::{self, HsonMap, HsonValue};

/// Structured `gamepadNavigation` table matching `hiraku_engine::input::HirakuGamepadNavigation`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GamepadNavigationConfig {
    pub nintendo_confirm_east: bool,
    pub left_trigger_confirms: bool,
    pub right_trigger_skips: bool,
    pub cardinal_navigation: bool,
    pub stick_threshold: f32,
    pub repeat_interval_ms: u32,
}

impl Default for GamepadNavigationConfig {
    fn default() -> Self {
        Self {
            nintendo_confirm_east: false,
            left_trigger_confirms: false,
            right_trigger_skips: false,
            cardinal_navigation: false,
            stick_threshold: 0.95,
            repeat_interval_ms: 70,
        }
    }
}

/// `settings.hson` `gamepadNavigation` accepts `false`/omitted, `true`, or a configuration map.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum GamepadNavigationDoc {
    #[default]
    Disabled,
    EnabledDefault,
    Custom(GamepadNavigationConfig),
}

impl GamepadNavigationDoc {
    pub fn is_enabled(&self) -> bool {
        !matches!(self, Self::Disabled)
    }

    pub fn config_or_default(&self) -> GamepadNavigationConfig {
        match self {
            Self::Custom(cfg) => *cfg,
            Self::Disabled | Self::EnabledDefault => GamepadNavigationConfig::default(),
        }
    }
}

/// `settings.hson` `printer` section (`clearOnAdvance`, `hideDurationMs`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrinterSettingsDoc {
    pub clear_on_advance: bool,
    pub hide_duration_ms: u64,
}

impl PrinterSettingsDoc {
    pub fn is_default(&self) -> bool {
        !self.clear_on_advance && self.hide_duration_ms == 0
    }
}

/// Single language declaration inside `settings.hson` `localization.languages`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LanguageEntryDoc {
    pub id: String,
    pub name: String,
    pub fallback: Option<String>,
}

/// `settings.hson` `localization` section.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalizationDoc {
    pub original: String,
    pub languages: Vec<LanguageEntryDoc>,
}

impl LocalizationDoc {
    /// Validates `localization` using the exact rules enforced by `hiraku_engine::vfs::settings`.
    pub fn validate(&self) -> Result<(), String> {
        let mut ids = BTreeSet::new();
        for lang in &self.languages {
            if lang.id.is_empty() || lang.id.contains([',', '"', '\n', '\r']) {
                return Err(format!(
                    "language id `{}` must be nonempty and contain no CSV separators",
                    lang.id
                ));
            }
            if !ids.insert(lang.id.as_str()) {
                return Err(format!("language `{}` is declared twice", lang.id));
            }
        }
        if !ids.contains(self.original.as_str()) {
            return Err(format!(
                "original language `{}` must be listed in `languages`",
                self.original
            ));
        }
        for lang in &self.languages {
            let mut seen = BTreeSet::from([lang.id.as_str()]);
            let mut next = lang.fallback.as_deref();
            while let Some(fb) = next {
                if !ids.contains(fb) {
                    return Err(format!(
                        "language `{}` falls back to undeclared `{fb}`",
                        lang.id
                    ));
                }
                if !seen.insert(fb) {
                    return Err(format!("language `{}` has a fallback cycle", lang.id));
                }
                next = self
                    .languages
                    .iter()
                    .find(|c| c.id == fb)
                    .and_then(|c| c.fallback.as_deref());
            }
        }
        Ok(())
    }

    /// Returns the translation lookup chain for `language` (empty for `original`).
    pub fn fallback_chain<'a>(&'a self, language: &'a str) -> Vec<&'a str> {
        let mut chain = Vec::new();
        let mut next = Some(language);
        while let Some(id) = next.filter(|id| *id != self.original && !chain.contains(id)) {
            chain.push(id);
            next = self
                .languages
                .iter()
                .find(|c| c.id == id)
                .and_then(|c| c.fallback.as_deref());
        }
        chain
    }
}

/// `userPreferences.reading` sub-table matching `hiraku_engine::storage::ReadingPreferences`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReadingPreferencesDoc {
    pub highlight_read: Option<bool>,
    pub skip_unread: Option<bool>,
    pub force_skip_unread: Option<bool>,
    pub skip_after_choice: Option<bool>,
    pub auto_after_choice: Option<bool>,
    pub auto_skip_read: Option<bool>,
    pub skip_time_scale: Option<f32>,
    pub text_only_skip: Option<bool>,
    /// One of `"always"`, `"nextVoiced"`, `"never"`.
    pub auto_voice: Option<String>,
    pub theater: Option<bool>,
    /// Unknown keys inside `userPreferences.reading`, preserved losslessly.
    pub extra: HsonMap,
}

impl ReadingPreferencesDoc {
    pub fn is_empty(&self) -> bool {
        self.highlight_read.is_none()
            && self.skip_unread.is_none()
            && self.force_skip_unread.is_none()
            && self.skip_after_choice.is_none()
            && self.auto_after_choice.is_none()
            && self.auto_skip_read.is_none()
            && self.skip_time_scale.is_none()
            && self.text_only_skip.is_none()
            && self.auto_voice.is_none()
            && self.theater.is_none()
            && self.extra.is_empty()
    }
}

/// `settings.hson` `userPreferences` defaults matching `hiraku_engine::storage::UserSettings`,
/// with lossless preservation of any unknown custom preference keys.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UserPreferencesDoc {
    pub master_volume: Option<f32>,
    pub bgm_volume: Option<f32>,
    pub voice_volume: Option<f32>,
    pub sfx_volume: Option<f32>,
    pub movie_volume: Option<f32>,
    pub guide_volume: Option<f32>,
    pub master_muted: Option<bool>,
    pub bgm_muted: Option<bool>,
    pub voice_muted: Option<bool>,
    pub sfx_muted: Option<bool>,
    pub movie_muted: Option<bool>,
    pub guide_muted: Option<bool>,
    pub character_voice_volumes: BTreeMap<String, f32>,
    pub character_voice_muted: BTreeMap<String, bool>,
    pub story_duration_scale: Option<f32>,
    pub voice_speed: Option<f32>,
    pub sync_voice_speed: Option<bool>,
    pub cut_voice_on_advance: Option<bool>,
    pub speak_unvoiced: Option<bool>,
    pub duck_bgm: Option<bool>,
    pub duck_bgm_level: Option<f32>,
    pub text_interval: Option<f32>,
    pub auto_delay: Option<f32>,
    pub reading: ReadingPreferencesDoc,
    pub fullscreen: Option<bool>,
    pub window_width: Option<u32>,
    pub window_height: Option<u32>,
    pub four_three: Option<bool>,
    pub screen_effects: Option<bool>,
    pub always_on_top: Option<bool>,
    pub cursor_hide_seconds: Option<u32>,
    pub pause_inactive: Option<bool>,
    pub taskbar_preview: Option<bool>,
    pub language: Option<String>,
    pub secondary_language: Option<String>,
    /// Any additional or custom keys inside `userPreferences`, preserved losslessly.
    pub extra: HsonMap,
}

impl UserPreferencesDoc {
    pub fn is_empty(&self) -> bool {
        self.master_volume.is_none()
            && self.bgm_volume.is_none()
            && self.voice_volume.is_none()
            && self.sfx_volume.is_none()
            && self.movie_volume.is_none()
            && self.guide_volume.is_none()
            && self.master_muted.is_none()
            && self.bgm_muted.is_none()
            && self.voice_muted.is_none()
            && self.sfx_muted.is_none()
            && self.movie_muted.is_none()
            && self.guide_muted.is_none()
            && self.character_voice_volumes.is_empty()
            && self.character_voice_muted.is_empty()
            && self.story_duration_scale.is_none()
            && self.voice_speed.is_none()
            && self.sync_voice_speed.is_none()
            && self.cut_voice_on_advance.is_none()
            && self.speak_unvoiced.is_none()
            && self.duck_bgm.is_none()
            && self.duck_bgm_level.is_none()
            && self.text_interval.is_none()
            && self.auto_delay.is_none()
            && self.reading.is_empty()
            && self.fullscreen.is_none()
            && self.window_width.is_none()
            && self.window_height.is_none()
            && self.four_three.is_none()
            && self.screen_effects.is_none()
            && self.always_on_top.is_none()
            && self.cursor_hide_seconds.is_none()
            && self.pause_inactive.is_none()
            && self.taskbar_preview.is_none()
            && self.language.is_none()
            && self.secondary_language.is_none()
            && self.extra.is_empty()
    }
}

/// Complete, lossless model of a project's `settings.hson` file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectSettingsDocument {
    pub name: Option<String>,
    pub id: Option<String>,
    pub icon: Option<String>,
    pub canvas_size: Option<[u32; 2]>,
    pub startup: Option<String>,
    /// Legacy `boot: .{ startup: "..." }` override, preserved when present.
    pub boot_startup: Option<String>,
    pub textures_dir: Option<String>,
    pub characters_dir: Option<String>,
    pub backgrounds_dir: Option<String>,
    pub bgm_dir: Option<String>,
    pub soundeffects_dir: Option<String>,
    pub voice_dir: Option<String>,
    pub movies_dir: Option<String>,
    pub effects_dir: Option<String>,
    pub res_root: Option<String>,
    /// `fonts: .{ path: "..." }`
    pub fonts_path: Option<String>,
    pub keyboard_focus: bool,
    pub gamepad_navigation: GamepadNavigationDoc,
    pub printer: PrinterSettingsDoc,
    pub blend_space: hiraku_engine::BlendSpace,
    pub rendering: hiraku_engine::RenderingSettings,
    pub localization: Option<LocalizationDoc>,
    pub user_preferences: UserPreferencesDoc,
    /// Unknown top-level keys preserved losslessly across round trips.
    pub extra: HsonMap,
}

impl ProjectSettingsDocument {
    /// Returns the effective startup script path (`startup`, falling back to `boot.startup`).
    pub fn effective_startup(&self) -> Option<&str> {
        self.startup
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self.boot_startup.as_deref().filter(|s| !s.trim().is_empty()))
    }

    /// Loads and parses `settings.hson` from disk.
    pub fn load(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
        Self::parse(&raw)
    }

    /// Parses a `settings.hson` document from HSON text.
    pub fn parse(source: &str) -> Result<Self, String> {
        let mut data = hson::from_str::<HsonMap>(source)
            .map_err(|e| format!("Invalid settings.hson: {e}"))?;

        let name = take_opt_string(&mut data, "name")?;
        let id = take_opt_string(&mut data, "id")?;
        let icon = take_opt_string(&mut data, "icon")?;
        let canvas_size = parse_canvas_size(data.shift_remove("canvasSize"))?;
        let startup = take_opt_string(&mut data, "startup")?;

        let textures_dir = take_opt_string(&mut data, "texturesDir")?;
        let characters_dir = take_opt_string(&mut data, "charactersDir")?;
        let backgrounds_dir = take_opt_string(&mut data, "backgroundsDir")?;
        let bgm_dir = take_opt_string(&mut data, "bgmDir")?;
        let soundeffects_dir = take_opt_string(&mut data, "soundeffectsDir")?;
        let voice_dir = take_opt_string(&mut data, "voiceDir")?;
        let movies_dir = take_opt_string(&mut data, "moviesDir")?;
        let effects_dir = take_opt_string(&mut data, "effectsDir")?;
        let res_root = take_opt_string(&mut data, "resRoot")?;

        let fonts_path = match data.shift_remove("fonts") {
            None => None,
            Some(HsonValue::Map(mut f)) => {
                let path = take_opt_string(&mut f, "path")?;
                if !f.is_empty() {
                    let keys = f.keys().cloned().collect::<Vec<_>>().join(", ");
                    return Err(format!("unknown `fonts` setting(s): {keys}"));
                }
                path
            }
            Some(_) => return Err("`fonts` must be a map".to_string()),
        };

        let boot_startup = match data.shift_remove("boot") {
            None => None,
            Some(HsonValue::Map(mut b)) => {
                let s = take_opt_string(&mut b, "startup")?;
                if !b.is_empty() {
                    let keys = b.keys().cloned().collect::<Vec<_>>().join(", ");
                    return Err(format!("unknown `boot` setting(s): {keys}"));
                }
                s
            }
            Some(_) => return Err("`boot` must be a map".to_string()),
        };

        let keyboard_focus = take_opt_bool(&mut data, "keyboardFocus")?.unwrap_or(false);
        let gamepad_navigation = parse_gamepad_navigation(data.shift_remove("gamepadNavigation"))?;
        let printer = parse_printer(data.shift_remove("printer"))?;
        let blend_space = match data.shift_remove("blendSpace") {
            None => hiraku_engine::BlendSpace::default(),
            Some(val) => hson::from_value::<hiraku_engine::BlendSpace>(val)
                .map_err(|e| format!("Invalid `blendSpace`: {e}"))?,
        };
        let rendering = match data.shift_remove("rendering") {
            None => hiraku_engine::RenderingSettings::default(),
            Some(val) => hson::from_value::<hiraku_engine::RenderingSettings>(val)
                .map_err(|e| format!("Invalid `rendering`: {e}"))?,
        };
        let localization = parse_localization(data.shift_remove("localization"))?;
        let user_preferences = match data.shift_remove("userPreferences") {
            None => UserPreferencesDoc::default(),
            Some(HsonValue::Map(map)) => parse_user_preferences(map)?,
            Some(_) => return Err("`userPreferences` must be a map".to_string()),
        };

        Ok(Self {
            name,
            id,
            icon,
            canvas_size,
            startup,
            boot_startup,
            textures_dir,
            characters_dir,
            backgrounds_dir,
            bgm_dir,
            soundeffects_dir,
            voice_dir,
            movies_dir,
            effects_dir,
            res_root,
            fonts_path,
            keyboard_focus,
            gamepad_navigation,
            printer,
            blend_space,
            rendering,
            localization,
            user_preferences,
            extra: data,
        })
    }

    /// Validates this document against engine constraints, returning all detected issues.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        if let Some([w, h]) = self.canvas_size
            && (w == 0 || h == 0)
        {
            errors.push("`canvasSize` dimensions must be greater than zero".to_string());
        }

        if let GamepadNavigationDoc::Custom(cfg) = self.gamepad_navigation {
            if !(cfg.stick_threshold.is_finite()
                && cfg.stick_threshold > 0.0
                && cfg.stick_threshold <= 1.0)
            {
                errors.push(
                    "`gamepadNavigation.stickThreshold` must be > 0 and <= 1".to_string(),
                );
            }
            if cfg.repeat_interval_ms == 0 {
                errors.push("`gamepadNavigation.repeatIntervalMs` must be > 0".to_string());
            }
        }

        if let Some(ref loc) = self.localization
            && let Err(err) = loc.validate()
        {
            errors.push(format!("`localization`: {err}"));
        }

        validate_user_preferences(&self.user_preferences, &mut errors);

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// Parses and validates a `settings.hson` document from HSON text in one step.
    pub fn parse_and_validate(source: &str) -> Result<Self, String> {
        let doc = Self::parse(source)?;
        doc.validate().map_err(|errs| errs.join("; "))?;
        Ok(doc)
    }

    /// Serializes this document to clean, deterministic, engine-valid HSON for brand-new project
    /// scaffolding or standalone tests.
    ///
    /// **Important**: Never overwrite an existing user `settings.hson` file via `to_hson()`; live
    /// Project Settings edits must patch the working copy losslessly through `PropertySession` and
    /// `HsonSourceBackend` so comments, CRLF, tuple syntax, and unknown fields survive verbatim.
    pub fn to_hson(&self) -> String {
        let mut out = String::new();
        out.push_str(".{\n");

        push_opt_str(&mut out, 1, "name", self.name.as_deref());
        push_opt_str(&mut out, 1, "id", self.id.as_deref());
        push_opt_str(&mut out, 1, "icon", self.icon.as_deref());

        if let Some([w, h]) = self.canvas_size {
            out.push_str(&format!("    canvasSize: ({w}, {h}),\n"));
        }

        push_opt_str(&mut out, 1, "startup", self.startup.as_deref());
        if let Some(boot_s) = self.boot_startup.as_deref().filter(|s| !s.is_empty()) {
            out.push_str(&format!(
                "    boot: .{{ startup: {} }},\n",
                quote_str(boot_s)
            ));
        }

        push_opt_str(&mut out, 1, "resRoot", self.res_root.as_deref());
        push_opt_str(&mut out, 1, "texturesDir", self.textures_dir.as_deref());
        push_opt_str(&mut out, 1, "charactersDir", self.characters_dir.as_deref());
        push_opt_str(
            &mut out,
            1,
            "backgroundsDir",
            self.backgrounds_dir.as_deref(),
        );
        push_opt_str(&mut out, 1, "bgmDir", self.bgm_dir.as_deref());
        push_opt_str(
            &mut out,
            1,
            "soundeffectsDir",
            self.soundeffects_dir.as_deref(),
        );
        push_opt_str(&mut out, 1, "voiceDir", self.voice_dir.as_deref());
        push_opt_str(&mut out, 1, "moviesDir", self.movies_dir.as_deref());
        push_opt_str(&mut out, 1, "effectsDir", self.effects_dir.as_deref());

        if let Some(fp) = self.fonts_path.as_deref().filter(|s| !s.is_empty()) {
            out.push_str(&format!("    fonts: .{{ path: {} }},\n", quote_str(fp)));
        }

        if self.keyboard_focus {
            out.push_str("    keyboardFocus: true,\n");
        }

        match self.gamepad_navigation {
            GamepadNavigationDoc::Disabled => {}
            GamepadNavigationDoc::EnabledDefault => {
                out.push_str("    gamepadNavigation: true,\n");
            }
            GamepadNavigationDoc::Custom(cfg) => {
                out.push_str("    gamepadNavigation: .{\n");
                out.push_str(&format!(
                    "        nintendoConfirmEast: {},\n",
                    cfg.nintendo_confirm_east
                ));
                out.push_str(&format!(
                    "        leftTriggerConfirms: {},\n",
                    cfg.left_trigger_confirms
                ));
                out.push_str(&format!(
                    "        rightTriggerSkips: {},\n",
                    cfg.right_trigger_skips
                ));
                out.push_str(&format!(
                    "        cardinalNavigation: {},\n",
                    cfg.cardinal_navigation
                ));
                out.push_str(&format!(
                    "        stickThreshold: {},\n",
                    fmt_f32(cfg.stick_threshold)
                ));
                out.push_str(&format!(
                    "        repeatIntervalMs: {},\n",
                    cfg.repeat_interval_ms
                ));
                out.push_str("    },\n");
            }
        }

        if !self.printer.is_default() {
            out.push_str("    printer: .{\n");
            out.push_str(&format!(
                "        clearOnAdvance: {},\n",
                self.printer.clear_on_advance
            ));
            out.push_str(&format!(
                "        hideDurationMs: {},\n",
                self.printer.hide_duration_ms
            ));
            out.push_str("    },\n");
        }

        if !self.blend_space.is_default() {
            out.push_str(&format!(
                "    blendSpace: .{},\n",
                self.blend_space.as_str()
            ));
        }

        if !self.rendering.is_default() {
            out.push_str("    rendering: .{\n");
            out.push_str(&format!("        hdr: {},\n", self.rendering.hdr));
            out.push_str(&format!(
                "        tonemapping: {},\n",
                quote_str(self.rendering.tonemapping.as_str())
            ));
            if let Some(dither) = self.rendering.deband_dither {
                out.push_str(&format!("        debandDither: {dither},\n"));
            }
            out.push_str("    },\n");
        }

        if let Some(ref loc) = self.localization {
            out.push_str("    localization: .{\n");
            out.push_str(&format!("        original: {},\n", quote_str(&loc.original)));
            out.push_str("        languages: [\n");
            for lang in &loc.languages {
                if let Some(fb) = lang.fallback.as_deref().filter(|s| !s.is_empty()) {
                    out.push_str(&format!(
                        "            .{{ id: {}, name: {}, fallback: {} }},\n",
                        quote_str(&lang.id),
                        quote_str(&lang.name),
                        quote_str(fb),
                    ));
                } else {
                    out.push_str(&format!(
                        "            .{{ id: {}, name: {} }},\n",
                        quote_str(&lang.id),
                        quote_str(&lang.name),
                    ));
                }
            }
            out.push_str("        ],\n");
            out.push_str("    },\n");
        }

        if !self.user_preferences.is_empty() {
            out.push_str("    userPreferences: .{\n");
            serialize_user_preferences(&mut out, &self.user_preferences, 2);
            out.push_str("    },\n");
        }

        for (k, v) in &self.extra {
            out.push_str(&format!(
                "    {}: {},\n",
                format_hson_key(k),
                format_hson_value(v, 1)
            ));
        }

        out.push_str("}\n");
        out
    }

    /// Validates and writes a brand-new `settings.hson` document to disk.
    ///
    /// Do not call this to persist edits on an existing project `settings.hson`; flush the
    /// lossless `EditorProject` working copy via `EditorProject::save_all_dirty()` instead.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Err(errs) = self.validate() {
            return Err(errs.join("; "));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
        }
        fs::write(path, self.to_hson())
            .map_err(|e| format!("Failed writing {}: {e}", path.display()))
    }
}

// ---------------------------------------------------------------------------
// Parsing helpers
// ---------------------------------------------------------------------------

fn take_opt_string(map: &mut HsonMap, key: &str) -> Result<Option<String>, String> {
    match map.shift_remove(key) {
        None | Some(HsonValue::Null) => Ok(None),
        Some(HsonValue::String(s)) => Ok(Some(s)),
        Some(_) => Err(format!("`{key}` must be a string")),
    }
}

fn take_opt_bool(map: &mut HsonMap, key: &str) -> Result<Option<bool>, String> {
    match map.shift_remove(key) {
        None | Some(HsonValue::Null) => Ok(None),
        Some(HsonValue::Bool(b)) => Ok(Some(b)),
        Some(_) => Err(format!("`{key}` must be a boolean")),
    }
}

fn take_opt_f32(map: &mut HsonMap, key: &str) -> Result<Option<f32>, String> {
    match map.shift_remove(key) {
        None | Some(HsonValue::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .map(|f| Some(f as f32))
            .ok_or_else(|| format!("`{key}` must be a number")),
    }
}

fn take_opt_u32(map: &mut HsonMap, key: &str) -> Result<Option<u32>, String> {
    match map.shift_remove(key) {
        None | Some(HsonValue::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .and_then(|u| u32::try_from(u).ok())
            .map(Some)
            .ok_or_else(|| format!("`{key}` must be a non-negative integer")),
    }
}

fn take_opt_u64(map: &mut HsonMap, key: &str) -> Result<Option<u64>, String> {
    match map.shift_remove(key) {
        None | Some(HsonValue::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("`{key}` must be a non-negative integer")),
    }
}

fn parse_canvas_size(value: Option<HsonValue>) -> Result<Option<[u32; 2]>, String> {
    let Some(val) = value else {
        return Ok(None);
    };
    let Some(arr) = val.as_array() else {
        return Err("`canvasSize` must be a 2-element tuple (width, height)".to_string());
    };
    if arr.len() != 2 {
        return Err("`canvasSize` requires exactly two dimensions: (width, height)".to_string());
    }
    let w = arr[0]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| "`canvasSize` width must be a positive integer".to_string())?;
    let h = arr[1]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| "`canvasSize` height must be a positive integer".to_string())?;
    if w == 0 || h == 0 {
        return Err("`canvasSize` dimensions must be greater than zero".to_string());
    }
    Ok(Some([w, h]))
}

fn parse_gamepad_navigation(value: Option<HsonValue>) -> Result<GamepadNavigationDoc, String> {
    match value {
        None | Some(HsonValue::Null) | Some(HsonValue::Bool(false)) => {
            Ok(GamepadNavigationDoc::Disabled)
        }
        Some(HsonValue::Bool(true)) => Ok(GamepadNavigationDoc::EnabledDefault),
        Some(HsonValue::Map(mut m)) => {
            let defaults = GamepadNavigationConfig::default();
            let cfg = GamepadNavigationConfig {
                nintendo_confirm_east: take_opt_bool(&mut m, "nintendoConfirmEast")?
                    .unwrap_or(defaults.nintendo_confirm_east),
                left_trigger_confirms: take_opt_bool(&mut m, "leftTriggerConfirms")?
                    .unwrap_or(defaults.left_trigger_confirms),
                right_trigger_skips: take_opt_bool(&mut m, "rightTriggerSkips")?
                    .unwrap_or(defaults.right_trigger_skips),
                cardinal_navigation: take_opt_bool(&mut m, "cardinalNavigation")?
                    .unwrap_or(defaults.cardinal_navigation),
                stick_threshold: take_opt_f32(&mut m, "stickThreshold")?
                    .unwrap_or(defaults.stick_threshold),
                repeat_interval_ms: take_opt_u32(&mut m, "repeatIntervalMs")?
                    .unwrap_or(defaults.repeat_interval_ms),
            };
            if !m.is_empty() {
                let keys = m.keys().cloned().collect::<Vec<_>>().join(", ");
                return Err(format!("unknown `gamepadNavigation` setting(s): {keys}"));
            }
            Ok(GamepadNavigationDoc::Custom(cfg))
        }
        Some(_) => Err("`gamepadNavigation` must be a boolean or map".to_string()),
    }
}

fn parse_printer(value: Option<HsonValue>) -> Result<PrinterSettingsDoc, String> {
    let Some(val) = value else {
        return Ok(PrinterSettingsDoc::default());
    };
    let HsonValue::Map(mut m) = val else {
        return Err("`printer` must be a map".to_string());
    };
    let clear_on_advance = take_opt_bool(&mut m, "clearOnAdvance")?.unwrap_or(false);
    let hide_duration_ms = take_opt_u64(&mut m, "hideDurationMs")?.unwrap_or(0);
    if !m.is_empty() {
        let keys = m.keys().cloned().collect::<Vec<_>>().join(", ");
        return Err(format!("unknown `printer` setting(s): {keys}"));
    }
    Ok(PrinterSettingsDoc {
        clear_on_advance,
        hide_duration_ms,
    })
}

fn parse_localization(value: Option<HsonValue>) -> Result<Option<LocalizationDoc>, String> {
    let Some(val) = value else {
        return Ok(None);
    };
    let HsonValue::Map(mut m) = val else {
        return Err("`localization` must be a map".to_string());
    };
    let original = take_opt_string(&mut m, "original")?
        .ok_or_else(|| "`localization.original` is required".to_string())?;
    let languages_val = m
        .shift_remove("languages")
        .ok_or_else(|| "`localization.languages` is required".to_string())?;
    let HsonValue::Array(items) = languages_val else {
        return Err("`localization.languages` must be an array".to_string());
    };
    if !m.is_empty() {
        let keys = m.keys().cloned().collect::<Vec<_>>().join(", ");
        return Err(format!("unknown `localization` setting(s): {keys}"));
    }

    let mut languages = Vec::with_capacity(items.len());
    for item in items {
        let HsonValue::Map(mut lm) = item else {
            return Err("each `localization.languages` entry must be a map".to_string());
        };
        let id = take_opt_string(&mut lm, "id")?
            .ok_or_else(|| "language entry is missing `id`".to_string())?;
        let name = take_opt_string(&mut lm, "name")?
            .ok_or_else(|| format!("language `{id}` is missing `name`"))?;
        let fallback = take_opt_string(&mut lm, "fallback")?;
        if !lm.is_empty() {
            let keys = lm.keys().cloned().collect::<Vec<_>>().join(", ");
            return Err(format!("unknown field(s) in language `{id}`: {keys}"));
        }
        languages.push(LanguageEntryDoc { id, name, fallback });
    }

    Ok(Some(LocalizationDoc {
        original,
        languages,
    }))
}

fn parse_reading_preferences(mut m: HsonMap) -> Result<ReadingPreferencesDoc, String> {
    let highlight_read = take_opt_bool(&mut m, "highlightRead")?;
    let skip_unread = take_opt_bool(&mut m, "skipUnread")?;
    let force_skip_unread = take_opt_bool(&mut m, "forceSkipUnread")?;
    let skip_after_choice = take_opt_bool(&mut m, "skipAfterChoice")?;
    let auto_after_choice = take_opt_bool(&mut m, "autoAfterChoice")?;
    let auto_skip_read = take_opt_bool(&mut m, "autoSkipRead")?;
    let skip_time_scale = take_opt_f32(&mut m, "skipTimeScale")?;
    let text_only_skip = take_opt_bool(&mut m, "textOnlySkip")?;
    let auto_voice = take_opt_string(&mut m, "autoVoice")?;
    let theater = take_opt_bool(&mut m, "theater")?;
    Ok(ReadingPreferencesDoc {
        highlight_read,
        skip_unread,
        force_skip_unread,
        skip_after_choice,
        auto_after_choice,
        auto_skip_read,
        skip_time_scale,
        text_only_skip,
        auto_voice,
        theater,
        extra: m,
    })
}

fn parse_user_preferences(mut m: HsonMap) -> Result<UserPreferencesDoc, String> {
    let master_volume = take_opt_f32(&mut m, "masterVolume")?;
    let bgm_volume = take_opt_f32(&mut m, "bgmVolume")?;
    let voice_volume = take_opt_f32(&mut m, "voiceVolume")?;
    let sfx_volume = take_opt_f32(&mut m, "sfxVolume")?;
    let movie_volume = take_opt_f32(&mut m, "movieVolume")?;
    let guide_volume = take_opt_f32(&mut m, "guideVolume")?;

    let master_muted = take_opt_bool(&mut m, "masterMuted")?;
    let bgm_muted = take_opt_bool(&mut m, "bgmMuted")?;
    let voice_muted = take_opt_bool(&mut m, "voiceMuted")?;
    let sfx_muted = take_opt_bool(&mut m, "sfxMuted")?;
    let movie_muted = take_opt_bool(&mut m, "movieMuted")?;
    let guide_muted = take_opt_bool(&mut m, "guideMuted")?;

    let mut character_voice_volumes = BTreeMap::new();
    if let Some(val) = m.shift_remove("characterVoiceVolumes") {
        let HsonValue::Map(cm) = val else {
            return Err("`userPreferences.characterVoiceVolumes` must be a map".to_string());
        };
        for (ch, v) in cm {
            let vol = v.as_f64().ok_or_else(|| {
                format!("`userPreferences.characterVoiceVolumes.{ch}` must be a number")
            })? as f32;
            character_voice_volumes.insert(ch, vol);
        }
    }

    let mut character_voice_muted = BTreeMap::new();
    if let Some(val) = m.shift_remove("characterVoiceMuted") {
        let HsonValue::Map(cm) = val else {
            return Err("`userPreferences.characterVoiceMuted` must be a map".to_string());
        };
        for (ch, v) in cm {
            let muted = v.as_bool().ok_or_else(|| {
                format!("`userPreferences.characterVoiceMuted.{ch}` must be a boolean")
            })?;
            character_voice_muted.insert(ch, muted);
        }
    }

    let story_duration_scale = take_opt_f32(&mut m, "storyDurationScale")?;
    let voice_speed = take_opt_f32(&mut m, "voiceSpeed")?;
    let sync_voice_speed = take_opt_bool(&mut m, "syncVoiceSpeed")?;
    let cut_voice_on_advance = take_opt_bool(&mut m, "cutVoiceOnAdvance")?;
    let speak_unvoiced = take_opt_bool(&mut m, "speakUnvoiced")?;
    let duck_bgm = take_opt_bool(&mut m, "duckBgm")?;
    let duck_bgm_level = take_opt_f32(&mut m, "duckBgmLevel")?;
    let text_interval = take_opt_f32(&mut m, "textInterval")?;
    let auto_delay = take_opt_f32(&mut m, "autoDelay")?;

    let reading = match m.shift_remove("reading") {
        None | Some(HsonValue::Null) => ReadingPreferencesDoc::default(),
        Some(HsonValue::Map(rm)) => parse_reading_preferences(rm)?,
        Some(_) => return Err("`userPreferences.reading` must be a map".to_string()),
    };

    let fullscreen = take_opt_bool(&mut m, "fullscreen")?;
    let window_width = take_opt_u32(&mut m, "windowWidth")?;
    let window_height = take_opt_u32(&mut m, "windowHeight")?;
    let four_three = take_opt_bool(&mut m, "fourThree")?;
    let screen_effects = take_opt_bool(&mut m, "screenEffects")?;
    let always_on_top = take_opt_bool(&mut m, "alwaysOnTop")?;
    let cursor_hide_seconds = take_opt_u32(&mut m, "cursorHideSeconds")?;
    let pause_inactive = take_opt_bool(&mut m, "pauseInactive")?;
    let taskbar_preview = take_opt_bool(&mut m, "taskbarPreview")?;
    let language = take_opt_string(&mut m, "language")?;
    let secondary_language = take_opt_string(&mut m, "secondaryLanguage")?;

    Ok(UserPreferencesDoc {
        master_volume,
        bgm_volume,
        voice_volume,
        sfx_volume,
        movie_volume,
        guide_volume,
        master_muted,
        bgm_muted,
        voice_muted,
        sfx_muted,
        movie_muted,
        guide_muted,
        character_voice_volumes,
        character_voice_muted,
        story_duration_scale,
        voice_speed,
        sync_voice_speed,
        cut_voice_on_advance,
        speak_unvoiced,
        duck_bgm,
        duck_bgm_level,
        text_interval,
        auto_delay,
        reading,
        fullscreen,
        window_width,
        window_height,
        four_three,
        screen_effects,
        always_on_top,
        cursor_hide_seconds,
        pause_inactive,
        taskbar_preview,
        language,
        secondary_language,
        extra: m,
    })
}

fn validate_user_preferences(prefs: &UserPreferencesDoc, errors: &mut Vec<String>) {
    let mut check_range = |name: &str, val: Option<f32>, min: f32, max: f32| {
        if let Some(v) = val
            && !(v.is_finite() && (min..=max).contains(&v))
        {
            errors.push(format!(
                "`userPreferences.{name}` must be finite and between {min} and {max}"
            ));
        }
    };

    check_range("masterVolume", prefs.master_volume, 0.0, 1.0);
    check_range("bgmVolume", prefs.bgm_volume, 0.0, 1.0);
    check_range("voiceVolume", prefs.voice_volume, 0.0, 1.0);
    check_range("sfxVolume", prefs.sfx_volume, 0.0, 1.0);
    check_range("movieVolume", prefs.movie_volume, 0.0, 1.0);
    check_range("guideVolume", prefs.guide_volume, 0.0, 1.0);
    check_range("duckBgmLevel", prefs.duck_bgm_level, 0.0, 1.0);
    check_range("storyDurationScale", prefs.story_duration_scale, 0.0, 2.0);
    check_range("voiceSpeed", prefs.voice_speed, 1.0, 3.0);
    check_range("textInterval", prefs.text_interval, 0.0, 10.0);
    check_range("autoDelay", prefs.auto_delay, 0.0, 10.0);
    check_range(
        "reading.skipTimeScale",
        prefs.reading.skip_time_scale,
        0.0,
        1.0,
    );

    if let Some(ref av) = prefs.reading.auto_voice
        && !matches!(av.as_str(), "always" | "nextVoiced" | "never")
    {
        errors.push(format!(
            "`userPreferences.reading.autoVoice` must be one of `always`, `nextVoiced`, or `never` (got `{av}`)"
        ));
    }

    for (ch, &vol) in &prefs.character_voice_volumes {
        if ch.trim().is_empty() {
            errors.push("`userPreferences.characterVoiceVolumes` key cannot be empty".to_string());
        }
        if !(vol.is_finite() && (0.0..=1.0).contains(&vol)) {
            errors.push(format!(
                "`userPreferences.characterVoiceVolumes.{ch}` must be between 0.0 and 1.0"
            ));
        }
    }
    for ch in prefs.character_voice_muted.keys() {
        if ch.trim().is_empty() {
            errors.push("`userPreferences.characterVoiceMuted` key cannot be empty".to_string());
        }
    }

    if let Some(w) = prefs.window_width
        && !(640..=7680).contains(&w)
    {
        errors.push("`userPreferences.windowWidth` must be between 640 and 7680".to_string());
    }
    if let Some(h) = prefs.window_height
        && !(360..=4320).contains(&h)
    {
        errors.push("`userPreferences.windowHeight` must be between 360 and 4320".to_string());
    }
}

// ---------------------------------------------------------------------------
// Serialization helpers
// ---------------------------------------------------------------------------

fn indent_str(level: usize) -> String {
    "    ".repeat(level)
}

fn push_opt_str(out: &mut String, level: usize, key: &str, val: Option<&str>) {
    if let Some(s) = val {
        out.push_str(&format!("{}{key}: {},\n", indent_str(level), quote_str(s)));
    }
}

fn push_opt_bool(out: &mut String, level: usize, key: &str, val: Option<bool>) {
    if let Some(b) = val {
        out.push_str(&format!("{}{key}: {b},\n", indent_str(level)));
    }
}

fn push_opt_f32(out: &mut String, level: usize, key: &str, val: Option<f32>) {
    if let Some(f) = val {
        out.push_str(&format!("{}{key}: {},\n", indent_str(level), fmt_f32(f)));
    }
}

fn push_opt_u32(out: &mut String, level: usize, key: &str, val: Option<u32>) {
    if let Some(u) = val {
        out.push_str(&format!("{}{key}: {u},\n", indent_str(level)));
    }
}

fn serialize_user_preferences(out: &mut String, p: &UserPreferencesDoc, level: usize) {
    let pad = indent_str(level);
    push_opt_f32(out, level, "masterVolume", p.master_volume);
    push_opt_f32(out, level, "bgmVolume", p.bgm_volume);
    push_opt_f32(out, level, "voiceVolume", p.voice_volume);
    push_opt_f32(out, level, "sfxVolume", p.sfx_volume);
    push_opt_f32(out, level, "movieVolume", p.movie_volume);
    push_opt_f32(out, level, "guideVolume", p.guide_volume);

    push_opt_bool(out, level, "masterMuted", p.master_muted);
    push_opt_bool(out, level, "bgmMuted", p.bgm_muted);
    push_opt_bool(out, level, "voiceMuted", p.voice_muted);
    push_opt_bool(out, level, "sfxMuted", p.sfx_muted);
    push_opt_bool(out, level, "movieMuted", p.movie_muted);
    push_opt_bool(out, level, "guideMuted", p.guide_muted);

    if !p.character_voice_volumes.is_empty() {
        out.push_str(&format!("{pad}characterVoiceVolumes: .{{\n"));
        let inner_pad = indent_str(level + 1);
        for (ch, vol) in &p.character_voice_volumes {
            out.push_str(&format!(
                "{inner_pad}{}: {},\n",
                format_hson_key(ch),
                fmt_f32(*vol)
            ));
        }
        out.push_str(&format!("{pad}}},\n"));
    }

    if !p.character_voice_muted.is_empty() {
        out.push_str(&format!("{pad}characterVoiceMuted: .{{\n"));
        let inner_pad = indent_str(level + 1);
        for (ch, muted) in &p.character_voice_muted {
            out.push_str(&format!("{inner_pad}{}: {muted},\n", format_hson_key(ch)));
        }
        out.push_str(&format!("{pad}}},\n"));
    }

    push_opt_f32(out, level, "storyDurationScale", p.story_duration_scale);
    push_opt_f32(out, level, "voiceSpeed", p.voice_speed);
    push_opt_bool(out, level, "syncVoiceSpeed", p.sync_voice_speed);
    push_opt_bool(out, level, "cutVoiceOnAdvance", p.cut_voice_on_advance);
    push_opt_bool(out, level, "speakUnvoiced", p.speak_unvoiced);
    push_opt_bool(out, level, "duckBgm", p.duck_bgm);
    push_opt_f32(out, level, "duckBgmLevel", p.duck_bgm_level);
    push_opt_f32(out, level, "textInterval", p.text_interval);
    push_opt_f32(out, level, "autoDelay", p.auto_delay);

    if !p.reading.is_empty() {
        out.push_str(&format!("{pad}reading: .{{\n"));
        let rl = level + 1;
        push_opt_bool(out, rl, "highlightRead", p.reading.highlight_read);
        push_opt_bool(out, rl, "skipUnread", p.reading.skip_unread);
        push_opt_bool(out, rl, "forceSkipUnread", p.reading.force_skip_unread);
        push_opt_bool(out, rl, "skipAfterChoice", p.reading.skip_after_choice);
        push_opt_bool(out, rl, "autoAfterChoice", p.reading.auto_after_choice);
        push_opt_bool(out, rl, "autoSkipRead", p.reading.auto_skip_read);
        push_opt_f32(out, rl, "skipTimeScale", p.reading.skip_time_scale);
        push_opt_bool(out, rl, "textOnlySkip", p.reading.text_only_skip);
        push_opt_str(out, rl, "autoVoice", p.reading.auto_voice.as_deref());
        push_opt_bool(out, rl, "theater", p.reading.theater);
        for (k, v) in &p.reading.extra {
            out.push_str(&format!(
                "{}{}: {},\n",
                indent_str(rl),
                format_hson_key(k),
                format_hson_value(v, rl)
            ));
        }
        out.push_str(&format!("{pad}}},\n"));
    }

    push_opt_bool(out, level, "fullscreen", p.fullscreen);
    push_opt_u32(out, level, "windowWidth", p.window_width);
    push_opt_u32(out, level, "windowHeight", p.window_height);
    push_opt_bool(out, level, "fourThree", p.four_three);
    push_opt_bool(out, level, "screenEffects", p.screen_effects);
    push_opt_bool(out, level, "alwaysOnTop", p.always_on_top);
    push_opt_u32(out, level, "cursorHideSeconds", p.cursor_hide_seconds);
    push_opt_bool(out, level, "pauseInactive", p.pause_inactive);
    push_opt_bool(out, level, "taskbarPreview", p.taskbar_preview);
    push_opt_str(out, level, "language", p.language.as_deref());
    push_opt_str(
        out,
        level,
        "secondaryLanguage",
        p.secondary_language.as_deref(),
    );

    for (k, v) in &p.extra {
        out.push_str(&format!(
            "{pad}{}: {},\n",
            format_hson_key(k),
            format_hson_value(v, level)
        ));
    }
}

fn quote_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn is_bare_hson_ident(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn format_hson_key(key: &str) -> String {
    if is_bare_hson_ident(key) {
        key.to_string()
    } else {
        quote_str(key)
    }
}

fn fmt_f32(v: f32) -> String {
    if !v.is_finite() {
        return "0".to_string();
    }
    if v == 0.0 {
        return "0".to_string();
    }
    let s = format!("{v}");
    s
}

fn fmt_f64(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_string();
    }
    if v == 0.0 {
        return "0".to_string();
    }
    format!("{v}")
}

fn format_hson_value(v: &HsonValue, level: usize) -> String {
    match v {
        HsonValue::Null => "null".to_string(),
        HsonValue::Bool(b) => b.to_string(),
        HsonValue::Integer(i) => i.to_string(),
        HsonValue::Unsigned(u) => u.to_string(),
        HsonValue::Float(f) => fmt_f64(*f),
        HsonValue::String(s) => quote_str(s),
        HsonValue::Enum {
            type_name,
            variant,
            payload,
        } => {
            let mut out = String::new();
            if let Some(ty) = type_name {
                out.push_str(ty);
            }
            out.push('.');
            out.push_str(variant);
            if !payload.is_empty() {
                let parts = payload
                    .iter()
                    .map(|item| format_hson_value(item, level + 1))
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push('(');
                out.push_str(&parts);
                out.push(')');
            }
            out
        }
        HsonValue::Array(items) => {
            if items.is_empty() {
                "[]".to_string()
            } else {
                let parts = items
                    .iter()
                    .map(|item| format_hson_value(item, level + 1))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("[{parts}]")
            }
        }
        HsonValue::Map(map) => {
            if map.is_empty() {
                ".{}".to_string()
            } else {
                let mut out = String::from(".{\n");
                let child_pad = indent_str(level + 1);
                for (k, val) in map {
                    out.push_str(&format!(
                        "{child_pad}{}: {},\n",
                        format_hson_key(k),
                        format_hson_value(val, level + 1)
                    ));
                }
                out.push_str(&format!("{}}}", indent_str(level)));
                out
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_full_settings_schema_and_unknown_user_preference_keys() {
        let source = r#".{
            name: "Sample Visual Novel",
            id: "sample_vn_project",
            icon: "icon.png",
            canvasSize: (1600, 900),
            startup: "scripts/boot/intro.hks",
            resRoot: "res",
            texturesDir: "textures",
            charactersDir: "characters",
            backgroundsDir: "backgrounds",
            bgmDir: "bgm",
            soundeffectsDir: "sfx",
            voiceDir: "voices",
            moviesDir: "movies",
            fonts: .{ path: "fonts" },
            keyboardFocus: true,
            gamepadNavigation: .{
                nintendoConfirmEast: true,
                leftTriggerConfirms: true,
                rightTriggerSkips: true,
                cardinalNavigation: true,
                stickThreshold: 0.65,
                repeatIntervalMs: 90,
            },
            printer: .{
                clearOnAdvance: true,
                hideDurationMs: 250,
            },
            localization: .{
                original: "en",
                languages: [
                    .{ id: "en", name: "English" },
                    .{ id: "ja", name: "Japanese" },
                    .{ id: "zh-CN", name: "Simplified Chinese" },
                    .{ id: "zh-TW", name: "Traditional Chinese", fallback: "zh-CN" },
                ],
            },
            userPreferences: .{
                masterVolume: 0.85,
                bgmVolume: 0.6,
                voiceVolume: 0.9,
                sfxVolume: 0.75,
                movieVolume: 0.8,
                bgmMuted: false,
                duckBgm: true,
                duckBgmLevel: 0.45,
                textInterval: 0.025,
                autoDelay: 1.5,
                characterVoiceVolumes: .{
                    hero: 0.95,
                    "guide-01": 0.7,
                },
                characterVoiceMuted: .{
                    narrator: true,
                },
                reading: .{
                    highlightRead: true,
                    skipUnread: false,
                    skipTimeScale: 0.05,
                    autoVoice: "nextVoiced",
                    customReadingFlag: "keep-me",
                },
                customProjectFlag: 42,
                customNested: .{ enabled: true, tags: ["a", "b"] },
            },
        }"#;

        let doc = ProjectSettingsDocument::parse(source).expect("parse full settings");
        assert!(doc.validate().is_ok(), "expected valid settings: {:?}", doc.validate());
        assert_eq!(doc.name.as_deref(), Some("Sample Visual Novel"));
        assert_eq!(doc.id.as_deref(), Some("sample_vn_project"));
        assert_eq!(doc.icon.as_deref(), Some("icon.png"));
        assert_eq!(doc.canvas_size, Some([1600, 900]));
        assert_eq!(doc.effective_startup(), Some("scripts/boot/intro.hks"));
        assert_eq!(doc.movies_dir.as_deref(), Some("movies"));
        assert_eq!(doc.fonts_path.as_deref(), Some("fonts"));
        assert!(doc.keyboard_focus);
        assert_eq!(
            doc.gamepad_navigation,
            GamepadNavigationDoc::Custom(GamepadNavigationConfig {
                nintendo_confirm_east: true,
                left_trigger_confirms: true,
                right_trigger_skips: true,
                cardinal_navigation: true,
                stick_threshold: 0.65,
                repeat_interval_ms: 90,
            })
        );
        assert_eq!(
            doc.printer,
            PrinterSettingsDoc {
                clear_on_advance: true,
                hide_duration_ms: 250,
            }
        );

        let loc = doc.localization.as_ref().expect("localization");
        assert_eq!(loc.fallback_chain("zh-TW"), vec!["zh-TW", "zh-CN"]);
        assert!(loc.fallback_chain("en").is_empty());

        assert_eq!(doc.user_preferences.duck_bgm, Some(true));
        assert_eq!(doc.user_preferences.duck_bgm_level, Some(0.45));
        assert_eq!(doc.user_preferences.movie_volume, Some(0.8));
        assert_eq!(
            doc.user_preferences.character_voice_volumes.get("guide-01"),
            Some(&0.7)
        );
        assert_eq!(
            doc.user_preferences.extra.get("customProjectFlag"),
            Some(&HsonValue::Integer(42))
        );
        assert_eq!(
            doc.user_preferences.reading.extra.get("customReadingFlag"),
            Some(&HsonValue::String("keep-me".to_string()))
        );

        let serialized = doc.to_hson();
        let reparsed = ProjectSettingsDocument::parse(&serialized)
            .expect("serialized settings.hson must re-parse cleanly");
        assert_eq!(reparsed, doc);
    }

    #[test]
    fn gamepad_navigation_bool_modes_round_trip() {
        let enabled = ProjectSettingsDocument::parse(".{ gamepadNavigation: true }").unwrap();
        assert_eq!(enabled.gamepad_navigation, GamepadNavigationDoc::EnabledDefault);
        let serialized = enabled.to_hson();
        assert!(serialized.contains("gamepadNavigation: true"));
        assert_eq!(ProjectSettingsDocument::parse(&serialized).unwrap(), enabled);

        let disabled = ProjectSettingsDocument::parse(".{ gamepadNavigation: false }").unwrap();
        assert_eq!(disabled.gamepad_navigation, GamepadNavigationDoc::Disabled);
    }

    #[test]
    fn validation_catches_invalid_canvas_gamepad_localization_and_preferences() {
        let mut doc = ProjectSettingsDocument::default();
        doc.canvas_size = Some([0, 720]);
        doc.gamepad_navigation = GamepadNavigationDoc::Custom(GamepadNavigationConfig {
            stick_threshold: 0.0,
            repeat_interval_ms: 0,
            ..Default::default()
        });
        doc.localization = Some(LocalizationDoc {
            original: "en".to_string(),
            languages: vec![
                LanguageEntryDoc {
                    id: "en".to_string(),
                    name: "English".to_string(),
                    fallback: None,
                },
                LanguageEntryDoc {
                    id: "a".to_string(),
                    name: "Lang A".to_string(),
                    fallback: Some("b".to_string()),
                },
                LanguageEntryDoc {
                    id: "b".to_string(),
                    name: "Lang B".to_string(),
                    fallback: Some("a".to_string()),
                },
            ],
        });
        doc.user_preferences.master_volume = Some(1.5);
        doc.user_preferences.reading.auto_voice = Some("invalidMode".to_string());

        let errs = doc.validate().expect_err("should fail validation");
        assert!(errs.iter().any(|e| e.contains("canvasSize")), "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("stickThreshold")), "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("repeatIntervalMs")), "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("fallback cycle")), "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("masterVolume")), "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("autoVoice")), "{errs:?}");
    }

    #[test]
    fn localization_validation_rejects_missing_original_and_csv_chars() {
        let bad_orig = LocalizationDoc {
            original: "fr".to_string(),
            languages: vec![LanguageEntryDoc {
                id: "en".to_string(),
                name: "English".to_string(),
                fallback: None,
            }],
        };
        assert!(bad_orig.validate().is_err());

        let bad_csv = LocalizationDoc {
            original: "en,us".to_string(),
            languages: vec![LanguageEntryDoc {
                id: "en,us".to_string(),
                name: "English".to_string(),
                fallback: None,
            }],
        };
        assert!(bad_csv.validate().is_err());
    }

    #[test]
    fn blend_space_parses_symbol_and_string_forms_omits_linear_default_and_round_trips_srgb() {
        use hiraku_engine::BlendSpace;

        // Default when omitted is `BlendSpace::Linear`, and serializing omits `blendSpace`.
        let default_doc = ProjectSettingsDocument::parse(".{ name: \"Linear Game\" }").unwrap();
        assert_eq!(default_doc.blend_space, BlendSpace::Linear);
        let default_hson = default_doc.to_hson();
        assert!(
            !default_hson.contains("blendSpace"),
            "default BlendSpace::Linear must be omitted from settings.hson: {default_hson}"
        );

        // Explicit `.linear`, `BlendSpace.linear`, and `"linear"` parse to `BlendSpace::Linear` and omit on serialize.
        for src in [
            ".{ blendSpace: .linear }",
            ".{ blendSpace: BlendSpace.linear }",
            ".{ blendSpace: \"linear\" }",
        ] {
            let doc = ProjectSettingsDocument::parse(src).unwrap();
            assert_eq!(doc.blend_space, BlendSpace::Linear, "source: {src}");
            assert!(
                !doc.extra.contains_key("blendSpace"),
                "`blendSpace` must not leak into `extra`"
            );
            let emitted = doc.to_hson();
            assert!(
                !emitted.contains("blendSpace"),
                "explicit Linear should normalize to clean omitted default: {emitted}"
            );
            assert_eq!(ProjectSettingsDocument::parse(&emitted).unwrap(), doc);
        }

        // `.srgb`, `BlendSpace.srgb`, and `"srgb"` parse to `BlendSpace::Srgb` and emit idiomatic `blendSpace: .srgb,`.
        for src in [
            ".{ blendSpace: .srgb }",
            ".{ blendSpace: BlendSpace.srgb }",
            ".{ blendSpace: \"srgb\" }",
        ] {
            let doc = ProjectSettingsDocument::parse(src).unwrap();
            assert_eq!(doc.blend_space, BlendSpace::Srgb, "source: {src}");
            assert!(
                !doc.extra.contains_key("blendSpace"),
                "`blendSpace` must not leak into `extra`"
            );
            let emitted = doc.to_hson();
            assert!(
                emitted.contains("    blendSpace: .srgb,\n"),
                "expected idiomatic `blendSpace: .srgb,` in:\n{emitted}"
            );
            let reparsed = ProjectSettingsDocument::parse(&emitted)
                .expect("emitted `blendSpace: .srgb,` must round-trip cleanly");
            assert_eq!(reparsed, doc);
        }

        // Unknown or wrong-typed `blendSpace` values are rejected cleanly.
        for invalid in [
            ".{ blendSpace: .gamma22 }",
            ".{ blendSpace: \"SRGB\" }",
            ".{ blendSpace: true }",
            ".{ blendSpace: 1 }",
            ".{ blendSpace: null }",
        ] {
            let err = ProjectSettingsDocument::parse(invalid)
                .expect_err(&format!("expected error for `{invalid}`"));
            assert!(
                err.contains("blendSpace"),
                "error should mention `blendSpace` for `{invalid}`, got: {err}"
            );
        }
    }

    #[test]
    fn format_hson_value_preserves_unit_qualified_and_payload_enums() {
        assert_eq!(format_hson_value(&HsonValue::unit_enum("srgb"), 0), ".srgb");
        assert_eq!(
            format_hson_value(&HsonValue::qualified_enum("BlendSpace", "srgb", vec![]), 0),
            "BlendSpace.srgb"
        );
        assert_eq!(
            format_hson_value(
                &HsonValue::Enum {
                    type_name: None,
                    variant: "rel".into(),
                    payload: vec![HsonValue::Integer(50), HsonValue::Integer(100)],
                },
                0,
            ),
            ".rel(50, 100)"
        );
    }
}
