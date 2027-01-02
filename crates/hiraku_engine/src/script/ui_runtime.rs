use std::collections::BTreeMap;

use thiserror::Error;

use crate::state::StoredValue;

/// Immutable story data exposed while a declarative UI component is evaluated.
#[derive(Clone, Debug, Default)]
pub struct UiContext {
    story: BTreeMap<String, StoredValue>,
    preferences: crate::storage::UserSettings,
    pub(crate) current_music: String,
    fixed_pitch_families: crate::fonts::FamilyCatalog,
    font_collection: crate::fonts::FontCollection,
    pub(crate) localization: crate::localization::Localization,
    voice_characters: std::sync::Arc<BTreeMap<String, String>>,
    service_revisions: BTreeMap<&'static str, u64>,
    countdowns: BTreeMap<String, std::time::Duration>,
    custom_modules: crate::script::custom_modules::CustomNativeModules,
}

impl UiContext {
    pub(crate) fn countdown_remaining(&self, name: &str) -> Result<Option<hiraku_script::ScriptDuration>, hiraku_script::native::NativeError> {
        self.countdowns.get(name).map(|duration| {
            i64::try_from(duration.as_nanos())
                .map(hiraku_script::ScriptDuration::from_nanos)
                .map_err(|_| hiraku_script::native::NativeError::message("countdown exceeds Duration range"))
        }).transpose()
    }

    pub(crate) fn with_countdowns(
        mut self,
        countdowns: BTreeMap<String, std::time::Duration>,
    ) -> Self {
        self.countdowns = countdowns;
        self
    }
    pub fn new(story: BTreeMap<String, StoredValue>) -> Self {
        Self {
            story,
            ..Self::default()
        }
    }

    pub(crate) fn service_revision(&self, service: &str) -> u64 {
        self.service_revisions
            .get(service)
            .copied()
            .unwrap_or_default()
    }

    /// Attaches custom Story / UI native modules so UI evaluation resolves
    /// host-registered UI native functions.
    pub fn with_custom_modules(
        mut self,
        modules: crate::script::custom_modules::CustomNativeModules,
    ) -> Self {
        self.custom_modules = modules;
        self
    }

    pub fn custom_modules(&self) -> &crate::script::custom_modules::CustomNativeModules {
        &self.custom_modules
    }

    /// Host settings are native context, not implicit script global declarations.
    pub fn with_preferences(mut self, preferences: crate::storage::UserSettings) -> Self {
        self.preferences = preferences;
        self
    }

    pub(crate) fn preferences(&self) -> &crate::storage::UserSettings {
        &self.preferences
    }

    pub(crate) fn with_music(mut self, models: &crate::ui::UiModels) -> Self {
        self.current_music.clone_from(&models.current_music);
        if let Some(&revision) = models.service_revisions.get("music") { self.service_revisions.insert("music", revision); }
        self
    }

    pub(crate) fn with_fonts(mut self, models: &crate::ui::UiModels) -> Self {
        self.fixed_pitch_families = models.fixed_pitch_families.clone();
        self.font_collection = models.font_collection.clone();
        if let Some(&revision) = models.service_revisions.get("fonts") {
            self.service_revisions.insert("fonts", revision);
        }
        self
    }

    pub(crate) fn with_localization(mut self, models: &crate::ui::UiModels) -> Self {
        self.localization = models.localization.clone();
        if let Some(&revision) = models.service_revisions.get("localization") {
            self.service_revisions.insert("localization", revision);
        }
        self
    }

    pub(crate) fn with_voice_characters(mut self, models: &crate::ui::UiModels) -> Self {
        self.voice_characters = models.voice_characters.clone();
        self
    }

    pub(crate) fn voice_character(&self, name: &str) -> Option<&str> {
        self.voice_characters.get(name).map(String::as_str)
    }

    pub(crate) fn with_localization_state(
        mut self,
        localization: crate::localization::Localization,
    ) -> Self {
        self.localization = localization;
        self
    }

    pub(crate) fn fixed_pitch_families(&self, sample: &str) -> Vec<String> {
        crate::fonts::matching(&self.fixed_pitch_families, sample)
    }

    pub(crate) fn measure_text_width(&self, text: &str, font_size: f64, family: Option<&str>) -> f64 {
        crate::fonts::measure_width(&self.font_collection, text, font_size, family)
    }

    pub fn story_value(&self, key: &str) -> Option<&StoredValue> {
        crate::ui::model_value(&self.story, key)
    }

    pub(crate) fn story_values(&self) -> &BTreeMap<String, StoredValue> {
        &self.story
    }

    pub(crate) fn update_services(&mut self, models: &crate::ui::UiModels) {
        self.service_revisions.clone_from(&models.service_revisions);
        self.current_music.clone_from(&models.current_music);
        self.fixed_pitch_families
            .clone_from(&models.fixed_pitch_families);
        self.font_collection.clone_from(&models.font_collection);
        self.localization.clone_from(&models.localization);
        self.voice_characters = models.voice_characters.clone();
        self.countdowns.clone_from(&models.countdowns);
        self.preferences.clone_from(&models.preferences);
        if models.custom_modules.has_ui_functions() {
            self.custom_modules = models.custom_modules.clone();
        }
    }

    /// Copies only the host services referenced by `\0service/<name>` dependencies.
    pub(crate) fn update_selected_services(
        &mut self,
        models: &crate::ui::UiModels,
        dependencies: &std::collections::BTreeSet<String>,
    ) {
        for dep in dependencies {
            let Some(service) = dep.strip_prefix("\0service/") else {
                continue;
            };
            match service {
                "preferences" => {
                    self.preferences.clone_from(&models.preferences);
                    self.voice_characters = models.voice_characters.clone();
                }
                "localization" => {
                    self.localization.clone_from(&models.localization);
                }
                "fonts" => {
                    self.fixed_pitch_families
                        .clone_from(&models.fixed_pitch_families);
                    self.font_collection.clone_from(&models.font_collection);
                }
                "music" => {
                    self.current_music.clone_from(&models.current_music);
                }
                "clock" => {
                    self.countdowns.clone_from(&models.countdowns);
                }
                _ => {}
            }
            if let Some((&key, &revision)) = models.service_revisions.get_key_value(service) {
                self.service_revisions.insert(key, revision);
            }
        }
        if models.custom_modules.has_ui_functions() {
            self.custom_modules = models.custom_modules.clone();
        }
    }

    pub(crate) fn update_models(&mut self, models: &crate::ui::UiModels) {
        self.update_services(models);
        self.story.extend(
            models
                .roots()
                .map(|(name, value)| (name.to_owned(), value.clone())),
        );
    }

    /// Expands values captured from the story while preserving unknown paths
    /// for the ECS-owned live signal resolver.
    pub(crate) fn expand_binding(&self, input: &str) -> Result<String, UiContextError> {
        let mut output = String::new();
        let mut rest = input;
        while let Some(start) = rest.find("${") {
            output.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            let end = after.find('}').ok_or_else(|| {
                UiContextError::Template(format!("unterminated UI binding in `{input}`"))
            })?;
            let key = &after[..end];
            if let Some(value) = self.story_value(key) {
                output.push_str(&display_value(value)?);
            } else {
                output.push_str("${");
                output.push_str(key);
                output.push('}');
            }
            rest = &after[end + 1..];
        }
        output.push_str(rest);
        Ok(output)
    }
}

fn display_value(value: &StoredValue) -> Result<String, UiContextError> {
    match value {
        StoredValue::Bool(value) => Ok(value.to_string()),
        StoredValue::Int(value) => Ok(value.to_string()),
        StoredValue::UInt(value) => Ok(value.to_string()),
        StoredValue::Float(value) => Ok(value.to_string()),
        StoredValue::Duration(value) => Ok(value.to_string()),
        StoredValue::String(value) => Ok(value.clone()),
        StoredValue::Array(_) | StoredValue::Map(_) => Err(UiContextError::Template(
            "array and map story values cannot be interpolated into UI text".to_string(),
        )),
    }
}

#[derive(Debug, Error)]
pub(crate) enum UiContextError {
    #[error("invalid UI template: {0}")]
    Template(String),
}

/// A semantic UI result. The story runtime, not the renderer, applies it.
#[derive(Clone, Debug, PartialEq)]
pub struct UiIntent {
    pub screen: String,
    pub value: StoredValue,
}

#[cfg(test)]
mod tests ;
