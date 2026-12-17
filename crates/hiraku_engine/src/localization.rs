//! Active language and its resolved translation table.
//!
//! Scripts are written in the project's original language; translations come
//! from `localization.csv` keyed by text id. Switching languages reads the
//! catalog synchronously, so the game cannot present another frame of text in
//! the old language once the switch was requested.

use std::{collections::HashMap, sync::Arc};

use bevy::prelude::*;

use crate::vfs::{HdpVfs, LocalizationSettings};

/// Returns the operating system or browser's active locale as a normalized
/// BCP-47 tag (for example `"zh-CN"`, `"zh-TW"`, `"zh-HK"`, `"ja-JP"`, or
/// `"en-US"`), falling back to `"en"` when unavailable.
///
/// Normalization converts `_` separators to `-`, strips POSIX encoding/modifier
/// suffixes (`.UTF-8`, `@euro`), canonicalizes BCP-47 subtag casing, and folds
/// Apple/ICU Chinese script tags (`zh-Hans-CN` -> `zh-CN`, `zh-Hant-TW` ->
/// `zh-TW`, `zh-Hant-HK` -> `zh-HK`, `zh-Hant-MO` -> `zh-MO`, `zh-Hans-SG` ->
/// `zh-SG`, bare `zh-Hans` -> `zh-CN`, bare `zh-Hant` -> `zh-TW`).
pub fn system_locale() -> String {
    sys_locale::get_locale()
        .map(|raw| normalize_system_locale(&raw))
        .unwrap_or_else(|| "en".to_owned())
}

pub(crate) fn normalize_system_locale(raw: &str) -> String {
    let trimmed = raw.trim();
    // Strip POSIX encoding (`.UTF-8`) and modifier (`@euro`) suffixes.
    let without_suffix = trimmed
        .split(['.', '@'])
        .next()
        .unwrap_or("")
        .trim();
    if without_suffix.is_empty()
        || without_suffix.eq_ignore_ascii_case("c")
        || without_suffix.eq_ignore_ascii_case("posix")
    {
        return "en".to_owned();
    }

    let replaced = without_suffix.replace('_', "-");
    let raw_parts: Vec<&str> = replaced
        .split('-')
        .filter(|part| !part.is_empty())
        .collect();
    if raw_parts.is_empty() {
        return "en".to_owned();
    }

    let mut parts: Vec<String> = Vec::with_capacity(raw_parts.len());
    for (idx, part) in raw_parts.iter().enumerate() {
        if idx == 0 {
            parts.push(part.to_ascii_lowercase());
        } else if part.len() == 4 && part.bytes().all(|b| b.is_ascii_alphabetic()) {
            // BCP-47 script subtag: Title-Case (e.g. `Hans`, `Hant`, `Latn`).
            let mut chars = part.chars();
            let mut formatted = String::with_capacity(4);
            if let Some(first) = chars.next() {
                formatted.push(first.to_ascii_uppercase());
            }
            for ch in chars {
                formatted.push(ch.to_ascii_lowercase());
            }
            parts.push(formatted);
        } else if (part.len() == 2 && part.bytes().all(|b| b.is_ascii_alphabetic()))
            || (part.len() == 3 && part.bytes().all(|b| b.is_ascii_digit()))
        {
            // BCP-47 region subtag: UPPERCASE (e.g. `CN`, `TW`, `HK`, `JP`, `US`, `419`).
            parts.push(part.to_ascii_uppercase());
        } else {
            parts.push(part.to_ascii_lowercase());
        }
    }

    if parts[0] == "zh" {
        match parts.get(1).map(String::as_str) {
            Some("Hans") => {
                return match parts.get(2).map(String::as_str) {
                    Some("CN") => "zh-CN".to_owned(),
                    Some("SG") => "zh-SG".to_owned(),
                    _ => "zh-CN".to_owned(),
                };
            }
            Some("Hant") => {
                return match parts.get(2).map(String::as_str) {
                    Some("TW") => "zh-TW".to_owned(),
                    Some("HK") => "zh-HK".to_owned(),
                    Some("MO") => "zh-MO".to_owned(),
                    _ => "zh-TW".to_owned(),
                };
            }
            _ => {}
        }
    }

    parts.join("-")
}

/// Per-language media replacements: base name → language → variant name.
pub(crate) type Variants = std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>;

/// The variant of `name` for the first language of `chain` that declares one.
pub(crate) fn variant<'a>(variants: &'a Variants, chain: &[Box<str>], name: &str) -> Option<&'a str> {
    let declared = variants.get(name)?;
    chain.iter().find_map(|language| declared.get(&**language)).map(String::as_str)
}

pub(crate) fn declare_variant(variants: &mut Variants, base: String, language: String, name: String) -> Result<(), String> {
    if base == name {
        return Err(format!("`{name}` cannot be a language variant of itself"));
    }
    match variants.entry(base).or_default().entry(language) {
        std::collections::btree_map::Entry::Occupied(entry) => Err(format!(
            "`{}` already has a `{}` variant `{}`", name, entry.key(), entry.get())),
        std::collections::btree_map::Entry::Vacant(entry) => { entry.insert(name); Ok(()) }
    }
}

#[derive(Clone, Debug, Default)]
struct Table {
    language: Arc<str>,
    entries: Arc<HashMap<Box<str>, Box<str>>>,
}

#[derive(Resource, Clone, Debug, Default)]
pub(crate) struct Localization {
    settings: Option<Arc<LocalizationSettings>>,
    table: Table,
    /// Optional second language rendered beside the active one; dialogue
    /// and history UIs read it as `secondaryText`.
    secondary: Option<Table>,
    /// Changes whenever presented text must be rendered again.
    pub(crate) revision: u64,
}

impl Localization {
    /// The declared language to use: the stored preference when still
    /// declared, otherwise the scripts' own language.
    fn select<'a>(settings: &'a LocalizationSettings, preferred: Option<&'a str>) -> &'a str {
        preferred
            .filter(|id| Self::declared(settings, id))
            .unwrap_or(&settings.original)
    }

    fn declared(settings: &LocalizationSettings, language: &str) -> bool {
        settings.languages.iter().any(|candidate| candidate.id == language)
    }

    pub(crate) fn load(vfs: &HdpVfs, preferred: Option<&str>, secondary: Option<&str>) -> Result<Self, String> {
        let Some(settings) = vfs.localization_settings().map_err(|error| error.to_string())? else {
            return Ok(Self::default());
        };
        let declared = Arc::new(settings);
        let primary = Self::select(&declared, preferred);
        let secondary = secondary.filter(|id| Self::declared(&declared, id));
        let needs_catalog = !declared.chain(primary).is_empty()
            || secondary.is_some_and(|id| !declared.chain(id).is_empty());
        // Parse localization.csv at most once at boot even when dual-language
        // display is enabled, and skip parsing completely for the original language.
        let catalog = if needs_catalog { vfs.read_catalog()? } else { None };
        let table = Self::table_from_catalog(&declared, primary, catalog.as_ref())?;
        let secondary = secondary
            .map(|id| Self::table_from_catalog(&declared, id, catalog.as_ref()))
            .transpose()?;
        Ok(Self { settings: Some(declared), table, secondary, revision: 1 })
    }

    fn table_from_catalog(
        settings: &LocalizationSettings,
        language: &str,
        catalog: Option<&hiraku_text::catalog::Catalog>,
    ) -> Result<Table, String> {
        if !Self::declared(settings, language) {
            return Err(format!("language `{language}` is not declared in settings.hson"));
        }
        let chain = settings.chain(language);
        if chain.is_empty() {
            return Ok(Table { language: language.into(), entries: Arc::new(HashMap::new()) });
        }
        let Some(catalog) = catalog else {
            return Err("localization.csv is missing".into());
        };
        if let Some(missing) = chain.iter().find(|id| catalog.column(id).is_none()) {
            warn!("localization.csv has no `{missing}` column; showing fallback text");
        }
        Ok(Table { language: language.into(), entries: Arc::new(catalog.translations(&chain)) })
    }

    fn read(&self, vfs: &HdpVfs, language: &str) -> Result<Table, String> {
        let Some(settings) = self.settings.as_deref() else {
            return Err("this project declares no `localization` languages".into());
        };
        if !Self::declared(settings, language) {
            return Err(format!("language `{language}` is not declared in settings.hson"));
        }
        if settings.chain(language).is_empty() {
            return Ok(Table { language: language.into(), entries: Arc::new(HashMap::new()) });
        }
        let catalog = vfs.read_catalog()?;
        Self::table_from_catalog(settings, language, catalog.as_ref())
    }

    /// Replaces the active table. On failure the previous language stays.
    pub(crate) fn switch(&mut self, vfs: &HdpVfs, language: &str) -> Result<(), String> {
        self.table = self.read(vfs, language)?;
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }

    /// `None` turns the second language off.
    pub(crate) fn switch_secondary(&mut self, vfs: &HdpVfs, language: Option<&str>) -> Result<(), String> {
        self.secondary = language.map(|language| self.read(vfs, language)).transpose()?;
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }

    pub(crate) fn language(&self) -> &str {
        &self.table.language
    }

    pub(crate) fn secondary_language(&self) -> Option<&str> {
        self.secondary.as_ref().map(|table| &*table.language)
    }

    /// The second language as a renderer of its own, if enabled.
    pub(crate) fn secondary(&self) -> Option<Self> {
        let table = self.secondary.clone()?;
        Some(Self { settings: self.settings.clone(), table, secondary: None, revision: self.revision })
    }

    pub(crate) fn settings(&self) -> Option<&LocalizationSettings> {
        self.settings.as_deref()
    }

    pub(crate) fn is_declared(&self, language: &str) -> bool {
        self.settings
            .as_deref()
            .is_some_and(|settings| Self::declared(settings, language))
    }

    /// Updates the cached primary language id inside the Story VM immediately
    /// before ECS `follow_preference` loads the full catalog table.
    pub(crate) fn preview_language(&mut self, language: &str) {
        self.table.language = language.into();
    }

    /// Updates the cached secondary language id inside the Story VM immediately
    /// before ECS `follow_preference` loads the full catalog table.
    pub(crate) fn preview_secondary_language(&mut self, language: Option<&str>) {
        self.secondary = language.map(|id| Table {
            language: id.into(),
            entries: Arc::new(HashMap::new()),
        });
    }

    /// The active language followed by its declared fallbacks, without the
    /// original language (whose assets need no variant).
    pub(crate) fn chain(&self) -> Vec<&str> {
        self.settings.as_deref().map_or_else(Vec::new, |settings| settings.chain(self.language()))
    }

    /// Untranslated ids keep the authored source text.
    pub(crate) fn translate<'a>(&'a self, id: Option<&str>, source: &'a str) -> &'a str {
        id.and_then(|id| self.table.entries.get(id)).map_or(source, AsRef::as_ref)
    }

    /// Follows `UserSettings` language changes, e.g. a UI `localization.lang`
    /// assignment, in the same frame as the preference command.
    pub(crate) fn follow_preference(
        settings: Res<crate::storage::UserSettings>,
        vfs: Option<Res<crate::vfs::VfsResource>>,
        mut localization: ResMut<Self>,
        mut models: ResMut<crate::ui::UiModels>,
        mut history: ResMut<crate::scene::DialogueHistoryState>,
        mut shared: ResMut<crate::state::SceneSharedState>,
        mut media: (Option<ResMut<crate::texture::TextureCatalog>>, Option<ResMut<crate::movie::MovieCatalog>>),
    ) {
        let (Some(vfs), Some(declared)) = (vfs, localization.settings.clone()) else { return };
        if history.localization.revision != localization.revision {
            history.localization = localization.clone();
        }
        // Media named in later commands and UIs use the language's variants.
        // Catalogs may also load after the language was chosen.
        if localization.is_changed() || media.0.as_ref().is_some_and(|t| t.is_added()) || media.1.as_ref().is_some_and(|m| m.is_added()) {
            let chain = localization.chain();
            if let Some(textures) = media.0.as_mut() && textures.bypass_change_detection().set_languages(&chain) {
                textures.set_changed();
            }
            if let Some(movies) = media.1.as_mut() && movies.bypass_change_detection().set_languages(&chain) {
                movies.set_changed();
            }
        }
        if !settings.is_changed() {
            return;
        }
        let secondary = settings.secondary_language.as_deref().filter(|id| Self::declared(&declared, id));
        if secondary != localization.secondary_language() {
            match localization.switch_secondary(&vfs.0, secondary) {
                Ok(()) => models.set_localization(localization.clone()),
                Err(error) => crate::script::emit_script_diagnostic("failed to switch secondary language", &error),
            }
        }
        let language = Self::select(&declared, settings.language.as_deref());
        if language == localization.language() {
            return;
        }
        if let Err(error) = localization.switch(&vfs.0, language) {
            crate::script::emit_script_diagnostic("failed to switch language", &error);
            return;
        }
        models.set_localization(localization.clone());
        history.localization = localization.clone();
        if let Some((previous, text)) = history.rerender(&localization)
            && let Some(dialogue) = shared.0.dialogue.as_mut()
            && dialogue.text == previous
        {
            dialogue.text = text;
            if let Some(entry) = history.entries.last() {
                dialogue.speaker.clone_from(&entry.speaker);
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
