use hiraku_script::hson::HsonMap;

use super::{VfsError, invalid_settings_data};

#[derive(Debug, Default)]
pub(super) struct BootSection {
    pub(super) startup: Option<String>,
}

/// Optional launcher metadata declared in `settings.hson`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HdpMetadata {
    pub name: Option<String>,
    pub icon: Option<String>,
    pub id: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct SettingsFile {
    #[allow(dead_code)]
    pub(super) name: Option<String>,
    #[allow(dead_code)]
    pub(super) icon: Option<String>,
    #[allow(dead_code)]
    pub(super) id: Option<String>,
    pub(super) canvas_size: Option<[u32; 2]>,
    pub(super) keyboard_focus: bool,
    pub(super) gamepad_navigation: Option<crate::input::HirakuGamepadNavigation>,
    pub(super) user_preferences: HsonMap,
    pub(super) startup: Option<String>,
    pub(super) fonts: FontsSettings,
    pub(super) soundeffects_dir: Option<String>,
    pub(super) bgm_dir: Option<String>,
    pub(super) voice_dir: Option<String>,
    pub(super) movies_dir: Option<String>,
    pub(super) characters_dir: Option<String>,
    pub(super) textures_dir: Option<String>,
    pub(super) effects_dir: Option<String>,
    pub(super) res_root: Option<String>,
    pub(super) boot: BootSection,
    pub(super) localization: Option<LocalizationSettings>,
    pub(super) printer: PrinterSettings,
    pub(super) blend_space: BlendSpace,
    pub(super) rendering: RenderingSettings,
}

/// Project-wide 2D and UI alpha compositing color space declared via top-level
/// `blendSpace` in `settings.hson`.
///
/// Defaults to [`Self::Linear`] (physical linear-light alpha blending). Traditional
/// 2D visual novels and ports authored for direct gamma/sRGB-space alpha blending
/// (`out_srgb = src_srgb * a + dst_srgb * (1 - a)`) can opt into [`Self::Srgb`].
#[derive(
    bevy::prelude::Resource,
    bevy::render::extract_resource::ExtractResource,
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
#[extract_app(bevy::render::RenderApp)]
#[serde(rename_all = "camelCase")]
pub enum BlendSpace {
    #[default]
    Linear,
    Srgb,
}

impl BlendSpace {
    pub const ALL: [Self; 2] = [Self::Linear, Self::Srgb];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Srgb => "srgb",
        }
    }

    pub const fn is_default(self) -> bool {
        matches!(self, Self::Linear)
    }

    pub const fn is_srgb(self) -> bool {
        matches!(self, Self::Srgb)
    }
}

/// Tonemapping operator applied to 3D stage and 3D actor cameras.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum TonemappingMode {
    #[default]
    None,
    Reinhard,
    ReinhardLuminance,
    AcesFitted,
    #[serde(rename = "agx", alias = "agX", alias = "AgX")]
    AgX,
    SomewhatBoringDisplayTransform,
    TonyMcMapface,
    BlenderFilmic,
}

impl TonemappingMode {
    pub const ALL: [Self; 8] = [
        Self::None,
        Self::AgX,
        Self::TonyMcMapface,
        Self::AcesFitted,
        Self::BlenderFilmic,
        Self::Reinhard,
        Self::ReinhardLuminance,
        Self::SomewhatBoringDisplayTransform,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Reinhard => "reinhard",
            Self::ReinhardLuminance => "reinhardLuminance",
            Self::AcesFitted => "acesFitted",
            Self::AgX => "agx",
            Self::SomewhatBoringDisplayTransform => "somewhatBoringDisplayTransform",
            Self::TonyMcMapface => "tonyMcMapface",
            Self::BlenderFilmic => "blenderFilmic",
        }
    }

    pub const fn to_bevy(self) -> bevy::core_pipeline::tonemapping::Tonemapping {
        use bevy::core_pipeline::tonemapping::Tonemapping;
        match self {
            Self::None => Tonemapping::None,
            Self::Reinhard => Tonemapping::Reinhard,
            Self::ReinhardLuminance => Tonemapping::ReinhardLuminance,
            Self::AcesFitted => Tonemapping::AcesFitted,
            Self::AgX => Tonemapping::AgX,
            Self::SomewhatBoringDisplayTransform => Tonemapping::SomewhatBoringDisplayTransform,
            Self::TonyMcMapface => Tonemapping::TonyMcMapface,
            Self::BlenderFilmic => Tonemapping::BlenderFilmic,
        }
    }
}

/// Project-wide 3D rendering configuration declared under `rendering` in `settings.hson`.
///
/// Defaults to SDR (`hdr: false`, `tonemapping: "none"`) so pure-2D visual novels
/// preserve authored pixel values verbatim, while 3D / toon-shaded projects can opt
/// into HDR rendering and filmic tonemapping cleanly.
#[derive(
    bevy::prelude::Resource,
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct RenderingSettings {
    /// Enable HDR (`Rgba16Float`) offscreen rendering on 3D stage and 3D actor cameras.
    pub hdr: bool,
    /// Tonemapping operator applied on 3D stage and 3D actor cameras.
    pub tonemapping: TonemappingMode,
    /// Optional deband dithering override. When omitted, dithering is enabled whenever
    /// tonemapping is active and disabled for `TonemappingMode::None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deband_dither: Option<bool>,
}

impl RenderingSettings {
    pub const fn is_default(&self) -> bool {
        !self.hdr
            && matches!(self.tonemapping, TonemappingMode::None)
            && self.deband_dither.is_none()
    }

    pub const fn bevy_tonemapping(&self) -> bevy::core_pipeline::tonemapping::Tonemapping {
        self.tonemapping.to_bevy()
    }

    pub const fn bevy_deband_dither(&self) -> bevy::core_pipeline::tonemapping::DebandDither {
        let enabled = match self.deband_dither {
            Some(explicit) => explicit,
            None => !matches!(self.tonemapping, TonemappingMode::None),
        };
        if enabled {
            bevy::core_pipeline::tonemapping::DebandDither::Enabled
        } else {
            bevy::core_pipeline::tonemapping::DebandDither::Disabled
        }
    }
}

#[derive(bevy::prelude::Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PrinterSettings {
    pub(crate) clear_on_advance: bool,
    pub(crate) hide_duration: std::time::Duration,
}

#[derive(Debug, Default)]
pub(super) struct FontsSettings {
    pub(super) path: Option<String>,
}

/// `settings.hson` `localization`: the scripts' own language plus every
/// selectable translation. Ids are author-chosen tags; the engine never
/// interprets them beyond matching catalog columns.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LocalizationSettings {
    pub(crate) original: String,
    pub(crate) languages: Vec<LanguageSettings>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LanguageSettings {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) fallback: Option<String>,
}

impl LocalizationSettings {
    fn validate(&self) -> Result<(), String> {
        let mut ids = std::collections::BTreeSet::new();
        for language in &self.languages {
            if language.id.is_empty() || language.id.contains([',', '"', '\n', '\r']) {
                return Err(format!("language id `{}` must be nonempty and contain no CSV separators", language.id));
            }
            if !ids.insert(language.id.as_str()) {
                return Err(format!("language `{}` is declared twice", language.id));
            }
        }
        if !ids.contains(self.original.as_str()) {
            return Err(format!("original language `{}` must be listed in `languages`", self.original));
        }
        for language in &self.languages {
            let mut seen = std::collections::BTreeSet::from([language.id.as_str()]);
            let mut next = language.fallback.as_deref();
            while let Some(id) = next {
                if !ids.contains(id) {
                    return Err(format!("language `{}` falls back to undeclared `{id}`", language.id));
                }
                if !seen.insert(id) {
                    return Err(format!("language `{}` has a fallback cycle", language.id));
                }
                next = self.languages.iter().find(|candidate| candidate.id == id).and_then(|candidate| candidate.fallback.as_deref());
            }
        }
        Ok(())
    }

    /// `language` followed by its declared fallbacks. Translations resolve
    /// along this chain; the original language needs no catalog column.
    pub(crate) fn chain<'a>(&'a self, language: &'a str) -> Vec<&'a str> {
        let mut chain = Vec::new();
        let mut next = Some(language);
        while let Some(id) = next.filter(|id| *id != self.original && !chain.contains(id)) {
            chain.push(id);
            next = self.languages.iter().find(|candidate| candidate.id == id).and_then(|candidate| candidate.fallback.as_deref());
        }
        chain
    }
}

pub(super) fn settings_from_data(mut data: HsonMap, path: &str) -> Result<SettingsFile, VfsError> {
    let canvas_size = data
        .shift_remove("canvasSize")
        .map(|value| {
            if value.as_array().is_none_or(|items| items.len() != 2) {
                return Err(invalid_settings_data(
                    path,
                    "`canvasSize` requires exactly two dimensions: (width, height)".into(),
                ));
            }
            let size: (u32, u32) = hiraku_script::hson::from_value(value).map_err(|_| {
                invalid_settings_data(
                    path,
                    "`canvasSize` must be a tuple of two positive integers: (width, height)".into(),
                )
            })?;
            if size.0 == 0 || size.1 == 0 {
                return Err(invalid_settings_data(
                    path,
                    "`canvasSize` dimensions must be greater than zero".into(),
                ));
            }
            Ok([size.0, size.1])
        })
        .transpose()?;
    let mut flag = |name: &str| -> Result<bool, VfsError> {
        data.shift_remove(name).map(|value| hiraku_script::hson::from_value::<bool>(value)
            .map_err(|_| invalid_settings_data(path, format!("`{name}` must be a boolean"))))
            .transpose().map(Option::unwrap_or_default)
    };
    let keyboard_focus = flag("keyboardFocus")?;
    let gamepad_navigation = match data.shift_remove("gamepadNavigation") {
        None | Some(hiraku_script::hson::HsonValue::Bool(false)) => None,
        Some(hiraku_script::hson::HsonValue::Bool(true)) => Some(Default::default()),
        Some(value) => {
            let settings: crate::input::HirakuGamepadNavigation = hiraku_script::hson::from_value(value)
                .map_err(|e| invalid_settings_data(path, format!("invalid `gamepadNavigation`: {e}")))?;
            if !(settings.stick_threshold > 0. && settings.stick_threshold <= 1.) || settings.repeat_interval_ms == 0 {
                return Err(invalid_settings_data(path, "`gamepadNavigation` requires 0 < stickThreshold <= 1 and repeatIntervalMs > 0".into()));
            }
            Some(settings)
        }
    };
    let name = take_data_string(&mut data, "name", path)?;
    let icon = take_data_string(&mut data, "icon", path)?;
    let id = take_data_string(&mut data, "id", path)?;
    let user_preferences = take_data_map(&mut data, "userPreferences", path)?.unwrap_or_default();
    let startup = take_data_string(&mut data, "startup", path)?;
    let _ = take_data_string(&mut data, "backgroundsDir", path)?;
    let soundeffects_dir = take_data_string(&mut data, "soundeffectsDir", path)?;
    let bgm_dir = take_data_string(&mut data, "bgmDir", path)?;
    let voice_dir = take_data_string(&mut data, "voiceDir", path)?;
    let movies_dir = take_data_string(&mut data, "moviesDir", path)?;
    let characters_dir = take_data_string(&mut data, "charactersDir", path)?;
    let textures_dir = take_data_string(&mut data, "texturesDir", path)?;
    let effects_dir = take_data_string(&mut data, "effectsDir", path)?;
    let res_root = take_data_string(&mut data, "resRoot", path)?;

    let fonts = if let Some(mut fonts) = take_data_map(&mut data, "fonts", path)? {
        let path_value = take_data_string(&mut fonts, "path", path)?;
        ensure_empty_data_map(fonts, path, "fonts")?;
        FontsSettings { path: path_value }
    } else {
        FontsSettings::default()
    };

    let boot = if let Some(mut boot) = take_data_map(&mut data, "boot", path)? {
        let startup = take_data_string(&mut boot, "startup", path)?;
        ensure_empty_data_map(boot, path, "boot")?;
        BootSection { startup }
    } else {
        BootSection::default()
    };
    let localization = data.shift_remove("localization").map(|value| {
        let settings: LocalizationSettings = hiraku_script::hson::from_value(value)
            .map_err(|error| invalid_settings_data(path, format!("invalid `localization`: {error}")))?;
        settings.validate().map_err(|error| invalid_settings_data(path, format!("invalid `localization`: {error}")))?;
        Ok::<_, VfsError>(settings)
    }).transpose()?;
    let printer = if let Some(mut printer) = take_data_map(&mut data, "printer", path)? {
        let clear_on_advance = printer
            .shift_remove("clearOnAdvance")
            .map(|value| {
                hiraku_script::hson::from_value::<bool>(value).map_err(|_| {
                    invalid_settings_data(path, "`printer.clearOnAdvance` must be a boolean".into())
                })
            })
            .transpose()?
            .unwrap_or(false);
        let hide_duration_ms = printer
            .shift_remove("hideDurationMs")
            .map(|value| {
                hiraku_script::hson::from_value::<u64>(value).map_err(|_| {
                    invalid_settings_data(
                        path,
                        "`printer.hideDurationMs` must be a non-negative integer".into(),
                    )
                })
            })
            .transpose()?
            .unwrap_or(0);
        ensure_empty_data_map(printer, path, "printer")?;
        PrinterSettings {
            clear_on_advance,
            hide_duration: std::time::Duration::from_millis(hide_duration_ms),
        }
    } else {
        PrinterSettings::default()
    };

    let blend_space = data
        .shift_remove("blendSpace")
        .map(|value| {
            hiraku_script::hson::from_value::<BlendSpace>(value).map_err(|error| {
                invalid_settings_data(path, format!("invalid `blendSpace`: {error}"))
            })
        })
        .transpose()?
        .unwrap_or_default();

    let rendering = data
        .shift_remove("rendering")
        .map(|value| {
            hiraku_script::hson::from_value::<RenderingSettings>(value)
                .map_err(|error| invalid_settings_data(path, format!("invalid `rendering`: {error}")))
        })
        .transpose()?
        .unwrap_or_default();

    ensure_empty_data_map(data, path, "settings")?;
    Ok(SettingsFile {
        name,
        icon,
        id,
        canvas_size,
        keyboard_focus,
        gamepad_navigation,
        user_preferences,
        startup,
        fonts,
        soundeffects_dir,
        bgm_dir,
        voice_dir,
        movies_dir,
        characters_dir,
        textures_dir,
        effects_dir,
        res_root,
        boot,
        localization,
        printer,
        blend_space,
        rendering,
    })
}

pub(super) fn take_data_string(
    data: &mut HsonMap,
    key: &str,
    path: &str,
) -> Result<Option<String>, VfsError> {
    data.shift_remove(key)
        .map(|value| match value {
            hiraku_script::hson::HsonValue::String(text) => Ok(text),
            _ => Err(invalid_settings_data(path, format!("`{key}` must be a string"))),
        })
        .transpose()
}

fn take_data_map(data: &mut HsonMap, key: &str, path: &str) -> Result<Option<HsonMap>, VfsError> {
    data.shift_remove(key)
        .map(|value| match value {
            hiraku_script::hson::HsonValue::Map(map) => Ok(map),
            _ => Err(invalid_settings_data(path, format!("`{key}` must be a map"))),
        })
        .transpose()
}

pub(super) fn ensure_empty_data_map(
    data: HsonMap,
    path: &str,
    section: &str,
) -> Result<(), VfsError> {
    if data.is_empty() {
        return Ok(());
    }
    let keys = data.keys().cloned().collect::<Vec<_>>().join(", ");
    Err(invalid_settings_data(
        path,
        format!("unknown {section} setting(s): {keys}"),
    ))
}

pub(crate) fn parse_metadata(source: &str) -> HdpMetadata {
    let Ok(mut data) = hiraku_script::hson::from_str::<HsonMap>(source) else {
        return HdpMetadata::default();
    };
    let take = |map: &mut HsonMap, key: &str| match map.shift_remove(key) {
        Some(hiraku_script::hson::HsonValue::String(value)) => {
            let trimmed = value.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        _ => None,
    };
    HdpMetadata {
        name: take(&mut data, "name"),
        icon: take(&mut data, "icon"),
        id: take(&mut data, "id"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gamepad_navigation_defaults_and_record_are_distinct() {
        let parse = |source| settings_from_data(hiraku_script::hson::from_str(source).unwrap(), "settings.hson");
        assert!(parse(".{}").unwrap().gamepad_navigation.is_none());
        assert!(parse(".{gamepadNavigation: false}").unwrap().gamepad_navigation.is_none());
        let old = parse(".{gamepadNavigation: true}").unwrap().gamepad_navigation.unwrap();
        assert!(!old.nintendo_confirm_east && !old.left_trigger_confirms);
        assert_eq!((old.stick_threshold, old.repeat_interval_ms), (0.95, 70));
        let configured = parse(".{gamepadNavigation: .{nintendoConfirmEast: true, leftTriggerConfirms: true, stickThreshold: 0.5, repeatIntervalMs: 100}}").unwrap().gamepad_navigation.unwrap();
        assert!(configured.nintendo_confirm_east && configured.left_trigger_confirms);
        assert_eq!((configured.stick_threshold, configured.repeat_interval_ms), (0.5, 100));
        assert!(parse(".{gamepadNavigation: .{stickThreshold: 0}}").is_err());
        assert!(parse(".{gamepadNavigation: .{repeatIntervalMs: 0}}").is_err());
    }
    #[test]
    fn canvas_size_is_optional_and_requires_two_positive_integer_dimensions() {
        let parse = |source: &str| {
            settings_from_data(
                hiraku_script::hson::from_str(source).expect("fixture map"),
                "settings.hson",
            )
        };
        assert_eq!(parse(".{}").expect("default").canvas_size, None);
        assert_eq!(
            parse(".{canvasSize: (800, 1200)}")
                .expect("portrait")
                .canvas_size,
            Some([800, 1200])
        );
        for source in [
            ".{canvasSize: (0, 100)}",
            ".{canvasSize: (-1, 100)}",
            ".{canvasSize: (1.5, 100)}",
            ".{canvasSize: (1, 2, 3)}",
            ".{canvasSize: \"800x600\"}",
        ] {
            assert!(
                parse(source)
                    .expect_err("invalid size")
                    .to_string()
                    .contains("canvasSize")
            );
        }
    }
    #[test]
    fn localization_declares_original_and_acyclic_declared_fallbacks() {
        let parse = |source: &str| settings_from_data(hiraku_script::hson::from_str(source).unwrap(), "settings.hson");
        let settings = parse(r#".{localization: .{original: "ja", languages: [
            .{id: "ja", name: "日本語"}, .{id: "zh-CN", name: "简体中文"},
            .{id: "zh-TW", name: "繁體中文", fallback: "zh-CN"}, .{id: "zh-HK", name: "香港", fallback: "zh-TW"},
        ]}}"#).unwrap().localization.unwrap();
        assert_eq!(settings.chain("zh-HK"), ["zh-HK", "zh-TW", "zh-CN"]);
        assert!(settings.chain("ja").is_empty(), "the original language reads script text");
        for invalid in [
            r#".{localization: .{original: "en", languages: [.{id: "ja", name: "日本語"}]}}"#,
            r#".{localization: .{original: "ja", languages: [.{id: "ja", name: "a"}, .{id: "ja", name: "b"}]}}"#,
            r#".{localization: .{original: "ja", languages: [.{id: "ja", name: "a", fallback: "en"}]}}"#,
            r#".{localization: .{original: "ja", languages: [.{id: "ja", name: "a"}, .{id: "a", name: "a", fallback: "b"}, .{id: "b", name: "b", fallback: "a"}]}}"#,
            r#".{localization: .{original: "ja", languages: [.{id: "ja,x", name: "a"}]}}"#,
            r#".{localization: .{original: "ja", languages: [.{id: "ja", name: "a"}], extra: 1}}"#,
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn launcher_metadata_fields_are_accepted_in_settings() {
        let source = r#".{ name: "Sample Visual Novel", icon: "ui/icon.png", id: "sample_vn" }"#;
        let parsed = settings_from_data(hiraku_script::hson::from_str(source).unwrap(), "settings.hson").unwrap();
        assert_eq!(parsed.name.as_deref(), Some("Sample Visual Novel"));
        assert_eq!(parsed.icon.as_deref(), Some("ui/icon.png"));
        assert_eq!(parsed.id.as_deref(), Some("sample_vn"));
        let meta = parse_metadata(source);
        assert_eq!(
            meta,
            HdpMetadata {
                name: Some("Sample Visual Novel".into()),
                icon: Some("ui/icon.png".into()),
                id: Some("sample_vn".into()),
            }
        );
    }

    #[test]
    fn rendering_settings_parse_optional_hdr_and_tonemapping() {
        let parse = |source: &str| {
            settings_from_data(hiraku_script::hson::from_str(source).unwrap(), "settings.hson")
        };
        let default_cfg = parse(".{}").unwrap().rendering;
        assert!(default_cfg.is_default());
        assert!(!default_cfg.hdr);
        assert_eq!(default_cfg.tonemapping, TonemappingMode::None);
        assert_eq!(
            default_cfg.bevy_deband_dither(),
            bevy::core_pipeline::tonemapping::DebandDither::Disabled
        );

        let hdr_agx = parse(r#".{ rendering: .{ hdr: true, tonemapping: "agx" } }"#)
            .unwrap()
            .rendering;
        assert!(hdr_agx.hdr);
        assert_eq!(hdr_agx.tonemapping, TonemappingMode::AgX);
        assert_eq!(
            hdr_agx.bevy_tonemapping(),
            bevy::core_pipeline::tonemapping::Tonemapping::AgX
        );
        assert_eq!(
            hdr_agx.bevy_deband_dither(),
            bevy::core_pipeline::tonemapping::DebandDither::Enabled
        );

        let explicit_off = parse(
            r#".{ rendering: .{ hdr: true, tonemapping: "tonyMcMapface", debandDither: false } }"#,
        )
        .unwrap()
        .rendering;
        assert_eq!(explicit_off.tonemapping, TonemappingMode::TonyMcMapface);
        assert_eq!(
            explicit_off.bevy_deband_dither(),
            bevy::core_pipeline::tonemapping::DebandDither::Disabled
        );

        assert!(parse(r#".{ rendering: .{ tonemapping: "unknownMode" } }"#).is_err());
        assert!(parse(r#".{ rendering: .{ hdr: true, extra: 1 } }"#).is_err());
    }

    #[test]
    fn blend_space_parses_enum_and_string_literals_defaults_to_linear_and_rejects_invalid() {
        let parse = |source: &str| {
            settings_from_data(
                hiraku_script::hson::from_str(source).expect("valid HSON syntax"),
                "settings.hson",
            )
        };

        assert_eq!(BlendSpace::ALL, [BlendSpace::Linear, BlendSpace::Srgb]);
        assert_eq!(BlendSpace::default(), BlendSpace::Linear);
        assert!(BlendSpace::Linear.is_default());
        assert!(!BlendSpace::Linear.is_srgb());
        assert_eq!(BlendSpace::Linear.as_str(), "linear");
        assert!(!BlendSpace::Srgb.is_default());
        assert!(BlendSpace::Srgb.is_srgb());
        assert_eq!(BlendSpace::Srgb.as_str(), "srgb");

        assert_eq!(parse(".{}").expect("default settings").blend_space, BlendSpace::Linear);
        for linear_src in [
            ".{ blendSpace: .linear }",
            r#".{ blendSpace: "linear" }"#,
            ".{ blendSpace: BlendSpace.linear }",
        ] {
            assert_eq!(
                parse(linear_src).expect(linear_src).blend_space,
                BlendSpace::Linear,
                "{linear_src}"
            );
        }
        for srgb_src in [
            ".{ blendSpace: .srgb }",
            r#".{ blendSpace: "srgb" }"#,
            ".{ blendSpace: BlendSpace.srgb }",
        ] {
            assert_eq!(
                parse(srgb_src).expect(srgb_src).blend_space,
                BlendSpace::Srgb,
                "{srgb_src}"
            );
        }

        let encoded = hiraku_script::hson::to_string(&BlendSpace::Srgb).expect("serialize");
        let roundtrip: BlendSpace =
            hiraku_script::hson::from_str(&encoded).expect("deserialize round-trip");
        assert_eq!(roundtrip, BlendSpace::Srgb);

        for invalid in [
            ".{ blendSpace: .oklab }",
            r#".{ blendSpace: "gamma" }"#,
            r#".{ blendSpace: "Linear" }"#,
            ".{ blendSpace: 123 }",
            ".{ blendSpace: true }",
            ".{ blendSpace: .{} }",
        ] {
            let err = parse(invalid).expect_err(invalid).to_string();
            assert!(
                err.contains("blendSpace"),
                "expected clear blendSpace validation error for `{invalid}`, got: {err}"
            );
        }
    }
}
