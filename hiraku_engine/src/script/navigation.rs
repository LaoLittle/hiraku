use hiraku_script::{
    ScriptType,
    native::{FromHksValue, HksScriptType, NativeError, NativeRegistry},
    runtime::{BuiltinCall, Value},
};
use serde::{Deserialize, Serialize};

/// Convert a canonical dot-separated module name (e.g. `scripts.ch01.adv02`)
/// into a project-root-relative `.hks` path (`scripts/ch01/adv02.hks`).
pub(crate) fn module_name_to_path(module: &str) -> String {
    format!("{}.hks", module.replace('.', "/"))
}

/// Resolve a project-root-relative navigation path while preserving any
/// `hdp://<archive>/` prefix from the caller's origin.
pub(crate) fn resolve_navigation_path(
    vfs: &crate::vfs::HdpVfs,
    origin: Option<&str>,
    path: &str,
) -> String {
    if path.starts_with("hdp://") || path.contains("://") {
        return vfs.resolve_path(None, path);
    }
    if let Some(archive_root) = origin
        .and_then(|o| o.strip_prefix("hdp://"))
        .and_then(|rest| rest.split_once('/'))
        .map(|(archive, _)| format!("hdp://{archive}/"))
    {
        return vfs.resolve_path(Some(&archive_root), path);
    }
    vfs.resolve_path(None, path)
}

/// Complete configuration for a terminal jump; there is no deferred builder.
pub(crate) struct NavigationOptions {
    reset: NavigationResetValue,
    preload: Option<bool>,
}

impl HksScriptType for NavigationOptions {
    fn hks_script_type<C>(registry: &mut NativeRegistry<C>) -> ScriptType {
        ScriptType::Record(std::collections::BTreeMap::from([
            (
                "reset".into(),
                Option::<NavigationResetValue>::hks_script_type(registry),
            ),
            ("preload".into(), Option::<bool>::hks_script_type(registry)),
        ]))
    }
}

impl FromHksValue for NavigationOptions {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        let Value::Map(fields) = value else {
            return Err(NativeError::message("goto options must be a record"));
        };
        if fields.keys().any(|key| key != "reset" && key != "preload") {
            return Err(NativeError::message(
                "goto options accept only `reset` and `preload`",
            ));
        }
        Ok(Self {
            reset: fields
                .get("reset")
                .map(Option::<NavigationResetValue>::from_hks_value)
                .transpose()?
                .flatten()
                .unwrap_or(NavigationResetValue::None),
            preload: fields
                .get("preload")
                .map(Option::<bool>::from_hks_value)
                .transpose()?
                .flatten(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum NavigationKind {
    Goto,
    Call,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum NavigationReset {
    #[default]
    None,
    Presentation,
    Session,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NavigationRequest {
    pub path: String,
    pub kind: NavigationKind,
    pub reset: NavigationReset,
    /// None inherits the execution context; ordinary navigation preloads.
    #[serde(default)]
    pub preload: Option<bool>,
    #[serde(default)]
    pub origin: Option<String>,
}

impl NavigationRequest {
    pub(crate) fn should_preload(&self, caller: Option<&crate::script::story::StoryRuntime>) -> bool {
        self.preload.unwrap_or_else(|| {
            self.kind != NavigationKind::Call || caller.is_none_or(|story| story.preload_calls)
        })
    }

    pub(crate) fn from_goto_call(call: &BuiltinCall) -> Result<Self, NativeError> {
        if !(1..=2).contains(&call.arguments.len()) {
            return Err(NativeError::message(
                "story.goto expects a path and optional options record",
            ));
        }
        let path = match &call.arguments[0].value {
            Value::Module(module) => module_name_to_path(module),
            Value::String(path) => path.clone(),
            _ => {
                return Err(NativeError::TypeMismatch("Module"));
            }
        };
        let options = call
            .arguments
            .get(1)
            .map(|arg| Option::<NavigationOptions>::from_hks_value(&arg.value))
            .transpose()?
            .flatten();
        let mut request = Self::goto(path)?;
        if let Some(options) = options {
            request.reset = options.reset.into();
            request.preload = options.preload;
        }
        Ok(request)
    }

    pub(crate) fn goto(path: String) -> Result<Self, NativeError> {
        validate_path(&path)?;
        Ok(Self {
            path,
            kind: NavigationKind::Goto,
            reset: NavigationReset::None,
            preload: None,
            origin: None,
        })
    }

    pub(crate) fn call(path: String) -> Result<Self, NativeError> {
        validate_path(&path)?;
        Ok(Self {
            path,
            kind: NavigationKind::Call,
            reset: NavigationReset::None,
            preload: None,
            origin: None,
        })
    }

    pub(crate) fn with_origin(mut self, origin: Option<String>) -> Self {
        self.origin = origin;
        self
    }
}

fn validate_path(path: &str) -> Result<(), NativeError> {
    if path.trim().is_empty() {
        return Err(NativeError::message("story path must not be empty"));
    }
    Ok(())
}

hiraku_script::hks_define! {
#[hks(effect = pure)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NavigationResetValue {
    None,
    Presentation,
    Session,
}

impl NavigationResetValue {
    #[getter]
    fn none() -> NavigationResetValue { Self::None }
    #[getter]
    fn presentation() -> NavigationResetValue { Self::Presentation }
    #[getter]
    fn session() -> NavigationResetValue { Self::Session }
}
}

impl From<NavigationResetValue> for NavigationReset {
    fn from(value: NavigationResetValue) -> Self {
        match value {
            NavigationResetValue::None => Self::None,
            NavigationResetValue::Presentation => Self::Presentation,
            NavigationResetValue::Session => Self::Session,
        }
    }
}
