//! Editor internationalization powered by `rust-i18n`.
//!
//! Supported locales live under `hiraku_editor/locales/` (`en.yml`, `zh-CN.yml`) and are
//! compiled directly into the binary so both desktop and `wasm32` targets switch languages
//! instantaneously without runtime filesystem I/O.

use bevy::prelude::*;
use bevy::window::RequestRedraw;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EditorLanguage {
    #[default]
    En,
    ZhCn,
}

impl EditorLanguage {
    pub const ALL: [Self; 2] = [Self::En, Self::ZhCn];

    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhCn => "zh-CN",
        }
    }

    pub const fn native_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::ZhCn => "简体中文",
        }
    }

    pub fn from_code(code: &str) -> Self {
        let lower = code.trim().to_ascii_lowercase();
        if lower.starts_with("zh") {
            Self::ZhCn
        } else {
            Self::En
        }
    }
}

/// Active UI language resource. Bumping `revision` triggers `sync_localized_texts` and
/// dynamic panels (Hub, Preferences, About, Toolbar) to re-translate live.
#[derive(Resource, Clone, Debug)]
pub struct LanguageState {
    pub current: EditorLanguage,
    pub revision: u64,
}

impl Default for LanguageState {
    fn default() -> Self {
        Self::new(EditorLanguage::En)
    }
}

impl LanguageState {
    pub fn new(lang: EditorLanguage) -> Self {
        rust_i18n::set_locale(lang.code());
        Self {
            current: lang,
            revision: 1,
        }
    }

    pub fn set(&mut self, lang: EditorLanguage) -> bool {
        if self.current == lang {
            return false;
        }
        self.current = lang;
        rust_i18n::set_locale(lang.code());
        self.revision = self.revision.wrapping_add(1);
        true
    }
}

/// Look up a translated string for `key` using the active `rust-i18n` locale.
pub fn tr(key: &str) -> String {
    crate::_rust_i18n_translate(rust_i18n::locale().as_ref(), key).into_owned()
}

/// Marker attached to static `Text` entities whose content should automatically re-translate
/// whenever `LanguageState` changes.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct LocalizedText(pub &'static str);

#[derive(Resource, Default)]
struct LocalizedTextSync {
    last_revision: u64,
}

pub struct EditorI18nPlugin;

impl Plugin for EditorI18nPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LocalizedTextSync>()
            .add_systems(Update, sync_localized_texts);
    }
}

fn sync_localized_texts(
    lang: Res<LanguageState>,
    mut sync: ResMut<LocalizedTextSync>,
    mut q_texts: Query<(&LocalizedText, &mut Text)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if sync.last_revision == lang.revision {
        return;
    }
    sync.last_revision = lang.revision;
    for (loc, mut text) in &mut q_texts {
        let translated = tr(loc.0);
        if text.0 != translated {
            text.0 = translated;
        }
    }
    redraw.write(RequestRedraw);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_i18n_switches_between_english_and_simplified_chinese() {
        let mut lang = LanguageState::new(EditorLanguage::En);
        assert_eq!(tr("settings.title"), "Settings");
        assert_eq!(tr("about.license_summary"), "Licensed under MIT OR Apache-2.0");

        assert!(lang.set(EditorLanguage::ZhCn));
        assert_eq!(tr("settings.title"), "设置");
        assert_eq!(tr("toolbar.preferences"), "偏好设置");
        assert_eq!(tr("toolbar.help"), "帮助");
        assert_eq!(tr("toolbar.about"), "关于");

        // Restore default English locale for other parallel tests.
        assert!(lang.set(EditorLanguage::En));
        assert_eq!(tr("settings.title"), "Settings");
    }
}
