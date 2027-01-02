use crate::glossary::{TermCatalog};
use crate::script::navigation::{NavigationRequest};
use crate::script::ui::UiContext;
use crate::script::ui_vm::{UiVmContext, UiVmError};
use crate::script::ui_vm::evaluation::{stored_to_hks};
use crate::script::ui_vm::registration::{ui_registry};
use crate::ui::{UiCallback, UiEffect};
use hiraku_script::{LinkedVm, LinkedVmEvent, StatementValue, Value};
use hiraku_script::native::{NativeError, NativeRegistry};
use std::collections::{BTreeMap};

static REGISTRY: std::sync::LazyLock<NativeRegistry<UiVmContext>> =
    std::sync::LazyLock::new(|| ui_registry(&UiContext::default()));

type Output = (Vec<UiEffect>, BTreeMap<String, Value>);

pub(crate) enum UiCallbackProgress {
    Ready(Output),
    Io(Box<UiCallbackContinuation>),
}

#[derive(Clone, Copy)]
enum RunMode {
    Main,
    Worker,
    #[cfg(test)]
    Fixture,
}

enum RunProgress {
    Ready(Output),
    Io,
}

pub(crate) struct UiCallbackContinuation {
    vm: LinkedVm,
    context: UiVmContext,
    custom_registry: Option<std::sync::Arc<NativeRegistry<UiVmContext>>>,
    effects: Vec<UiEffect>,
    committed_effect: u64,
    budget: u32,
    pending_call: Option<hiraku_script::BuiltinCall>,
    export_vm_globals: bool,
    initial_initialized_count: usize,
    goto: hiraku_script::BuiltinId,
    open: hiraku_script::BuiltinId,
}

pub(crate) fn start_ui_callback_with_args(
    callback: &UiCallback,
    globals: &BTreeMap<String, Value>,
    models: &crate::ui::UiModels,
    arguments: Vec<Value>,
) -> Result<UiCallbackProgress, UiVmError> {
    let mut continuation = UiCallbackContinuation::new(callback, globals, models, arguments)?;
    match continuation.run(RunMode::Main)? {
        RunProgress::Ready(output) => Ok(UiCallbackProgress::Ready(output)),
        RunProgress::Io => Ok(UiCallbackProgress::Io(Box::new(continuation))),
    }
}

#[cfg(test)]
pub(crate) fn evaluate_ui_callback_with_args(
    callback: &UiCallback,
    globals: &BTreeMap<String, Value>,
    models: &crate::ui::UiModels,
    arguments: Vec<Value>,
) -> Result<Output, UiVmError> {
    match UiCallbackContinuation::new(callback, globals, models, arguments)?
        .run(RunMode::Fixture)?
    {
        RunProgress::Ready(output) => Ok(output),
        RunProgress::Io => unreachable!("offline fixture executes native queries directly"),
    }
}

impl UiCallbackContinuation {
    fn new(
        callback: &UiCallback,
        globals: &BTreeMap<String, Value>,
        models: &crate::ui::UiModels,
        arguments: Vec<Value>,
    ) -> Result<Self, UiVmError> {
        let mut current_globals = callback.globals.as_ref().clone();
        for name in callback.required_globals.iter() {
            if let Some(value) = globals.get(name) {
                current_globals.insert(name.clone(), value.clone());
            }
            if let Some(value) = models.get(name) {
                current_globals.insert(name.clone(), stored_to_hks(value));
            }
        }
        let mut values = UiContext::default();
        values.update_services(models);
        let mut context = UiVmContext::new(values, TermCatalog::default());
        context.modifiers = callback.modifiers;
        context.dispatch_time = callback.dispatch_time;
        context.manifest = Some(callback.program.native_manifest.clone());
        context.program = Some(callback.program.clone());
        context.in_callback = true;
        context.modal_instance_id = callback.modal_instance_id;
        context.modal_close_consumed = false;
        context.role_codec = callback.role_codec;
        context.navigation_origin = callback.origin.clone();
        for (name, value) in globals {
            if name.starts_with("__ui_state.") {
                context.local_globals.insert(name.clone(), value.clone());
            }
        }
        let mut vm =
            LinkedVm::from_callable(callback.program.clone(), &callback.callable, arguments)
                .map_err(|error| UiVmError::Runtime(error.to_string()))?;
        if !current_globals.is_empty() {
            vm.set_current_globals(&current_globals)
                .map_err(|error| UiVmError::Runtime(error.to_string()))?;
            let read_only: std::collections::BTreeSet<String> = current_globals
                .keys()
                .filter(|name| !callback.owned_globals.contains(*name))
                .cloned()
                .collect();
            if !read_only.is_empty() {
                vm.set_read_only_globals(read_only);
            }
        }
        if !callback.initialized_modules.is_empty() {
            vm.set_initialized_modules(callback.initialized_modules.clone());
        }
        let custom_registry = models.custom_modules.ui_registry();
        let committed_effect = context.next_effect;
        Ok(Self {
            vm,
            context,
            custom_registry,
            effects: Vec::new(),
            committed_effect,
            budget: 100_000,
            pending_call: None,
            export_vm_globals: !callback.owned_globals.is_empty(),
            initial_initialized_count: callback.initialized_modules.len(),
            goto: hiraku_script::native::stable_builtin_id("story.goto"),
            open: hiraku_script::native::stable_builtin_id("ui.open"),
        })
    }

    pub(crate) async fn finish(mut self: Box<Self>) -> Result<Output, UiVmError> {
        loop {
            #[cfg(target_arch = "wasm32")]
            if let Some(call) = &self.pending_call {
                crate::storage::ui_queries::warm_native_query(call)
                    .await
                    .map_err(UiVmError::Runtime)?;
            }
            match self.run(RunMode::Worker)? {
                RunProgress::Ready(output) => return Ok(output),
                RunProgress::Io => {}
            }
        }
    }

    fn run(&mut self, mode: RunMode) -> Result<RunProgress, UiVmError> {
        loop {
            let event = if let Some(call) = self.pending_call.take() {
                Some(LinkedVmEvent::Call(call))
            } else {
                self.vm
                    .step_with_budget(&mut self.budget)
                    .map_err(|error| UiVmError::Runtime(error.to_string()))?
            };
            match event {
                Some(LinkedVmEvent::BudgetExhausted) => {
                    return Err(UiVmError::Runtime(
                        "UI invocation exceeded its instruction budget".into(),
                    ));
                }
                Some(LinkedVmEvent::Call(call)) => {
                    let registry = self.custom_registry.as_deref().unwrap_or(&*REGISTRY);
                    let name = registry.name(call.builtin);
                    if call.builtin == self.open
                        && matches!(
                            call.arguments.first().map(|argument| &argument.value),
                            Some(Value::String(_))
                        )
                    {
                        self.context.ui_call_origin = self.vm.source_path().map(str::to_owned);
                    }
                    if matches!(
                        name,
                        Some(
                            "ui.open"
                                | "ui.openRole"
                                | "ui.close"
                                | "ui.complete"
                                | "__uiCloseRaw"
                                | "profile.read_raw"
                                | "profile.write_any"
                        )
                    ) && &self.context.symbols != self.vm.symbols()
                    {
                        self.context.symbols = self.vm.symbols().clone();
                    }
                    let probe = (matches!(mode, RunMode::Main)
                        && name.is_some_and(|name| {
                            name.starts_with("profile.")
                                || matches!(
                                    name,
                                    "storage.exists" | "storage.thumbnail" | "storage.problem" | "storage.details"
                                )
                        }))
                        || (cfg!(target_arch = "wasm32")
                            && matches!(mode, RunMode::Worker)
                            && matches!(name, Some("storage.exists" | "storage.thumbnail" | "storage.problem" | "storage.details")));
                    if probe {
                        if registry.effect(call.builtin) != Some(hiraku_script::NativeEffect::Query)
                        {
                            self.pending_call = Some(call);
                            return Ok(RunProgress::Io);
                        }
                        self.context.read_mode = crate::storage::ui_queries::ReadMode::Cached;
                        let result = registry.call(&mut self.context, &call);
                        self.context.read_mode = crate::storage::ui_queries::ReadMode::Blocking;
                        match result {
                            Err(NativeError::WouldBlock) => {
                                self.pending_call = Some(call);
                                return Ok(RunProgress::Io);
                            }
                            result => {
                                self.vm
                                    .resume(
                                        result.map_err(|error| {
                                            UiVmError::Runtime(error.to_string())
                                        })?,
                                    )
                                    .map_err(|error| UiVmError::Runtime(error.to_string()))?;
                                continue;
                            }
                        }
                    }
                    if call.builtin == self.goto {
                        let request = NavigationRequest::from_goto_call(&call)
                            .map_err(|error| UiVmError::Runtime(error.to_string()))?
                            .with_origin(self.context.navigation_origin.clone());
                        self.effects.push(UiEffect::Navigate(request));
                        return self.complete();
                    }
                    let value = registry
                        .call(&mut self.context, &call)
                        .map_err(|error| UiVmError::Runtime(error.to_string()))?;
                    self.vm
                        .resume(value)
                        .map_err(|error| UiVmError::Runtime(error.to_string()))?;
                }
                Some(LinkedVmEvent::Statement(
                    StatementValue::Value(_) | StatementValue::Commit,
                )) => {
                    self.commit_effects();
                }
                Some(LinkedVmEvent::Statement(
                    StatementValue::String(_) | StatementValue::TextTemplate(_),
                )) => {
                    return Err(UiVmError::Invalid(
                        "bare strings are not valid onClick effects".into(),
                    ));
                }
                Some(LinkedVmEvent::Completed(_)) => {
                    self.commit_effects();
                    return self.complete();
                }
                None => {
                    return Err(UiVmError::Runtime(
                        "onClick handler stopped without completing".into(),
                    ));
                }
            }
        }
    }

    fn commit_effects(&mut self) {
        self.effects.extend(
            self.context
                .effects
                .range((self.committed_effect + 1)..)
                .map(|(_, effect)| effect.clone()),
        );
        self.committed_effect = self.context.next_effect;
    }

    fn complete(&mut self) -> Result<RunProgress, UiVmError> {
        let mut globals = if self.export_vm_globals
            || self.vm.initialized_modules().len() != self.initial_initialized_count
        {
            self.vm
                .current_globals()
                .map_err(|error| UiVmError::Runtime(error.to_string()))?
        } else {
            BTreeMap::new()
        };
        for (key, value) in &self.context.local_globals {
            if key.starts_with("__ui_state.") {
                globals.insert(key.clone(), value.clone());
            }
        }
        Ok(RunProgress::Ready((
            std::mem::take(&mut self.effects),
            globals,
        )))
    }
}

