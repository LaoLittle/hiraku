//! Public host extension API for registering custom Story and UI native modules.
//!
//! External Rust hosts (custom game launchers, plugins, editors, or SDK bindings)
//! can expose custom native functions to `.hks` Story and UI scripts without
//! modifying `hiraku-engine` internals.
//!
//! # Quick Example
//! ```ignore
//! use std::sync::Arc;
//! use hiraku_engine::{
//!     CustomNativeModule, CustomNativeModules, FunctionSignature,
//!     HirakuNativeModulesAppExt, NativeEffect, NativeReplayPolicy, ScriptType, Value,
//! };
//!
//! let mut module = CustomNativeModule::new("analytics");
//! module.story_fn_with_policy(
//!     "sessionId",
//!     FunctionSignature {
//!         receiver: None,
//!         parameters: vec![],
//!         variadic: None,
//!         result: ScriptType::String,
//!         auto_bounds: vec![],
//!     },
//!     NativeEffect::Query,
//!     NativeReplayPolicy::RecordResult,
//!     Arc::new(|_ctx, _args| Ok(Value::String("sess-42".into()))),
//! );
//!
//! let mut modules = CustomNativeModules::new();
//! modules.register_module(module).expect("valid custom module");
//! ```

use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, OnceLock};

use bevy::prelude::{App, Resource};
use hiraku_script::native::{NativeRegistry, RegistrationError, stable_builtin_id};
use hiraku_script::{BuiltinId, BuiltinManifest};
use thiserror::Error;

pub use hiraku_script::native::NativeError;
pub use hiraku_script::{
    FunctionSignature, NativeAuthoringMeta, NativeEffect, NativeParamAuthoringMeta,
    NativeReplayPolicy, ScriptType, Value,
};

use crate::script::capabilities::{StoryEffect, StoryHostContext};
use crate::script::ui_vm::UiVmContext;
use crate::state::StoredValue;

/// Errors returned when validating or registering custom Story / UI native modules.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum CustomNativeModuleError {
    #[error("invalid custom native name `{0}`")]
    InvalidName(String),
    #[error("duplicate custom native function `{0}`")]
    DuplicateName(String),
    #[error("custom native `{0}` collides with a built-in engine symbol or global")]
    BuiltInCollision(String),
    #[error("failed to register custom native function: {0}")]
    Registration(String),
}

impl From<RegistrationError> for CustomNativeModuleError {
    fn from(error: RegistrationError) -> Self {
        match error {
            RegistrationError::DuplicateName(name) => Self::DuplicateName(name),
            RegistrationError::DuplicateId {
                existing,
                attempted,
                ..
            } => Self::DuplicateName(format!("{attempted} (conflicts with `{existing}`)")),
            other => Self::Registration(other.to_string()),
        }
    }
}

/// Host call context passed to custom Story native functions during execution.
pub struct CustomStoryCallContext<'a> {
    inner: &'a mut StoryHostContext,
}

impl<'a> CustomStoryCallContext<'a> {
    pub(crate) fn new(inner: &'a mut StoryHostContext) -> Self {
        Self { inner }
    }

    /// Virtual path of the `.hks` script invoking this native function, if known.
    pub fn origin(&self) -> Option<&str> {
        self.inner.origin.as_deref()
    }

    /// Current logical canvas dimensions `[width, height]`.
    pub fn canvas_size(&self) -> [f32; 2] {
        self.inner.canvas_size()
    }

    /// Active primary localization language id.
    pub fn language(&self) -> &str {
        self.inner.localization.language()
    }

    /// Active secondary localization language id, if any.
    pub fn secondary_language(&self) -> Option<&str> {
        self.inner.localization.secondary_language()
    }

    /// Emits a `StoryEffect::Log` message through the Story runtime effect pipeline.
    pub fn emit_log(&mut self, message: impl Into<String>) {
        self.inner.push_effect(StoryEffect::Log(message.into()));
    }
}

/// Host call context passed to custom UI native functions during UI render,
/// reactive property evaluation, or UI callbacks.
pub struct CustomUiCallContext<'a> {
    inner: &'a mut UiVmContext,
}

impl<'a> CustomUiCallContext<'a> {
    pub(crate) fn new(inner: &'a mut UiVmContext) -> Self {
        Self { inner }
    }

    /// Virtual path of the UI script invoking this native function, if known.
    pub fn origin(&self) -> Option<&str> {
        self.inner
            .ui_call_origin
            .as_deref()
            .or(self.inner.navigation_origin.as_deref())
    }

    /// Active primary localization language id.
    pub fn language(&self) -> &str {
        self.inner.values.localization.language()
    }

    /// Active secondary localization language id, if any.
    pub fn secondary_language(&self) -> Option<&str> {
        self.inner.values.localization.secondary_language()
    }

    /// `true` when invoked from an interactive callback (e.g. `onClick`), `false`
    /// during pure/query composition or reactive property evaluation.
    pub fn in_callback(&self) -> bool {
        self.inner.in_callback
    }

    /// Read-only access to a story/model value exposed to the current UI evaluation.
    pub fn story_value(&self, key: &str) -> Option<&StoredValue> {
        self.inner.values.story_value(key)
    }
}

/// Callback type for custom Story native functions.
pub type CustomStoryHandler = Arc<
    dyn Fn(&mut CustomStoryCallContext<'_>, &[Value]) -> Result<Value, NativeError> + Send + Sync,
>;

/// Callback type for custom UI native functions.
pub type CustomUiHandler = Arc<
    dyn Fn(&mut CustomUiCallContext<'_>, &[Value]) -> Result<Value, NativeError> + Send + Sync,
>;

/// Registration descriptor for one custom Story native function.
#[derive(Clone)]
pub struct CustomStoryFunction {
    namespace: Option<String>,
    name: String,
    signature: FunctionSignature,
    effect: NativeEffect,
    replay_policy: Option<NativeReplayPolicy>,
    authoring: Option<NativeAuthoringMeta>,
    handler: CustomStoryHandler,
}

impl fmt::Debug for CustomStoryFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CustomStoryFunction")
            .field("namespace", &self.namespace)
            .field("name", &self.name)
            .field("signature", &self.signature)
            .field("effect", &self.effect)
            .field("replay_policy", &self.replay_policy)
            .field("authoring", &self.authoring)
            .finish_non_exhaustive()
    }
}

impl CustomStoryFunction {
    /// Creates a top-level custom Story native function (called as `name(...)`).
    pub fn new(
        name: impl Into<String>,
        signature: FunctionSignature,
        effect: NativeEffect,
        handler: CustomStoryHandler,
    ) -> Self {
        Self {
            namespace: None,
            name: name.into(),
            signature,
            effect,
            replay_policy: None,
            authoring: None,
            handler,
        }
    }

    /// Creates a namespaced custom Story native function (called as `namespace.name(...)`).
    pub fn in_namespace(
        namespace: impl Into<String>,
        name: impl Into<String>,
        signature: FunctionSignature,
        effect: NativeEffect,
        handler: CustomStoryHandler,
    ) -> Self {
        let namespace = namespace.into();
        Self {
            namespace: (!namespace.is_empty()).then_some(namespace),
            name: name.into(),
            signature,
            effect,
            replay_policy: None,
            authoring: None,
            handler,
        }
    }

    /// Overrides the replay policy for Story trace recording / rollback / seek.
    ///
    /// When omitted, defaults to [`NativeEffect::default_replay_policy`]
    /// (`RecordResult` for `Query`, `Execute` for `Pure`/`Effect`).
    pub fn with_replay_policy(mut self, policy: NativeReplayPolicy) -> Self {
        self.replay_policy = Some(policy);
        self
    }

    /// Attaches optional authoring metadata (docstrings, labels, parameter metadata)
    /// surfaced by LSP and editor tooling.
    pub fn with_authoring(mut self, meta: NativeAuthoringMeta) -> Self {
        self.authoring = Some(meta);
        self
    }

    pub fn namespace(&self) -> Option<&str> {
        self.namespace.as_deref()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn canonical_name(&self) -> String {
        match &self.namespace {
            Some(ns) => format!("{ns}.{}", self.name),
            None => self.name.clone(),
        }
    }

    pub fn signature(&self) -> &FunctionSignature {
        &self.signature
    }

    pub fn effect(&self) -> NativeEffect {
        self.effect
    }

    pub fn effective_replay_policy(&self) -> NativeReplayPolicy {
        self.replay_policy
            .unwrap_or_else(|| self.effect.default_replay_policy())
    }

    pub fn authoring(&self) -> Option<&NativeAuthoringMeta> {
        self.authoring.as_ref()
    }
}

/// Registration descriptor for one custom UI native function.
#[derive(Clone)]
pub struct CustomUiFunction {
    namespace: Option<String>,
    name: String,
    signature: FunctionSignature,
    effect: NativeEffect,
    authoring: Option<NativeAuthoringMeta>,
    handler: CustomUiHandler,
}

impl fmt::Debug for CustomUiFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CustomUiFunction")
            .field("namespace", &self.namespace)
            .field("name", &self.name)
            .field("signature", &self.signature)
            .field("effect", &self.effect)
            .field("authoring", &self.authoring)
            .finish_non_exhaustive()
    }
}

impl CustomUiFunction {
    /// Creates a top-level custom UI native function (called as `name(...)`).
    pub fn new(
        name: impl Into<String>,
        signature: FunctionSignature,
        effect: NativeEffect,
        handler: CustomUiHandler,
    ) -> Self {
        Self {
            namespace: None,
            name: name.into(),
            signature,
            effect,
            authoring: None,
            handler,
        }
    }

    /// Creates a namespaced custom UI native function (called as `namespace.name(...)`).
    pub fn in_namespace(
        namespace: impl Into<String>,
        name: impl Into<String>,
        signature: FunctionSignature,
        effect: NativeEffect,
        handler: CustomUiHandler,
    ) -> Self {
        let namespace = namespace.into();
        Self {
            namespace: (!namespace.is_empty()).then_some(namespace),
            name: name.into(),
            signature,
            effect,
            authoring: None,
            handler,
        }
    }

    /// Attaches optional authoring metadata surfaced by LSP and editor tooling.
    pub fn with_authoring(mut self, meta: NativeAuthoringMeta) -> Self {
        self.authoring = Some(meta);
        self
    }

    pub fn namespace(&self) -> Option<&str> {
        self.namespace.as_deref()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn canonical_name(&self) -> String {
        match &self.namespace {
            Some(ns) => format!("{ns}.{}", self.name),
            None => self.name.clone(),
        }
    }

    pub fn signature(&self) -> &FunctionSignature {
        &self.signature
    }

    pub fn effect(&self) -> NativeEffect {
        self.effect
    }

    pub fn authoring(&self) -> Option<&NativeAuthoringMeta> {
        self.authoring.as_ref()
    }
}

/// Builder grouping related custom Story and/or UI native functions under a namespace.
#[derive(Clone, Debug, Default)]
pub struct CustomNativeModule {
    namespace: String,
    story_functions: Vec<CustomStoryFunction>,
    ui_functions: Vec<CustomUiFunction>,
}

impl CustomNativeModule {
    /// Creates a module whose convenience helpers register functions under `namespace.<name>`.
    pub fn new(namespace: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            story_functions: Vec::new(),
            ui_functions: Vec::new(),
        }
    }

    /// Creates a module for top-level (non-namespaced) custom native functions.
    pub fn global() -> Self {
        Self::default()
    }

    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// Registers a custom Story native function in this module's namespace.
    pub fn story_fn(
        &mut self,
        name: impl Into<String>,
        signature: FunctionSignature,
        effect: NativeEffect,
        handler: CustomStoryHandler,
    ) -> &mut Self {
        self.story_functions.push(CustomStoryFunction::in_namespace(
            self.namespace.clone(),
            name,
            signature,
            effect,
            handler,
        ));
        self
    }

    /// Registers a custom Story native function with an explicit [`NativeReplayPolicy`].
    pub fn story_fn_with_policy(
        &mut self,
        name: impl Into<String>,
        signature: FunctionSignature,
        effect: NativeEffect,
        replay_policy: NativeReplayPolicy,
        handler: CustomStoryHandler,
    ) -> &mut Self {
        self.story_functions.push(
            CustomStoryFunction::in_namespace(
                self.namespace.clone(),
                name,
                signature,
                effect,
                handler,
            )
            .with_replay_policy(replay_policy),
        );
        self
    }

    /// Adds a fully configured [`CustomStoryFunction`] descriptor to this module.
    pub fn add_story_function(&mut self, function: CustomStoryFunction) -> &mut Self {
        self.story_functions.push(function);
        self
    }

    /// Registers a custom UI native function in this module's namespace.
    pub fn ui_fn(
        &mut self,
        name: impl Into<String>,
        signature: FunctionSignature,
        effect: NativeEffect,
        handler: CustomUiHandler,
    ) -> &mut Self {
        self.ui_functions.push(CustomUiFunction::in_namespace(
            self.namespace.clone(),
            name,
            signature,
            effect,
            handler,
        ));
        self
    }

    /// Adds a fully configured [`CustomUiFunction`] descriptor to this module.
    pub fn add_ui_function(&mut self, function: CustomUiFunction) -> &mut Self {
        self.ui_functions.push(function);
        self
    }

    pub fn story_functions(&self) -> &[CustomStoryFunction] {
        &self.story_functions
    }

    pub fn ui_functions(&self) -> &[CustomUiFunction] {
        &self.ui_functions
    }
}

struct CustomNativeModulesInner {
    story_functions: Vec<CustomStoryFunction>,
    ui_functions: Vec<CustomUiFunction>,
    story_registry: OnceLock<Arc<NativeRegistry<StoryHostContext>>>,
    ui_registry: OnceLock<Arc<NativeRegistry<UiVmContext>>>,
}

impl fmt::Debug for CustomNativeModulesInner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CustomNativeModulesInner")
            .field("story_functions", &self.story_functions)
            .field("ui_functions", &self.ui_functions)
            .finish()
    }
}

/// Validated collection of custom Story and UI native modules attachable to
/// [`crate::HirakuPlugin`], Bevy [`App`], [`crate::UiContext`], or offline
/// compilation / validation APIs.
#[derive(Clone, Debug, Default, Resource)]
pub struct CustomNativeModules {
    inner: Option<Arc<CustomNativeModulesInner>>,
}

impl CustomNativeModules {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` when no custom Story or UI native functions are registered.
    pub fn is_empty(&self) -> bool {
        self.inner.as_ref().is_none_or(|inner| {
            inner.story_functions.is_empty() && inner.ui_functions.is_empty()
        })
    }

    /// Returns `true` when at least one custom Story native function is registered.
    pub fn has_story_functions(&self) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|inner| !inner.story_functions.is_empty())
    }

    /// Returns `true` when at least one custom UI native function is registered.
    pub fn has_ui_functions(&self) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|inner| !inner.ui_functions.is_empty())
    }

    pub fn story_functions(&self) -> &[CustomStoryFunction] {
        self.inner
            .as_ref()
            .map_or(&[], |inner| inner.story_functions.as_slice())
    }

    pub fn ui_functions(&self) -> &[CustomUiFunction] {
        self.inner
            .as_ref()
            .map_or(&[], |inner| inner.ui_functions.as_slice())
    }

    /// Validates and registers all Story and UI functions from `module` atomically.
    ///
    /// Rejects invalid names, reserved prefixes (`intrinsics`, `__*`), duplicates,
    /// and collisions with built-in engine functions, selectors, or globals.
    pub fn register_module(
        &mut self,
        module: CustomNativeModule,
    ) -> Result<&mut Self, CustomNativeModuleError> {
        if module.story_functions.is_empty() && module.ui_functions.is_empty() {
            return Ok(self);
        }

        let mut next_story = self.story_functions().to_vec();
        let mut next_ui = self.ui_functions().to_vec();

        if !module.story_functions.is_empty() {
            let base_story = crate::script::capabilities::story_manifest();
            validate_story_batch(&base_story, &next_story, &module.story_functions)?;
            next_story.extend(module.story_functions);
        }
        if !module.ui_functions.is_empty() {
            let base_ui = crate::script::ui_vm::authoring_api().0;
            validate_ui_batch(&base_ui, &next_ui, &module.ui_functions)?;
            next_ui.extend(module.ui_functions);
        }

        self.inner = Some(Arc::new(CustomNativeModulesInner {
            story_functions: next_story,
            ui_functions: next_ui,
            story_registry: OnceLock::new(),
            ui_registry: OnceLock::new(),
        }));
        Ok(self)
    }

    /// Validates and registers a single custom Story native function.
    pub fn register_story_function(
        &mut self,
        function: CustomStoryFunction,
    ) -> Result<&mut Self, CustomNativeModuleError> {
        let mut module = CustomNativeModule::global();
        module.add_story_function(function);
        self.register_module(module)
    }

    /// Validates and registers a single custom UI native function.
    pub fn register_ui_function(
        &mut self,
        function: CustomUiFunction,
    ) -> Result<&mut Self, CustomNativeModuleError> {
        let mut module = CustomNativeModule::global();
        module.add_ui_function(function);
        self.register_module(module)
    }

    /// Builds the complete Story [`BuiltinManifest`] including these custom modules.
    pub fn story_manifest(&self) -> BuiltinManifest {
        match self.story_registry() {
            Some(registry) => registry.manifest(),
            None => crate::script::capabilities::story_manifest(),
        }
    }

    /// Builds the complete UI [`BuiltinManifest`] including these custom modules.
    pub fn ui_manifest(&self) -> BuiltinManifest {
        match self.ui_registry() {
            Some(registry) => registry.manifest(),
            None => crate::script::ui_vm::authoring_api().0,
        }
    }

    /// Returns a cached Story [`NativeRegistry`] containing built-ins plus these
    /// custom Story functions, or `None` when no custom Story functions exist.
    pub(crate) fn story_registry(&self) -> Option<Arc<NativeRegistry<StoryHostContext>>> {
        let inner = self.inner.as_ref()?;
        if inner.story_functions.is_empty() {
            return None;
        }
        Some(Arc::clone(inner.story_registry.get_or_init(|| {
            let mut registry = crate::script::capabilities::build_story_registry();
            self.apply_to_story_registry(&mut registry)
                .expect("pre-validated custom story modules must register cleanly");
            Arc::new(registry)
        })))
    }

    /// Returns a cached UI [`NativeRegistry`] containing built-ins plus these
    /// custom UI functions, or `None` when no custom UI functions exist.
    pub(crate) fn ui_registry(&self) -> Option<Arc<NativeRegistry<UiVmContext>>> {
        let inner = self.inner.as_ref()?;
        if inner.ui_functions.is_empty() {
            return None;
        }
        Some(Arc::clone(inner.ui_registry.get_or_init(|| {
            let values = crate::script::ui::UiContext::default().with_custom_modules(self.clone());
            Arc::new(crate::script::ui_vm::build_ui_registry(&values))
        })))
    }

    pub(crate) fn apply_to_story_registry(
        &self,
        registry: &mut NativeRegistry<StoryHostContext>,
    ) -> Result<(), CustomNativeModuleError> {
        for func in self.story_functions() {
            register_story_fn_into(registry, func)?;
        }
        Ok(())
    }

    pub(crate) fn apply_to_ui_registry(
        &self,
        registry: &mut NativeRegistry<UiVmContext>,
    ) -> Result<(), CustomNativeModuleError> {
        for func in self.ui_functions() {
            register_ui_fn_into(registry, func)?;
        }
        Ok(())
    }
}

/// Convenience extension trait for registering custom Hiraku native modules directly
/// on a Bevy [`App`].
pub trait HirakuNativeModulesAppExt {
    /// Validates and registers `module` into the app's [`CustomNativeModules`] resource.
    fn register_hiraku_native_module(
        &mut self,
        module: CustomNativeModule,
    ) -> Result<&mut Self, CustomNativeModuleError>;

    /// Replaces the app's [`CustomNativeModules`] resource with `modules`.
    fn set_hiraku_native_modules(&mut self, modules: CustomNativeModules) -> &mut Self;
}

impl HirakuNativeModulesAppExt for App {
    fn register_hiraku_native_module(
        &mut self,
        module: CustomNativeModule,
    ) -> Result<&mut Self, CustomNativeModuleError> {
        if !self.world().contains_resource::<CustomNativeModules>() {
            self.init_resource::<CustomNativeModules>();
        }
        self.world_mut()
            .resource_mut::<CustomNativeModules>()
            .register_module(module)?;
        Ok(self)
    }

    fn set_hiraku_native_modules(&mut self, modules: CustomNativeModules) -> &mut Self {
        self.insert_resource(modules);
        self
    }
}

fn is_valid_ident(ident: &str) -> bool {
    let mut chars = ident.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn validate_names(namespace: Option<&str>, name: &str) -> Result<String, CustomNativeModuleError> {
    if !is_valid_ident(name) || name.starts_with("__") || name == "intrinsics" {
        return Err(CustomNativeModuleError::InvalidName(name.to_owned()));
    }
    if let Some(ns) = namespace {
        if ns.is_empty() {
            return Err(CustomNativeModuleError::InvalidName(ns.to_owned()));
        }
        let segments: Vec<&str> = ns.split('.').collect();
        if segments.first().copied() == Some("intrinsics")
            || segments
                .iter()
                .any(|seg| !is_valid_ident(seg) || seg.starts_with("__"))
        {
            return Err(CustomNativeModuleError::InvalidName(format!("{ns}.{name}")));
        }
        Ok(format!("{ns}.{name}"))
    } else {
        Ok(name.to_owned())
    }
}

fn check_builtin_collision(
    manifest: &BuiltinManifest,
    namespace: Option<&str>,
    name: &str,
    canonical: &str,
) -> Result<(), CustomNativeModuleError> {
    let id = stable_builtin_id(canonical);
    let root = namespace
        .and_then(|ns| ns.split('.').next())
        .unwrap_or(name);

    if manifest.globals().contains_key(root) {
        return Err(CustomNativeModuleError::BuiltInCollision(
            canonical.to_owned(),
        ));
    }
    if manifest.resolve(canonical).is_some()
        || manifest.removed_function(canonical).is_some()
        || manifest.signature(id).is_some()
        || manifest.effect(id).is_some()
    {
        return Err(CustomNativeModuleError::BuiltInCollision(
            canonical.to_owned(),
        ));
    }
    match namespace {
        Some(ns) => {
            if manifest.resolve(root).is_some()
                || manifest.resolve_selector(ns, name).is_some()
                || manifest.removed_selector(ns, name).is_some()
            {
                return Err(CustomNativeModuleError::BuiltInCollision(
                    canonical.to_owned(),
                ));
            }
        }
        None => {
            if manifest.has_selector(name) {
                return Err(CustomNativeModuleError::BuiltInCollision(
                    canonical.to_owned(),
                ));
            }
        }
    }
    Ok(())
}

fn validate_story_batch(
    base_manifest: &BuiltinManifest,
    existing: &[CustomStoryFunction],
    incoming: &[CustomStoryFunction],
) -> Result<(), CustomNativeModuleError> {
    validate_batch(
        base_manifest,
        existing
            .iter()
            .map(|f| (f.namespace(), f.name())),
        incoming
            .iter()
            .map(|f| (f.namespace(), f.name())),
    )
}

fn validate_ui_batch(
    base_manifest: &BuiltinManifest,
    existing: &[CustomUiFunction],
    incoming: &[CustomUiFunction],
) -> Result<(), CustomNativeModuleError> {
    validate_batch(
        base_manifest,
        existing
            .iter()
            .map(|f| (f.namespace(), f.name())),
        incoming
            .iter()
            .map(|f| (f.namespace(), f.name())),
    )
}

fn validate_batch<'a>(
    base_manifest: &BuiltinManifest,
    existing: impl IntoIterator<Item = (Option<&'a str>, &'a str)>,
    incoming: impl IntoIterator<Item = (Option<&'a str>, &'a str)>,
) -> Result<(), CustomNativeModuleError> {
    let mut seen_names: BTreeSet<String> = BTreeSet::new();
    let mut seen_ids: BTreeSet<BuiltinId> = BTreeSet::new();
    let mut seen_free_names: BTreeSet<String> = BTreeSet::new();
    let mut seen_namespace_roots: BTreeSet<String> = BTreeSet::new();

    for (ns, name) in existing {
        let canonical = match ns {
            Some(ns) => format!("{ns}.{name}"),
            None => name.to_owned(),
        };
        seen_names.insert(canonical.clone());
        seen_ids.insert(stable_builtin_id(&canonical));
        if let Some(ns) = ns {
            if let Some(root) = ns.split('.').next() {
                seen_namespace_roots.insert(root.to_owned());
            }
        } else {
            seen_free_names.insert(name.to_owned());
        }
    }

    for (ns, name) in incoming {
        let canonical = validate_names(ns, name)?;
        check_builtin_collision(base_manifest, ns, name, &canonical)?;
        let id = stable_builtin_id(&canonical);
        if !seen_names.insert(canonical.clone()) || !seen_ids.insert(id) {
            return Err(CustomNativeModuleError::DuplicateName(canonical));
        }
        if let Some(ns) = ns {
            let root = ns.split('.').next().unwrap_or(ns);
            if seen_free_names.contains(root) {
                return Err(CustomNativeModuleError::DuplicateName(canonical));
            }
            seen_namespace_roots.insert(root.to_owned());
        } else {
            if seen_namespace_roots.contains(name) {
                return Err(CustomNativeModuleError::DuplicateName(canonical));
            }
            seen_free_names.insert(name.to_owned());
        }
    }
    Ok(())
}

fn collect_call_args(call: &hiraku_script::BuiltinCall, expected_params: usize) -> Vec<Value> {
    let mut args: Vec<Value> = call
        .arguments
        .iter()
        .map(|arg| arg.value.clone())
        .collect();
    while args.len() < expected_params {
        args.push(Value::Optional(None));
    }
    args
}

fn register_story_fn_into(
    registry: &mut NativeRegistry<StoryHostContext>,
    func: &CustomStoryFunction,
) -> Result<(), CustomNativeModuleError> {
    let handler = Arc::clone(&func.handler);
    let expected_params = func.signature.parameters.len();
    let thunk = move |ctx: &mut StoryHostContext, call: &hiraku_script::BuiltinCall| {
        let args = collect_call_args(call, expected_params);
        let mut call_ctx = CustomStoryCallContext::new(ctx);
        (handler)(&mut call_ctx, &args)
    };
    let id = match &func.namespace {
        Some(ns) => registry.register_selector_raw_fn(ns, &func.name, func.effect, thunk)?,
        None => registry.register_raw_fn(&func.name, func.effect, thunk)?,
    };
    registry.set_signature(id, func.signature.clone())?;
    if let Some(policy) = func.replay_policy {
        registry.set_replay_policy(id, policy)?;
    }
    if let Some(meta) = &func.authoring {
        registry.set_authoring_metadata(id, meta.clone())?;
    }
    Ok(())
}

fn register_ui_fn_into(
    registry: &mut NativeRegistry<UiVmContext>,
    func: &CustomUiFunction,
) -> Result<(), CustomNativeModuleError> {
    let handler = Arc::clone(&func.handler);
    let expected_params = func.signature.parameters.len();
    let thunk = move |ctx: &mut UiVmContext, call: &hiraku_script::BuiltinCall| {
        let args = collect_call_args(call, expected_params);
        let mut call_ctx = CustomUiCallContext::new(ctx);
        (handler)(&mut call_ctx, &args)
    };
    let id = match &func.namespace {
        Some(ns) => registry.register_selector_raw_fn(ns, &func.name, func.effect, thunk)?,
        None => registry.register_raw_fn(&func.name, func.effect, thunk)?,
    };
    registry.set_signature(id, func.signature.clone())?;
    if let Some(meta) = &func.authoring {
        registry.set_authoring_metadata(id, meta.clone())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glossary::TermCatalog;
    use crate::script::capabilities::{StoryEffect, compile_story_bytecode_with_modules};
    use crate::script::story::{StoryRuntime, StoryRuntimeEvent};
    use crate::script::ui::UiContext;
    use crate::script::ui_vm::{evaluate_ui_callback_with_args, evaluate_ui_component_named_with_args};
    use crate::texture::TextureCatalog;
    use crate::ui::{ScreenNode, UiModels};
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    fn sig(params: Vec<ScriptType>, result: ScriptType) -> FunctionSignature {
        FunctionSignature {
            receiver: None,
            parameters: params,
            variadic: None,
            result,
            auto_bounds: Vec::new(),
        }
    }

    fn collect_logs(runtime: &mut StoryRuntime) -> Vec<String> {
        let mut logs = Vec::new();
        for _ in 0..128 {
            match runtime.step().expect("story steps cleanly") {
                Some(StoryRuntimeEvent::Effect(StoryEffect::Log(msg))) => logs.push(msg),
                Some(StoryRuntimeEvent::Wait(_)) => runtime.resume(Value::Unit).expect("resume"),
                Some(StoryRuntimeEvent::Completed(_)) => break,
                Some(_) | None => {}
            }
        }
        logs
    }

    #[test]
    fn custom_story_module_executes_and_replays_deterministically_with_record_result() {
        let counter = Arc::new(AtomicI64::new(100));
        let skip_calls = Arc::new(AtomicUsize::new(0));
        let exec_calls = Arc::new(AtomicUsize::new(0));

        let mut module = CustomNativeModule::new("telemetry");
        {
            let counter = Arc::clone(&counter);
            module.add_story_function(
                CustomStoryFunction::in_namespace(
                    "telemetry",
                    "nextId",
                    sig(vec![ScriptType::String], ScriptType::Int),
                    NativeEffect::Query,
                    Arc::new(move |_ctx, args| {
                        let prefix_len = match args.first() {
                            Some(Value::String(s)) => s.len() as i64,
                            _ => return Err(NativeError::TypeMismatch("String")),
                        };
                        Ok(Value::Int(counter.fetch_add(1, Ordering::SeqCst) + prefix_len))
                    }),
                )
                .with_replay_policy(NativeReplayPolicy::RecordResult)
                .with_authoring(
                    NativeAuthoringMeta::new()
                        .with_display_label("Next Telemetry ID")
                        .with_category("Telemetry")
                        .with_doc("Allocates a monotonic ID for the live run."),
                ),
            );
        }
        {
            let skip_calls = Arc::clone(&skip_calls);
            module.story_fn_with_policy(
                "report",
                sig(vec![ScriptType::String], ScriptType::Unit),
                NativeEffect::Effect,
                NativeReplayPolicy::Skip,
                Arc::new(move |ctx, args| {
                    skip_calls.fetch_add(1, Ordering::SeqCst);
                    if let Some(Value::String(tag)) = args.first() {
                        ctx.emit_log(format!("reported:{tag}"));
                    }
                    Ok(Value::Unit)
                }),
            );
        }
        {
            let exec_calls = Arc::clone(&exec_calls);
            module.story_fn_with_policy(
                "ping",
                sig(vec![], ScriptType::Int),
                NativeEffect::Effect,
                NativeReplayPolicy::Execute,
                Arc::new(move |_ctx, _args| {
                    Ok(Value::Int(exec_calls.fetch_add(1, Ordering::SeqCst) as i64 + 1))
                }),
            );
        }

        let mut modules = CustomNativeModules::new();
        modules
            .register_module(module)
            .expect("custom telemetry module registers cleanly");

        let source = r#"
let first: Int = telemetry.nextId("abc")
telemetry.report("live")
let p: Int = telemetry.ping()
log(f"id={first} ping={p}")
"#;
        // Authoring & standalone validation APIs must see custom Story functions.
        crate::validate_story_source_with_modules("telemetry.hks", source, &modules)
            .expect("validate_story_source_with_modules accepts custom calls");
        let diags = crate::authoring::check_story_sources_with_modules(
            vec![hiraku_script::ScriptSource {
                path: "telemetry.hks".into(),
                namespace: None,
                source: source.into(),
            }],
            &modules,
        );
        assert!(diags.is_empty(), "expected 0 diagnostics, got {diags:?}");
        let api = crate::authoring::script_api_with_modules(false, &modules);
        let next_id = api
            .manifest
            .resolve_selector("telemetry", "nextId")
            .expect("custom function present in authoring manifest");
        assert_eq!(
            api.manifest
                .authoring_metadata(next_id)
                .and_then(|m| m.doc.as_deref()),
            Some("Allocates a monotonic ID for the live run.")
        );

        let code = compile_story_bytecode_with_modules("telemetry.hks", source, &modules)
            .expect("custom story compiles");

        let mut live = StoryRuntime::new_with_modules(code.clone(), &modules)
            .expect("live runtime starts with custom modules");
        let live_logs = collect_logs(&mut live);
        assert_eq!(live_logs, vec!["reported:live", "id=103 ping=1"]);
        assert_eq!(skip_calls.load(Ordering::SeqCst), 1);
        assert_eq!(exec_calls.load(Ordering::SeqCst), 1);

        let (trace, unrecordable) = live.take_native_trace();
        assert!(!unrecordable);
        assert_eq!(trace.len(), 1, "only RecordResult query should be traced");

        // Mutate underlying host counter dramatically before replay!
        counter.store(9_999, Ordering::SeqCst);

        let mut replay = StoryRuntime::new_with_modules(code, &modules)
            .expect("replay runtime starts with custom modules");
        replay.replay_inputs(trace);
        let replay_logs = collect_logs(&mut replay);
        // `nextId` replays recorded `103`, `report` is skipped during replay, `ping` re-executes (returns 2).
        assert_eq!(replay_logs, vec!["id=103 ping=2"]);
        assert_eq!(
            skip_calls.load(Ordering::SeqCst),
            1,
            "Skip policy must not re-run during replay"
        );
        assert_eq!(
            exec_calls.load(Ordering::SeqCst),
            2,
            "Execute policy must re-run during replay"
        );
    }

    #[test]
    fn custom_ui_module_compiles_renders_and_executes_callbacks() {
        let clicks = Arc::new(AtomicUsize::new(0));
        let mut module = CustomNativeModule::new("badge");
        module.ui_fn(
            "format",
            sig(vec![ScriptType::String, ScriptType::Int], ScriptType::String),
            NativeEffect::Pure,
            Arc::new(|_ctx, args| {
                let label = match args.first() {
                    Some(Value::String(s)) => s.as_str(),
                    _ => return Err(NativeError::TypeMismatch("String")),
                };
                let rank = match args.get(1) {
                    Some(Value::Int(n)) => *n,
                    _ => return Err(NativeError::TypeMismatch("Int")),
                };
                Ok(Value::String(format!("[{label} #{rank}]")))
            }),
        );
        {
            let clicks = Arc::clone(&clicks);
            module.ui_fn(
                "onSelect",
                sig(vec![ScriptType::Int], ScriptType::Unit),
                NativeEffect::Effect,
                Arc::new(move |ctx, args| {
                    assert!(ctx.in_callback(), "onSelect must run inside callback");
                    let n = match args.first() {
                        Some(Value::Int(n)) => *n as usize,
                        _ => return Err(NativeError::TypeMismatch("Int")),
                    };
                    clicks.fetch_add(n, Ordering::SeqCst);
                    Ok(Value::Unit)
                }),
            );
        }

        let mut modules = CustomNativeModules::new();
        modules
            .register_module(module)
            .expect("custom UI module registers cleanly");

        let source = r#"
global fn view() -> UiNode {
    box {
        text(badge.format("MVP", 7))
        button {
            text("Press")
        }.onClick {
            badge.onSelect(3)
        }
    }
}
"#;
        // Offline UI validation & authoring check must succeed with custom modules
        // and fail with undefined-symbol error without them.
        assert!(
            crate::validate_ui_source("badge.hks", source).is_err(),
            "without custom modules, UI validation must fail"
        );
        crate::validate_ui_source_with_modules("badge.hks", source, &modules)
            .expect("with custom modules, UI validation must succeed");
        let diags = crate::authoring::check_ui_source_with_modules("badge.hks", source, &modules);
        assert!(diags.is_empty(), "expected 0 UI diagnostics, got {diags:?}");

        let screen = evaluate_ui_component_named_with_args(
            "memory://badge.hks",
            source,
            UiContext::default().with_custom_modules(modules.clone()),
            &TextureCatalog::default(),
            &TermCatalog::default(),
            &[StoredValue::Map(BTreeMap::new())],
        )
        .expect("UI component with custom native module evaluates cleanly");

        let debug = format!("{screen:?}");
        assert!(
            debug.contains("[MVP #7]"),
            "expected custom UI function output in rendered tree: {debug}"
        );

        // Extract and invoke the button callback through UiModels carrying custom modules.
        let button_callback = match &screen.root {
            ScreenNode::Box(container) => container
                .children
                .iter()
                .find_map(|child| match child {
                    ScreenNode::Button(btn) => btn.on_click.clone(),
                    _ => None,
                })
                .expect("expected button onClick callback"),
            other => panic!("expected root box container, got {other:?}"),
        };
        let mut models = UiModels::default();
        models.set_custom_modules(modules);
        let _ = evaluate_ui_callback_with_args(&button_callback, &BTreeMap::new(), &models, vec![])
            .expect("UI callback executes custom native function");
        assert_eq!(clicks.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn custom_module_rejects_builtin_and_duplicate_collisions_without_panicking() {
        let noop_story: CustomStoryHandler = Arc::new(|_, _| Ok(Value::Unit));
        let noop_ui: CustomUiHandler = Arc::new(|_, _| Ok(Value::Unit));
        let unit_sig = sig(vec![], ScriptType::Unit);

        let mut modules = CustomNativeModules::new();

        // 1. Built-in Story selector collision (`time.local`, `story.goto`, `clock.countdown`)
        for (ns, name) in [("time", "local"), ("story", "goto"), ("clock", "countdown")] {
            let err = modules
                .register_story_function(CustomStoryFunction::in_namespace(
                    ns,
                    name,
                    unit_sig.clone(),
                    NativeEffect::Query,
                    Arc::clone(&noop_story),
                ))
                .expect_err("built-in Story selector must be rejected");
            assert!(
                matches!(err, CustomNativeModuleError::BuiltInCollision(_)),
                "expected BuiltInCollision for {ns}.{name}, got {err:?}"
            );
        }

        // 2. Built-in Story free function & global collisions (`log`, `choice`, `settings`, `settings.foo`)
        for func in [
            CustomStoryFunction::new("log", unit_sig.clone(), NativeEffect::Effect, Arc::clone(&noop_story)),
            CustomStoryFunction::new("choice", unit_sig.clone(), NativeEffect::Control, Arc::clone(&noop_story)),
            CustomStoryFunction::new("settings", unit_sig.clone(), NativeEffect::Query, Arc::clone(&noop_story)),
            CustomStoryFunction::in_namespace("settings", "custom", unit_sig.clone(), NativeEffect::Query, Arc::clone(&noop_story)),
        ] {
            let err = modules
                .register_story_function(func)
                .expect_err("built-in Story free/global collision must be rejected");
            assert!(matches!(err, CustomNativeModuleError::BuiltInCollision(_)), "{err:?}");
        }

        // 3. Built-in UI collisions (`time.local`, `time.custom` under global `time`, `dialogue.x`, `ui.open`, `text`)
        for func in [
            CustomUiFunction::in_namespace("time", "local", unit_sig.clone(), NativeEffect::Query, Arc::clone(&noop_ui)),
            CustomUiFunction::in_namespace("time", "custom", unit_sig.clone(), NativeEffect::Query, Arc::clone(&noop_ui)),
            CustomUiFunction::in_namespace("dialogue", "custom", unit_sig.clone(), NativeEffect::Query, Arc::clone(&noop_ui)),
            CustomUiFunction::in_namespace("ui", "open", unit_sig.clone(), NativeEffect::Effect, Arc::clone(&noop_ui)),
            CustomUiFunction::new("checkbox", unit_sig.clone(), NativeEffect::Effect, Arc::clone(&noop_ui)),
        ] {
            let err = modules
                .register_ui_function(func)
                .expect_err("built-in UI collision must be rejected");
            assert!(matches!(err, CustomNativeModuleError::BuiltInCollision(_)), "{err:?}");
        }

        // 4. Reserved / invalid names (`intrinsics`, `__internal`, empty)
        for func in [
            CustomStoryFunction::in_namespace("intrinsics", "hack", unit_sig.clone(), NativeEffect::Pure, Arc::clone(&noop_story)),
            CustomStoryFunction::new("__secret", unit_sig.clone(), NativeEffect::Pure, Arc::clone(&noop_story)),
            CustomStoryFunction::new("", unit_sig.clone(), NativeEffect::Pure, Arc::clone(&noop_story)),
            CustomStoryFunction::in_namespace("bad-ns", "ok", unit_sig.clone(), NativeEffect::Pure, Arc::clone(&noop_story)),
        ] {
            let err = modules
                .register_story_function(func)
                .expect_err("reserved/invalid name must be rejected");
            assert!(matches!(err, CustomNativeModuleError::InvalidName(_)), "{err:?}");
        }

        // 5. Duplicate custom function & atomic rollback on partial module failure
        let mut valid = CustomNativeModule::new("custom");
        valid.story_fn("alpha", unit_sig.clone(), NativeEffect::Pure, Arc::clone(&noop_story));
        modules.register_module(valid).expect("valid module succeeds");
        assert_eq!(modules.story_functions().len(), 1);

        let mut dup_batch = CustomNativeModule::new("custom");
        dup_batch.story_fn("beta", unit_sig.clone(), NativeEffect::Pure, Arc::clone(&noop_story));
        dup_batch.story_fn("alpha", unit_sig.clone(), NativeEffect::Pure, Arc::clone(&noop_story));
        let err = modules
            .register_module(dup_batch)
            .expect_err("duplicate must fail");
        assert!(matches!(err, CustomNativeModuleError::DuplicateName(_)), "{err:?}");
        // Atomicity check: `beta` must NOT have been partially inserted!
        assert_eq!(modules.story_functions().len(), 1);
    }

    #[test]
    fn bevy_app_extension_and_bytecode_bundle_support_custom_modules() {
        let mut module = CustomNativeModule::new("host");
        module.story_fn(
            "tag",
            sig(vec![], ScriptType::String),
            NativeEffect::Pure,
            Arc::new(|_, _| Ok(Value::String("v1".into()))),
        );
        module.ui_fn(
            "badge",
            sig(vec![], ScriptType::String),
            NativeEffect::Pure,
            Arc::new(|_, _| Ok(Value::String("UI-OK".into()))),
        );

        let mut app = App::new();
        app.register_hiraku_native_module(module)
            .expect("register via App extension");
        let modules = app.world().resource::<CustomNativeModules>().clone();
        assert_eq!(modules.story_functions().len(), 1);
        assert_eq!(modules.ui_functions().len(), 1);

        // Compile a project bytecode bundle containing both custom Story and UI calls.
        let dir = std::env::temp_dir().join(format!(
            "hiraku_custom_mod_bundle_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("ui")).unwrap();
        std::fs::write(
            dir.join("settings.hson"),
            r#".{ name: "CustomModBundle", startup: "startup.hks" }"#,
        )
        .unwrap();
        std::fs::write(dir.join("startup.hks"), r#"log(host.tag())"#).unwrap();
        std::fs::write(
            dir.join("ui/hud.hks"),
            r#"global fn view() -> UiNode { box { text(host.badge()) } }"#,
        )
        .unwrap();

        assert!(
            crate::compile_project_bytecode_bundle(&dir).is_err(),
            "compiling bundle without custom modules must fail"
        );
        let bytes = crate::compile_project_bytecode_bundle_with_modules(&dir, &modules)
            .expect("compiling bundle with custom modules succeeds");
        assert!(!bytes.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
