use std::collections::BTreeMap;
use crate::state::StoredValue;

pub(crate) mod actor_blur;
pub(crate) mod actor_color_grade;
pub(crate) mod actor_motion;
pub(crate) mod actor_tint;
pub(crate) mod animation;
pub(crate) mod bytecode_bundle;
pub(crate) mod capabilities;
mod command;
pub mod custom_modules;
pub use custom_modules::{
    CustomNativeModule, CustomNativeModuleError, CustomNativeModules, CustomStoryCallContext,
    CustomStoryFunction, CustomStoryHandler, CustomUiCallContext, CustomUiFunction,
    CustomUiHandler, HirakuNativeModulesAppExt,
};
pub(crate) mod entry_baseline;
mod execution_runtime;
pub(crate) mod navigation;
pub(crate) mod project;
pub(crate) mod replay;
mod replay_restore;
mod runtime;
mod stdlib;
mod story_runtime;
pub(crate) mod text;
mod ui_runtime;
mod ui_vm;
mod ui_payload;
pub(crate) mod ui_contracts;
mod scopes;
mod storage_api;
pub(crate) mod story;
pub(crate) mod ui;


#[cfg(test)]
pub(crate) static DIAGNOSTICS_EMITTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The terminal boundary for script/UI/HSON diagnostics. Never pass rendered
/// reports through tracing: its formatter may escape their ANSI sequences.
/// Callers keep the error as data until this boundary, avoiding duplicate output.
pub(crate) fn emit_script_diagnostic(context: &str, diagnostic: &str) {
    #[cfg(test)]
    DIAGNOSTICS_EMITTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Err(error) = hiraku_script::emit_rendered_diagnostic(context, diagnostic) {
        bevy::log::error!("failed to write script diagnostic to stderr: {error}");
    }
}

pub(crate) fn emit_ui_diagnostic(context: &str, path: Option<&str>, diagnostic: &str) {
    match path {
        Some(path) => emit_script_diagnostic(&format!("{context} in `{path}`"), diagnostic),
        None => emit_script_diagnostic(context, diagnostic),
    }
}

pub(crate) fn report_ui_value_error(property: &str, expected: &str, actual: &hiraku_script::Value) {
    emit_script_diagnostic(property, &format!("expected {expected}, got {actual:?}"));
}



fn stored_value_to_hks(value: StoredValue) -> hiraku_script::Value {
    match value {
        StoredValue::Bool(value) => hiraku_script::Value::Bool(value),
        StoredValue::Int(value) => hiraku_script::Value::Int(value),
        StoredValue::UInt(value) => hiraku_script::Value::UInt(value),
        StoredValue::Float(value) => hiraku_script::Value::Number(value),
        StoredValue::Duration(value) => hiraku_script::Value::Duration(value),
        StoredValue::String(value) => hiraku_script::Value::String(value),
        StoredValue::Array(values) => {
            hiraku_script::Value::List(values.into_iter().map(stored_value_to_hks).collect())
        }
        StoredValue::Map(values) => hiraku_script::Value::Map(
            values
                .into_iter()
                .map(|(name, value)| (name, stored_value_to_hks(value)))
                .collect(),
        ),
    }
}

/// Only top-level runtime-only globals are excluded from the plain-data view.
/// A supported container must convert in full; nested values cannot disappear.
pub(crate) fn hks_globals_to_stored(
    globals: &BTreeMap<String, hiraku_script::Value>,
) -> Result<BTreeMap<String, StoredValue>, hiraku_script::native::NativeError> {
    use hiraku_script::Value;
    globals
        .iter()
        .filter(|(_, value)| {
            matches!(
                value,
                Value::Bool(_) | Value::Number(_) | Value::Int(_) | Value::UInt(_)
                    | Value::Duration(_) | Value::String(_) | Value::List(_) | Value::Map(_)
            )
        })
        .map(|(name, value)| {
            hks_value_to_stored(value)
                .map(|value| (name.clone(), value))
                .map_err(|error| {
                    hiraku_script::native::NativeError::message(format!(
                        "global `{name}` cannot be stored: {error}"
                    ))
                })
        })
        .collect()
}

/// Persist only values whose shape and type can round-trip through StoredValue.
pub(crate) fn hks_value_to_stored(
    value: &hiraku_script::Value,
) -> Result<StoredValue, hiraku_script::native::NativeError> {
    use hiraku_script::{Value, native::NativeError};
    match value {
        Value::Bool(value) => Ok(StoredValue::Bool(*value)),
        Value::Number(value) => Ok(StoredValue::Float(*value)),
        Value::Int(value) => Ok(StoredValue::Int(*value)),
        Value::UInt(value) => Ok(StoredValue::UInt(*value)),
        Value::Duration(value) => Ok(StoredValue::Duration(*value)),
        Value::String(value) => Ok(StoredValue::String(value.clone())),
        Value::List(values) => values
            .iter()
            .map(hks_value_to_stored)
            .collect::<Result<Vec<_>, _>>()
            .map(StoredValue::Array),
        Value::Map(fields) => fields
            .iter()
            .map(|(key, value)| hks_value_to_stored(value).map(|value| (key.clone(), value)))
            .collect::<Result<BTreeMap<_, _>, _>>()
            .map(StoredValue::Map),
        _ => Err(NativeError::message(
            "stored values require plain String/Bool/number/Duration/List/record data; optional, tuple, nominal values, functions and live handles require a richer transport",
        )),
    }
}

#[cfg(test)]
mod restore_tests ;
