use hiraku_script::{
    ScriptType,
    native::{FromHksValue, HksScriptType, NativeError, NativeRegistry},
    runtime::Value,
};
use serde::{Deserialize, Serialize};

use crate::state::StoredValue;

fn record_fields(mut value: &Value) -> Option<&std::collections::BTreeMap<String, Value>> {
    while let Value::Typed { value: inner, .. } = value { value = inner; }
    match value { Value::Map(fields) => Some(fields), _ => None }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InputPermissions {
    pub advance: bool,
    pub pause: bool,
    pub fast_forward: bool,
    pub skip_movie: bool,
    pub auto: bool,
    pub visibility: bool,
    pub history: bool,
    pub rollback: bool,
    /// Project-defined actions, not new global engine hotkeys. None preserves
    /// the unrestricted behavior of projects and saves predating this field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actions: Option<Vec<String>>,
}

impl Default for InputPermissions {
    fn default() -> Self {
        Self {
            advance: true,
            pause: true,
            fast_forward: true,
            skip_movie: true,
            auto: true,
            visibility: true,
            history: true,
            rollback: true,
            actions: None,
        }
    }
}

impl InputPermissions {
    fn fields(&self) -> [(&'static str, bool); 8] {
        [
            ("advance", self.advance),
            ("pause", self.pause),
            ("fastForward", self.fast_forward),
            ("skipMovie", self.skip_movie),
            ("auto", self.auto),
            ("visibility", self.visibility),
            ("history", self.history),
            ("rollback", self.rollback),
        ]
    }

    /// `input.<name>` is usable now; `input.permissions.<name>` is what the
    /// story granted, unaffected by a temporary `enabled: false`. HUD controls
    /// use the latter for visibility so cutscene input locks do not flicker them.
    pub(crate) fn model(&self, blocked: bool) -> StoredValue {
        let fields = self.fields();
        let mut model = fields
            .iter()
            .map(|&(name, allowed)| (name.into(), StoredValue::Bool(allowed && !blocked)))
            .collect::<std::collections::BTreeMap<_, _>>();
        model.insert("unrestrictedActions".into(), StoredValue::Bool(!blocked && self.actions.is_none()));
        let actions = self.actions.as_deref().filter(|_| !blocked).unwrap_or_default();
        model.insert("actions".into(), StoredValue::Array(actions.iter().cloned().map(StoredValue::String).collect()));
        model.insert(
            "permissions".into(),
            StoredValue::Map(
                fields
                    .into_iter()
                    .map(|(name, allowed)| (name.into(), StoredValue::Bool(allowed)))
                    .collect(),
            ),
        );
        StoredValue::Map(model)
    }

    pub(crate) fn model_type() -> ScriptType {
        let permissions = Self::default()
            .fields()
            .into_iter()
            .map(|(name, _)| (name.to_owned(), ScriptType::Bool))
            .collect::<std::collections::BTreeMap<_, _>>();
        let mut model = permissions.clone();
        model.insert("unrestrictedActions".into(), ScriptType::Bool);
        model.insert("actions".into(), ScriptType::List(Box::new(ScriptType::String)));
        model.insert("permissions".into(), ScriptType::Record(permissions));
        ScriptType::Record(model)
    }

    fn authoring_type() -> ScriptType {
        ScriptType::PartialRecord(
            Self::default()
                .fields()
                .into_iter()
                .map(|(name, _)| (name.into(), ScriptType::Bool))
                .chain(std::iter::once(("actions".into(), ScriptType::List(Box::new(ScriptType::String)))))
                .collect(),
        )
    }
}

impl FromHksValue for InputPermissions {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        let Some(fields) = record_fields(value) else {
            return Err(NativeError::message("input permissions require a record"));
        };
        let mut result = Self::default();
        for (name, value) in fields.iter() {
            if name == "actions" {
                result.actions = Some(Vec::<String>::from_hks_value(value)?);
                continue;
            }
            let target = match name.as_str() {
                "advance" => &mut result.advance,
                "pause" => &mut result.pause,
                "fastForward" => &mut result.fast_forward,
                "skipMovie" => &mut result.skip_movie,
                "auto" => &mut result.auto,
                "visibility" => &mut result.visibility,
                "history" => &mut result.history,
                "rollback" => &mut result.rollback,
                _ => {
                    return Err(NativeError::message(format!(
                        "unknown input permission `{name}`"
                    )));
                }
            };
            *target = bool::from_hks_value(value)?;
        }
        Ok(result)
    }
}

/// The complete retained input state. Playback starts idle, with input allowed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InputMode {
    pub(crate) enabled: bool,
    pub(crate) permissions: InputPermissions,
    pub(crate) fast_forward: bool,
    pub(crate) auto: bool,
}

impl Default for InputMode {
    fn default() -> Self {
        Self {
            enabled: true,
            permissions: InputPermissions::default(),
            fast_forward: false,
            auto: false,
        }
    }
}

impl InputMode {
    /// UI playback changes must obey the same gate as authoring patches.
    pub(crate) fn clamp_playback(&mut self) {
        self.fast_forward &= self.enabled && self.permissions.fast_forward;
        self.auto &= self.enabled && self.permissions.auto;
    }

    /// The UI's `input` model describes effective permissions, not playback.
    pub(crate) fn model(&self) -> StoredValue {
        self.permissions.model(!self.enabled)
    }
}

/// Missing fields preserve the corresponding complete state; null is not absence.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct InputPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    permissions: Option<InputPermissions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fast_forward: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auto: Option<bool>,
}

impl InputPatch {
    pub(crate) fn playback(fast_forward: bool, auto: bool) -> Self {
        Self { fast_forward: Some(fast_forward), auto: Some(auto), ..Self::default() }
    }

    /// Resolve the whole record before publishing a single state change.
    pub(crate) fn apply(&self, current: &InputMode) -> InputMode {
        let mut mode = InputMode {
            enabled: self.enabled.unwrap_or(current.enabled),
            permissions: self
                .permissions
                .as_ref()
                .unwrap_or(&current.permissions)
                .clone(),
            fast_forward: self.fast_forward.unwrap_or(current.fast_forward),
            auto: self.auto.unwrap_or(current.auto),
        };
        mode.clamp_playback();
        mode
    }

    /// Later writes in one scope replace only the explicitly supplied fields.
    pub(crate) fn merge(&mut self, new: &Self) {
        if let Some(enabled) = new.enabled {
            self.enabled = Some(enabled);
        }
        if let Some(permissions) = &new.permissions {
            self.permissions = Some(permissions.clone());
        }
        if let Some(fast_forward) = new.fast_forward {
            self.fast_forward = Some(fast_forward);
        }
        if let Some(auto) = new.auto {
            self.auto = Some(auto);
        }
    }
}

impl HksScriptType for InputPatch {
    fn hks_script_type<C>(_: &mut NativeRegistry<C>) -> ScriptType {
        ScriptType::PartialRecord(std::collections::BTreeMap::from([
            ("enabled".into(), ScriptType::Bool),
            ("permissions".into(), InputPermissions::authoring_type()),
            ("fastForward".into(), ScriptType::Bool),
            ("auto".into(), ScriptType::Bool),
        ]))
    }
}

impl FromHksValue for InputPatch {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        let Some(fields) = record_fields(value) else {
            return Err(NativeError::message("input mode requires a record"));
        };
        let mut patch = Self::default();
        for (name, value) in fields {
            match name.as_str() {
                "enabled" => patch.enabled = Some(bool::from_hks_value(value)?),
                "permissions" => {
                    patch.permissions =
                        Some(InputPermissions::from_hks_value(value)?);
                }
                "fastForward" => {
                    patch.fast_forward = Some(bool::from_hks_value(value)?);
                }
                "auto" => patch.auto = Some(bool::from_hks_value(value)?),
                _ => {
                    return Err(NativeError::message(format!(
                        "unknown input mode field `{name}`"
                    )));
                }
            }
        }
        Ok(patch)
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use hiraku_script::hson;
    use std::collections::BTreeMap;

    fn record<const N: usize>(fields: [(&str, Value); N]) -> Value {
        Value::Map(
            fields
                .into_iter()
                .map(|(name, value)| (name.into(), value))
                .collect::<BTreeMap<_, _>>(),
        )
    }

    fn apply(mode: &InputMode, value: Value) -> InputMode {
        InputPatch::from_hks_value(&value)
            .expect("input patch")
            .apply(mode)
    }

    #[test]
    fn missing_fields_preserve_current_restrictions_and_playback() {
        let locked = InputMode {
            enabled: false,
            permissions: InputPermissions {
                pause: false,
                history: false,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            apply(&locked, record([("auto", Value::Bool(true))])),
            locked
        );
        let playing = InputMode {
            fast_forward: true,
            ..Default::default()
        };
        let patched = apply(
            &playing,
            record([(
                "auto",
                Value::Bool(true),
            )]),
        );
        assert!(patched.fast_forward);
        assert!(patched.auto);
        assert_eq!(patched.permissions, playing.permissions);
        assert_eq!(apply(&patched, record([])), patched);
        let mut scoped = InputPatch::from_hks_value(&record([
            ("enabled", Value::Bool(false)),
            ("permissions", record([("pause", Value::Bool(false))])),
        ]))
        .expect("initial scope");
        scoped.merge(
            &InputPatch::from_hks_value(&record([("auto", Value::Bool(true))]))
                .expect("later scope write"),
        );
        let merged = scoped.apply(&playing);
        assert!(!merged.enabled && !merged.permissions.pause);
        assert!(!merged.auto && !merged.fast_forward);
        scoped.merge(
            &InputPatch::from_hks_value(&record([(
                "permissions",
                record([("history", Value::Bool(false))]),
            )]))
            .expect("replace scoped permissions"),
        );
        let merged = scoped.apply(&playing);
        assert!(merged.permissions.pause);
        assert!(!merged.permissions.history);
        assert!(!merged.enabled && !merged.auto && !merged.fast_forward);
    }

    #[test]
    fn explicit_permissions_expand_defaults_instead_of_merging_old_restrictions() {
        let current = InputMode {
            permissions: InputPermissions {
                advance: false,
                pause: false,
                ..Default::default()
            },
            fast_forward: true,
            auto: true,
            ..Default::default()
        };
        let patched = apply(
            &current,
            record([(
                "permissions",
                record([("auto", Value::Bool(false))]),
            )]),
        );
        assert!(patched.permissions.advance);
        assert!(patched.permissions.pause);
        assert!(!patched.permissions.auto);
        assert!(patched.fast_forward);
        assert!(!patched.auto);
        let expanded = apply(&current, record([("permissions", record([]))]));
        assert_eq!(expanded.permissions, InputPermissions::default());
        assert!(expanded.fast_forward && expanded.auto);
    }

    #[test]
    fn global_and_permission_gates_clamp_playback_without_resurrecting_it() {
        let playing = InputMode {
            fast_forward: true,
            auto: true,
            ..Default::default()
        };
        let locked = apply(&playing, record([("enabled", Value::Bool(false))]));
        assert!(!locked.fast_forward && !locked.auto);
        let StoredValue::Map(mut model) = locked.model() else {
            panic!("input model record")
        };
        // A temporary lock disables every action but keeps the story's grants,
        // so HUD controls stay put during a cutscene input lock.
        let Some(StoredValue::Map(granted)) = model.remove("permissions") else {
            panic!("granted permissions record")
        };
        assert_eq!(model.remove("actions"), Some(StoredValue::Array(vec![])));
        assert!(granted.values().all(|value| matches!(value, StoredValue::Bool(true))));
        assert!(
            model
                .values()
                .all(|value| matches!(value, StoredValue::Bool(false)))
        );
        let unlocked = apply(&locked, record([("enabled", Value::Bool(true))]));
        assert!(!unlocked.fast_forward && !unlocked.auto);
        let denied = apply(
            &playing,
            record([
                (
                    "permissions",
                    record([
                        ("fastForward", Value::Bool(false)),
                        ("auto", Value::Bool(false)),
                    ]),
                ),
                ("fastForward", Value::Bool(true)),
                ("auto", Value::Bool(true)),
            ]),
        );
        assert!(!denied.fast_forward && !denied.auto);
        let auto_only = apply(
            &playing,
            record([("permissions", record([("fastForward", Value::Bool(false))]))]),
        );
        assert!(!auto_only.fast_forward && auto_only.auto);
    }

    #[test]
    fn malformed_fields_and_explicit_null_are_rejected() {
        for value in [
            Value::Null,
            Value::Bool(true),
            record([("unknown", Value::Bool(true))]),
            record([("permissions", Value::Bool(true))]),
            record([("permissions", Value::Null)]),
            record([("permissions", Value::Optional(None))]),
            record([("permissions", record([("unknown", Value::Bool(true))]))]),
        ] {
            assert!(
                InputPatch::from_hks_value(&value).is_err(),
                "accepted invalid patch: {value:?}"
            );
        }
        for name in ["enabled", "fastForward", "auto"] {
            for value in [Value::Null, Value::Optional(None), Value::Int(1)] {
                assert!(
                    InputPatch::from_hks_value(&record([(name, value)])).is_err(),
                    "accepted invalid boolean field: {name}"
                );
            }
        }
        for value in [Value::Null, Value::Optional(None), Value::Int(1)] {
            assert!(
                InputPatch::from_hks_value(&record([(
                    "permissions",
                    record([("pause", value)]),
                )]))
                .is_err()
            );
        }
    }

    #[test]
    fn complete_mode_round_trips_with_idle_startup_defaults() {
        let initial = InputMode::default();
        assert!(initial.enabled);
        assert!(!initial.fast_forward && !initial.auto);
        assert_eq!(initial.permissions, InputPermissions::default());
        let mode = apply(
            &initial,
            record([
                ("permissions", record([("history", Value::Bool(false))])),
                ("auto", Value::Bool(true)),
            ]),
        );
        let bytes = hson::to_vec(&mode).expect("serialize complete mode");
        let restored: InputMode = hson::from_slice(&bytes).expect("restore complete mode");
        assert_eq!(restored, mode);
        let patch = InputPatch::from_hks_value(&record([("auto", Value::Bool(true))]))
            .expect("sparse patch");
        let bytes = hson::to_vec(&patch).expect("serialize scope patch");
        let restored: InputPatch = hson::from_slice(&bytes).expect("restore scope patch");
        assert_eq!(restored.apply(&initial), patch.apply(&initial));
        assert_eq!(restored.apply(&mode), patch.apply(&mode));
    }
}
