//! Atomic policy writes and lexical scopes interpreted by the execution host.
use std::sync::Arc;
use hiraku_script::{BuiltinCall, FunctionSignature, ScriptType, Value};
use hiraku_script::native::{FromHksValue, HksScriptType, NativeError, NativeRegistry};
use crate::input::policy::InputPatch;
use super::{StoryHostContext, StoryControl, StoryEffect, StoryNativeHost};
use crate::script::capabilities::ui_roles::UiRole;
use crate::script::{execution_runtime::ExecutionId, scopes::Changes};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ScopeEntry {
    Input(InputPatch),
    ClickSkip,
    Role { role: UiRole, component: Arc<String> },
}

fn body(value: &Value) -> Result<Value, NativeError> {
    if super::is_callable(value) { Ok(value.clone()) }
    else { Err(NativeError::TypeMismatch("scope body must be a zero-argument callable")) }
}

pub(crate) fn input_scope(call: &BuiltinCall) -> Result<StoryControl, NativeError> {
    let [mode, action] = call.arguments.as_slice() else {
        return Err(NativeError::message("story.withInput requires one input record and a body"));
    };
    Ok(StoryControl::EnterScope { scope: ScopeEntry::Input(InputPatch::from_hks_value(&mode.value)?),
        body: body(&action.value)? })
}

pub(crate) fn click_skip_scope(call: &BuiltinCall) -> Result<StoryControl, NativeError> {
    let [action] = call.arguments.as_slice() else {
        return Err(NativeError::message("story.withClickSkip requires a body"));
    };
    Ok(StoryControl::EnterScope { scope: ScopeEntry::ClickSkip, body: body(&action.value)? })
}

pub(crate) fn role_scope(context: &StoryHostContext, call: &BuiltinCall) -> Result<StoryControl, NativeError> {
    let [role, component, action] = call.arguments.as_slice() else {
        return Err(NativeError::message("ui.withRole requires a role, component function, and body"));
    };
    let role = context.role_codec.ok_or(NativeError::TypeMismatch("UiRole"))?.decode(&role.value)?;
    let component = context.ui_component(&component.value)?;
    Ok(StoryControl::EnterScope {
        scope: ScopeEntry::Role { role, component },
        body: body(&action.value)?,
    })
}

#[hiraku_script::hks_module("story", effect = effect)]
mod input_api {
    use crate::script::capabilities::scoped_api::{BuiltinCall, InputPatch, NativeError, StoryHostContext, Value};

    #[hks(name = "input", label = "Set Input Policy", category = "Input")]
    fn input(context: &mut StoryHostContext, #[hks(label = "Patch")] patch: InputPatch) -> Result<(), NativeError> {
        let changes = context.scopes.set_input(context.execution, &patch);
        context.apply_scope_changes(changes);
        Ok(())
    }

    #[hks(name = "withInput", raw, effect = control, label = "With Input", role = "trailingBody", params("patch", "body"))]
    fn with_input(_context: &mut StoryHostContext, _call: &BuiltinCall) -> Result<Value, NativeError> {
        Err(NativeError::message("story.withInput requires a story execution host"))
    }

    #[hks(name = "withClickSkip", raw, effect = control, label = "With Click Skip", role = "trailingBody", params("body"))]
    fn with_click_skip(_context: &mut StoryHostContext, _call: &BuiltinCall) -> Result<Value, NativeError> {
        Err(NativeError::message("story.withClickSkip requires a story execution host"))
    }
}

#[hiraku_script::hks_module("ui", effect = effect)]
mod role_api {
    use crate::script::capabilities::scoped_api::{BuiltinCall, NativeError, StoryHostContext, Value};

    #[hks(name = "set", raw, label = "Set UI Role", params("role", "component"))]
    fn set(context: &mut StoryHostContext, call: &BuiltinCall) -> Result<Value, NativeError> {
        let [role, component] = call.arguments.as_slice() else {
            return Err(NativeError::message("ui.set requires one role and component function"));
        };
        let role = context.role_codec.ok_or(NativeError::TypeMismatch("UiRole"))?.decode(&role.value)?;
        let component = context.ui_component(&component.value)?;
        let changes = context.scopes.set_role(context.execution, role, component);
        context.apply_scope_changes(changes);
        Ok(Value::Unit)
    }

    #[hks(name = "withRole", raw, effect = control, label = "With UI Role", role = "trailingBody", params("role", "component", "body"))]
    fn with_role(_context: &mut StoryHostContext, _call: &BuiltinCall) -> Result<Value, NativeError> {
        Err(NativeError::message("ui.withRole requires a story execution host"))
    }
}

impl StoryHostContext {
    fn apply_scope_changes(&mut self, changes: Changes) {
        if let Some(input) = changes.input { self.push_effect(StoryEffect::InputMode(input)); }
        if let Some(update) = changes.role {
            self.push_effect(StoryEffect::SetUiRole { role: update.role, component: update.component });
        }
    }

    pub(crate) fn ui_component(&self, value: &Value) -> Result<Arc<String>, NativeError> {
        match value {
            Value::Function { .. } => {
                crate::script::ui_contracts::resolve_ui_function_ref(self.program.as_ref(), value)
                    .map(Arc::new)
            }
            value => {
                let role = self
                    .role_codec
                    .ok_or(NativeError::TypeMismatch("UiRole"))?
                    .decode(value)?;
                self.scopes
                    .role(role)
                    .cloned()
                    .ok_or_else(|| {
                        NativeError::message(format!("UI role `{}` has no binding", role.as_key()))
                    })
            }
        }
    }
}

impl StoryNativeHost {
    pub(in crate::script) fn reserve_scope(&mut self) -> Result<u64, NativeError> {
        self.context.scopes.reserve().map_err(NativeError::message)
    }

    pub(in crate::script) fn enter_scope(&mut self, token: u64, owner: ExecutionId, entry: ScopeEntry) {
        let changes = match entry {
            ScopeEntry::Input(patch) => self.context.scopes.push_input(token, owner, patch),
            ScopeEntry::ClickSkip => self.context.scopes.push_click_skip(token, owner, self.context.next_operation.saturating_add(1)),
            ScopeEntry::Role { role, component } => self.context.scopes.push_role(token, owner, role, component),
        };
        self.context.apply_scope_changes(changes);
    }

    pub(in crate::script) fn leave_scope(&mut self, token: u64) -> Result<(), NativeError> {
        let changes = self.context.scopes.leave(token).map_err(NativeError::message)?;
        self.context.apply_scope_changes(changes);
        Ok(())
    }

    pub(in crate::script) fn cancel_scopes(&mut self, owner: Option<ExecutionId>) {
        let mut scopes = std::mem::take(&mut self.context.scopes);
        scopes.cancel(owner, |changes| self.context.apply_scope_changes(changes));
        self.context.scopes = scopes;
    }

    pub(in crate::script) fn validate_scopes(&mut self, tokens: impl Iterator<Item = (ExecutionId, u64)>) -> Result<(), &'static str> {
        self.context.scopes.validate(tokens)
    }

    pub(in crate::script) fn synchronize_input(&mut self, input: &crate::input::policy::InputMode) {
        if self.context.input_initialized {
            self.context.scopes.observe_input(input);
        } else {
            self.context.scopes.initialize_input(input.clone());
            self.context.input_initialized = true;
        }
    }

    pub(in crate::script) fn initialize_input(&mut self, input: &crate::input::policy::InputMode) {
        self.context.scopes.initialize_input(input.clone());
        self.context.input_initialized = true;
        // A committed scene reset supersedes old scope projections, not role
        // restoration. They must not overwrite the new scene's complete mode.
        self.context.commands.retain(|submission| !matches!(submission,
            super::NativeSubmission::Effect(StoryEffect::InputMode(_))));
    }

    pub(in crate::script) fn acknowledge_input(&mut self, input: &crate::input::policy::InputMode) {
        self.context.scopes.acknowledge_input(input);
        self.context.input_initialized = true;
    }

    pub(in crate::script) fn synchronize_ui_roles(&mut self, registry: &std::collections::BTreeMap<String, String>) {
        if !self.context.roles_initialized {
            self.context.scopes.initialize_roles(registry);
            self.context.roles_initialized = true;
        }
    }
}


pub(crate) fn register(registry: &mut NativeRegistry<StoryHostContext>, ui_node: ScriptType) {
    input_api::register_hks(registry).expect("input policy registers once");
    role_api::register_hks(registry).expect("role controls register once");
    let patch = InputPatch::hks_script_type(registry);
    let role = UiRole::hks_script_type(registry);
    let result = ScriptType::TypeParameter(registry.define_type("__scope_result"));
    let body = ScriptType::Callable {
        receiver: None,
        parameters: Vec::new(),
        result: Box::new(result.clone()),
    };
    let modal_r = ScriptType::TypeParameter(registry.define_type("__role_modal_R"));
    let ui_fn_no_args = ScriptType::Callable {
        receiver: None,
        parameters: Vec::new(),
        result: Box::new(ui_node.clone()),
    };
    let ui_fn_loading = ScriptType::Callable {
        receiver: None,
        parameters: vec![ScriptType::Float],
        result: Box::new(ui_node.clone()),
    };
    let ui_fn_modal = ScriptType::Callable {
        receiver: None,
        parameters: vec![ScriptType::Callable {
            receiver: None,
            parameters: vec![modal_r],
            result: Box::new(ScriptType::Unit),
        }],
        result: Box::new(ui_node.clone()),
    };
    let ui_fn_modal_unit = ScriptType::Callable {
        receiver: None,
        parameters: vec![ScriptType::Callable {
            receiver: None,
            parameters: Vec::new(),
            result: Box::new(ScriptType::Unit),
        }],
        result: Box::new(ui_node),
    };
    for (name, parameters, result) in [
        ("story.withInput", vec![patch, body.clone()], result.clone()),
        ("story.withClickSkip", vec![body.clone()], result.clone()),
        ("ui.set", vec![role.clone(), ui_fn_no_args.clone()], ScriptType::Unit),
        ("ui.withRole", vec![role.clone(), ui_fn_no_args, body.clone()], result.clone()),
    ] {
        registry.set_signature(hiraku_script::native::stable_builtin_id(name), FunctionSignature {
            receiver: None, parameters, variadic: None, result,
            auto_bounds: Vec::new(),
        }).expect("scope native has a registered signature");
    }
    let set_id = hiraku_script::native::stable_builtin_id("ui.set");
    let with_role_id = hiraku_script::native::stable_builtin_id("ui.withRole");
    let with_input_id = hiraku_script::native::stable_builtin_id("story.withInput");
    let with_click_skip_id = hiraku_script::native::stable_builtin_id("story.withClickSkip");
    registry
        .set_authoring_metadata(
            with_input_id,
            hiraku_script::NativeAuthoringMeta::new()
                .with_display_label("With Input")
                .with_category("story")
                .with_role("trailingBody")
                .with_parameters(vec![
                    hiraku_script::NativeParamAuthoringMeta::from_rust_ident("patch")
                        .with_display_label("Patch"),
                    hiraku_script::NativeParamAuthoringMeta::from_rust_ident("body")
                        .with_display_label("Body")
                        .with_role("trailingBody"),
                ]),
        )
        .expect("story.withInput authoring metadata");
    registry
        .set_authoring_metadata(
            with_click_skip_id,
            hiraku_script::NativeAuthoringMeta::new()
                .with_display_label("With Click Skip")
                .with_category("story")
                .with_role("trailingBody")
                .with_parameters(vec![
                    hiraku_script::NativeParamAuthoringMeta::from_rust_ident("body")
                        .with_display_label("Body")
                        .with_role("trailingBody"),
                ]),
        )
        .expect("story.withClickSkip authoring metadata");
    let set_params = || {
        vec![
            hiraku_script::NativeParamAuthoringMeta::from_rust_ident("role")
                .with_display_label("Role"),
            hiraku_script::NativeParamAuthoringMeta::from_rust_ident("component")
                .with_display_label("Component"),
        ]
    };
    let with_role_params = || {
        vec![
            hiraku_script::NativeParamAuthoringMeta::from_rust_ident("role")
                .with_display_label("Role"),
            hiraku_script::NativeParamAuthoringMeta::from_rust_ident("component")
                .with_display_label("Component"),
            hiraku_script::NativeParamAuthoringMeta::from_rust_ident("body")
                .with_display_label("Body")
                .with_role("trailingBody"),
        ]
    };
    registry
        .set_authoring_metadata(
            set_id,
            hiraku_script::NativeAuthoringMeta::new()
                .with_display_label("Set UI Role")
                .with_category("ui")
                .with_parameters(set_params()),
        )
        .expect("ui.set authoring metadata");
    registry
        .set_authoring_metadata(
            with_role_id,
            hiraku_script::NativeAuthoringMeta::new()
                .with_display_label("With UI Role")
                .with_category("ui")
                .with_role("trailingBody")
                .with_parameters(with_role_params()),
        )
        .expect("ui.withRole authoring metadata");
    for comp_ty in [ui_fn_loading, ui_fn_modal, ui_fn_modal_unit] {
        registry
            .add_overload_with_params(
                set_id,
                FunctionSignature {
                    receiver: None,
                    parameters: vec![role.clone(), comp_ty.clone()],
                    variadic: None,
                    result: ScriptType::Unit,
                    auto_bounds: Vec::new(),
                },
                set_params(),
            )
            .expect("ui.set overload");
        registry
            .add_overload_with_params(
                with_role_id,
                FunctionSignature {
                    receiver: None,
                    parameters: vec![role.clone(), comp_ty, body.clone()],
                    variadic: None,
                    result: result.clone(),
                    auto_bounds: Vec::new(),
                },
                with_role_params(),
            )
            .expect("ui.withRole overload");
    }
}
