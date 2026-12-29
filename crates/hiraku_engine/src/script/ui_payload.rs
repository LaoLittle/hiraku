//! Explicit UI messages use the script persistence carrier, not model snapshots.
use hiraku_script::{LinkedProgram, SymbolManifest, Value};
use serde::{Deserialize, Serialize};

// Keep the persistence codec's binary tags intact across textual save/replay
// serde: textual numbers alone do not distinguish Duration, Int and UInt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UiPayload(std::sync::Arc<Vec<u8>>);

impl UiPayload {
    pub(crate) fn encode(value: &Value, symbols: &SymbolManifest) -> Result<Self, String> {
        hiraku_script::persistence::encode(value, symbols).map(|bytes| Self(std::sync::Arc::new(bytes)))
    }

    pub(crate) fn plain(value: &Value) -> Result<Self, String> {
        Self::encode(value, &SymbolManifest::default())
    }

    #[cfg(test)]
    pub(crate) fn unit() -> Self {
        Self::plain(&Value::Unit).expect("unit is portable UI data")
    }

    #[cfg(test)]
    pub(crate) fn test_value(&self) -> Value {
        hiraku_script::persistence::decode(&self.0, &SymbolManifest::default())
            .expect("plain test payload")
    }

    pub(crate) fn from_stored(value: &crate::state::StoredValue) -> Result<Self, String> {
        Self::plain(&super::stored_value_to_hks(value.clone()))
    }

    pub(crate) fn decode_choice_index(&self) -> Option<i64> {
        match hiraku_script::persistence::decode(&self.0, &SymbolManifest::default()).ok()? {
            Value::Int(index) => Some(index),
            _ => None,
        }
    }

    pub(crate) fn decode(&self, symbols: &SymbolManifest, program: &LinkedProgram) -> Result<Value, String> {
        let value = hiraku_script::persistence::decode(&self.0, symbols)?;
        fn validate(value: &Value, symbols: &SymbolManifest, program: &LinkedProgram) -> Result<(), String> {
            match value {
                Value::Typed { type_id, value } => {
                    let name = symbols.resolve(*type_id).ok_or("unknown UI payload type")?;
                    if program.native_manifest.foreign_nominal(*type_id).is_some()
                        || (name == "Outcome"
                            && program.native_manifest.symbols().find("Outcome") == Some(*type_id))
                    {
                        return validate(value, symbols, program);
                    }
                    let shared = program.modules.iter().filter_map(|module| {
                        let namespace = module.name.as_deref()?;
                        name.strip_prefix(namespace).is_some_and(|rest| rest.starts_with('.'))
                            .then_some((namespace.len(), module))
                    }).max_by_key(|(length, _)| *length).is_some_and(|(_, module)| {
                        module.neutral && module.execution_bytecode().global_types.iter()
                            .any(|id| module.execution_bytecode().symbols.resolve(*id) == Some(name))
                    });
                    if !shared { return Err(format!("UI payload type `{name}` is not declared by a neutral shared module")); }
                    validate(value, symbols, program)
                }
                Value::Map(fields) => fields.values().try_for_each(|value| validate(value, symbols, program)),
                Value::Tuple(values) | Value::List(values) => values.iter().try_for_each(|value| validate(value, symbols, program)),
                Value::Optional(Some(value)) => validate(value, symbols, program),
                _ => Ok(()),
            }
        }
        validate(&value, symbols, program)?;
        Ok(value)
    }

    pub(crate) fn replay_value(&self) -> Result<crate::state::StoredValue, String> {
        hiraku_script::hson::to_string(self).map(crate::state::StoredValue::String).map_err(|error| error.to_string())
    }

    pub(crate) fn from_replay(value: crate::state::StoredValue) -> Result<Self, String> {
        let crate::state::StoredValue::String(value) = value else { return Err("invalid recorded UI payload".into()) };
        hiraku_script::hson::from_str(&value).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests ;
