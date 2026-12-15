//! VM scheduling, library initialization, and event translation.

use hiraku_script::{
    BuiltinCall, LinkedFunction, StatementValue, Value, Vm, VmError, VmEvent,
    VmStatus,
};

use crate::script::execution_runtime::{
    ExecutionEvent, ExecutionId, ExecutionRuntime, ExecutionRuntimeError, ExecutionUsage,
};

impl ExecutionRuntime {
    /// Advances the root execution first, then the first ready child.
    #[cfg(test)]
    pub(crate) fn step(&mut self) -> Result<Option<ExecutionEvent>, ExecutionRuntimeError> {
        self.step_with_budget(&mut 10_000)
    }

    pub(crate) fn step_with_budget(
        &mut self,
        budget: &mut u32,
    ) -> Result<Option<ExecutionEvent>, ExecutionRuntimeError> {
        if self.executions.contains_key(&ExecutionId::MAIN)
            && let Some(event) = self.step_execution(ExecutionId::MAIN, budget)?
        {
            return Ok(Some(event));
        }
        self.step_children_with_budget(budget)
    }

    /// Advances children while the story policy keeps the root host-blocked.
    #[cfg(test)]
    pub(crate) fn step_children(
        &mut self,
    ) -> Result<Option<ExecutionEvent>, ExecutionRuntimeError> {
        self.step_children_with_budget(&mut 10_000)
    }

    pub(crate) fn step_children_with_budget(
        &mut self,
        budget: &mut u32,
    ) -> Result<Option<ExecutionEvent>, ExecutionRuntimeError> {
        let ready = self
            .executions
            .iter()
            .filter(|(id, state)| !id.is_main() && !state.paused)
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for execution in ready {
            if let Some(event) = self.step_execution(execution, budget)? {
                return Ok(Some(event));
            }
        }
        Ok(None)
    }

    pub(crate) fn step_execution(&mut self, execution: ExecutionId, budget: &mut u32) -> Result<Option<ExecutionEvent>, ExecutionRuntimeError> {
        let state = self.executions.get_mut(&execution).ok_or(ExecutionRuntimeError::UnknownExecution(execution))?;
        let mut outer = self.usage.remove(ExecutionUsage::vm(&state.vm))?;
        state.vm.swap_objects(&mut self.objects);
        state.vm.swap_globals(&mut self.globals);
        let result = self.step_execution_inner(execution, budget, &mut outer);
        self.usage = if let Some(state) = self.executions.get_mut(&execution) {
            state.vm.swap_objects(&mut self.objects);
            state.vm.swap_globals(&mut self.globals);
            outer.add(ExecutionUsage::vm(&state.vm))
        } else { outer };
        let mut event = result?;
        if let Some(ExecutionEvent::Call { call, .. }) = &mut event {
            self.objects.export_values(call.receiver.iter_mut()
                .chain(call.arguments.iter_mut().map(|argument| &mut argument.value))
                .filter(|value| !matches!(value, Value::Closure { .. } | Value::Function { .. })))?;
        }
        Ok(event)
    }

    /// Reserve an initializer before executing it. Other executions wait for its
    /// owner, including while that owner is suspended at a native boundary.
    fn prepare_initializer(&mut self, execution: ExecutionId, outer: &mut ExecutionUsage) -> Result<bool, ExecutionRuntimeError> {
        let state = &self.executions[&execution];
        if state.initializer.is_some() || state.paused { return Ok(true); }
        let dependency = self.program.modules[state.module.0 as usize].initialization_order.iter().copied()
            .find(|id| {
                *id != state.module
                    && self.program.modules[id.0 as usize]
                        .name
                        .as_ref()
                        .is_some_and(|name| !self.globals.initialized_modules().contains(name))
            });
        let Some(dependency) = dependency else {
            self.executions.get_mut(&execution).expect("known execution").initialization_complete = true;
            return Ok(true);
        };
        if self.executions.values().any(|state| state.initializer.as_ref().is_some_and(|(module, _, _, _)| *module == dependency)) {
            return Ok(false);
        }
        let vm = Vm::new(self.program.modules[dependency.0 as usize].execution_bytecode().clone())?;
        let next_outer = outer.add(ExecutionUsage::vm(&state.vm));
        next_outer.add(ExecutionUsage::vm(&vm)).validate(ExecutionUsage::shared(&self.objects, &self.globals))?;
        let state = self.executions.get_mut(&execution).expect("known execution");
        let continuation = std::mem::replace(&mut state.vm, vm);
        state.initializer = Some((dependency, state.module, state.callers.len(), continuation));
        state.module = dependency;
        *outer = next_outer;
        Ok(true)
    }

    fn step_execution_inner(
        &mut self,
        execution: ExecutionId,
        budget: &mut u32,
        outer: &mut ExecutionUsage,
    ) -> Result<Option<ExecutionEvent>, ExecutionRuntimeError> {
        loop {
            // The active VM owns the session while stepping. Scheduling works
            // against the canonical idle frame and never exports global maps.
            let state = self
                .executions
                .get_mut(&execution)
                .ok_or(ExecutionRuntimeError::UnknownExecution(execution))?;
            if !state.paused
                && let Some((scope, value)) = state.scope_exit.take()
            {
                *outer = outer.remove(ExecutionUsage::payload(std::mem::take(&mut state.scope_exit_bytes)))?;
                return Ok(Some(ExecutionEvent::ScopeExited {
                    execution,
                    scope,
                    value,
                }));
            }
            if !state.initialization_complete {
                state.vm.swap_objects(&mut self.objects);
                state.vm.swap_globals(&mut self.globals);
                let ready = self.prepare_initializer(execution, outer);
                let state = self
                    .executions
                    .get_mut(&execution)
                    .expect("known execution");
                state.vm.swap_objects(&mut self.objects);
                state.vm.swap_globals(&mut self.globals);
                if !ready? {
                    return Ok(None);
                }
            }
            let event = {
                let state = self
                    .executions
                    .get_mut(&execution)
                    .ok_or(ExecutionRuntimeError::UnknownExecution(execution))?;
                if state.paused {
                    return Ok(None);
                }
                outer.admit_outer(&mut state.vm)?;
                state.vm.set_module(state.module);
                state.vm.step_with_budget(budget).map_err(|mut error| {
                    if let VmError::Panic { frames, .. } = &mut error {
                        for (_, caller) in state.callers.iter().rev() {
                            frames.extend(caller.stack_trace());
                        }
                    }
                    error
                })?
            };
            let Some(event) = event else {
                return Ok(None);
            };

            return match event {
                VmEvent::Invoke {
                    callable,
                    arguments,
                } => {
                    let state = self
                        .executions
                        .get_mut(&execution)
                        .ok_or(ExecutionRuntimeError::UnknownExecution(execution))?;
                    let arguments = arguments
                        .into_iter()
                        .map(|mut argument| {
                            argument.value = hiraku_script::linked_vm::bind_value_module(
                                argument.value,
                                state.module,
                            );
                            argument
                        })
                        .collect();
                    state.vm.swap_objects(&mut self.objects);
                    state.vm.swap_globals(&mut self.globals);
                    let prepared = hiraku_script::linked_vm::prepare_invocation(
                        &self.program,
                        callable,
                        arguments,
                        &mut self.objects,
                    );
                    state.vm.swap_objects(&mut self.objects);
                    state.vm.swap_globals(&mut self.globals);
                    match prepared? {
                        hiraku_script::linked_vm::PreparedInvocation::Script {
                            module,
                            vm: mut callee,
                        } => {
                            outer.add(ExecutionUsage::vm(&state.vm)).add(ExecutionUsage::vm(&callee)).validate(ExecutionUsage::default())?;
                            state.vm.swap_objects(&mut self.objects);
                            state.vm.swap_globals(&mut self.globals);
                            *outer = outer.add(ExecutionUsage::vm(&state.vm));
                            callee.swap_objects(&mut self.objects);
                            callee.swap_globals(&mut self.globals);
                            let caller = std::mem::replace(&mut state.vm, callee);
                            state.callers.push((state.module, caller));
                            state.module = module;
                            continue;
                        }
                        hiraku_script::linked_vm::PreparedInvocation::Native(mut call) => {
                            evaluate_call_templates(&mut call, |text| {
                                crate::script::text::evaluate_recorded(text, &mut self.text_records)
                            })?;
                            Ok(Some(ExecutionEvent::Call { execution, call }))
                        }
                    }
                }
                VmEvent::BudgetExhausted => Ok(None),
                VmEvent::Call(mut call) => {
                    let state = self
                        .executions
                        .get_mut(&execution)
                        .ok_or(ExecutionRuntimeError::UnknownExecution(execution))?;
                    let module = &self.program.modules[state.module.0 as usize];
                    let target = module
                        .resolve_execution(call.function)
                        .ok_or(ExecutionRuntimeError::UnlinkedCall(call.function))?;
                    let bind =
                        |value| hiraku_script::linked_vm::bind_value_module(value, state.module);
                    let mut call = match target {
                        LinkedFunction::Native(builtin) => BuiltinCall {
                            builtin,
                            receiver: call.receiver.map(bind),
                            arguments: call
                                .arguments
                                .into_iter()
                                .map(|mut arg| {
                                    arg.value = bind(arg.value);
                                    arg
                                })
                                .collect(),
                        },
                        LinkedFunction::Script { module, function } => {
                            if call.receiver.is_some() {
                                return Err(VmError::TypeMismatch(
                                    "external script function cannot have a native receiver",
                                )
                                .into());
                            }
                            let code = self.program.modules[module.0 as usize]
                                .execution_bytecode()
                                .clone();
                            call.resolve_literal_arguments(
                                &code.functions()[function as usize].signature,
                            );
                            let mut callee = Vm::from_function(
                                code.clone(),
                                function,
                                call.arguments
                                    .into_iter()
                                    .map(|arg| bind(arg.value))
                                    .collect(),
                            )?;
                            callee.set_type_bindings(call.type_bindings)?;
                            // The current VM owns the shared heap during this step.
                            outer.add(ExecutionUsage::vm(&state.vm)).add(ExecutionUsage::vm(&callee)).validate(ExecutionUsage::default())?;
                            state.vm.swap_objects(&mut self.objects);
                            state.vm.swap_globals(&mut self.globals);
                            *outer = outer.add(ExecutionUsage::vm(&state.vm));
                            callee.swap_objects(&mut self.objects);
                            callee.swap_globals(&mut self.globals);
                            let caller = std::mem::replace(&mut state.vm, callee);
                            state.callers.push((state.module, caller));
                            state.module = module;
                            continue;
                        }
                    };
                    if !self.executions.contains_key(&execution) {
                        return Err(ExecutionRuntimeError::UnknownExecution(execution));
                    }
                    evaluate_call_templates(&mut call, |text| {
                        crate::script::text::evaluate_recorded(text, &mut self.text_records)
                    })?;
                    Ok(Some(ExecutionEvent::Call { execution, call }))
                }
                VmEvent::Statement(value) => {
                    let value = {
                        if !self.executions.contains_key(&execution) {
                            return Err(ExecutionRuntimeError::UnknownExecution(execution));
                        }
                        evaluate_statement_template(value, &mut self.text_records)?
                    };
                    Ok(Some(ExecutionEvent::Statement { execution, value }))
                }
                VmEvent::Completed(value) => {
                    let state = self
                        .executions
                        .get_mut(&execution)
                        .ok_or(ExecutionRuntimeError::UnknownExecution(execution))?;
                    if state
                        .initializer
                        .as_ref()
                        .is_some_and(|(_, _, depth, _)| *depth == state.callers.len())
                    {
                        let (initialized, module, _, mut continuation) =
                            state.initializer.take().expect("matching initializer");
                        *outer = outer.remove(ExecutionUsage::vm(&continuation))?;
                        state.vm.swap_objects(&mut self.objects);
                        state.vm.swap_globals(&mut self.globals);
                        self.globals.mark_module_initialized(
                            self.program.modules[initialized.0 as usize]
                                .name
                                .as_deref()
                                .expect("initializer is a library"),
                        );
                        continuation.swap_objects(&mut self.objects);
                        continuation.swap_globals(&mut self.globals);
                        state.vm = continuation;
                        state.module = module;
                        continue;
                    }
                    if let Some((module, mut caller)) = state.callers.pop() {
                        *outer = outer.remove(ExecutionUsage::vm(&caller))?;
                        let scope = state.scope_returns.remove(&(state.callers.len() + 1));
                        let value =
                            hiraku_script::linked_vm::bind_value_module(value, state.module);
                        state.vm.swap_objects(&mut self.objects);
                        state.vm.swap_globals(&mut self.globals);
                        caller.swap_objects(&mut self.objects);
                        caller.swap_globals(&mut self.globals);
                        state.vm = caller;
                        state.module = module;
                        if let Some(scope) = scope {
                            return Ok(Some(ExecutionEvent::ScopeExited {
                                execution,
                                scope,
                                value,
                            }));
                        }
                        if matches!(state.vm.status(), VmStatus::WaitingForHost) {
                            outer.admit_outer(&mut state.vm)?;
                            state.vm.resume(value)?;
                        }
                        continue;
                    }
                    let mut state = self
                        .executions
                        .remove(&execution)
                        .ok_or(ExecutionRuntimeError::UnknownExecution(execution))?;
                    state.vm.swap_objects(&mut self.objects);
                    state.vm.swap_globals(&mut self.globals);
                    Ok(Some(ExecutionEvent::Completed { execution, value }))
                }
            };
        }
    }
}

fn evaluate_statement_template(
    value: StatementValue,
    records: &mut Vec<crate::script::text::RecordedText>,
) -> Result<StatementValue, hiraku_text::TextError> {
    match value {
        StatementValue::TextTemplate(text) => Ok(StatementValue::String(
            crate::script::text::evaluate_recorded(&text, records)?,
        )),
        StatementValue::Value(_) => Ok(StatementValue::Commit),
        value => Ok(value),
    }
}

fn evaluate_call_templates(
    call: &mut BuiltinCall,
    mut evaluate: impl FnMut(&hiraku_script::runtime::TemplateValue) -> Result<String, hiraku_text::TextError>,
) -> Result<(), hiraku_text::TextError> {
    if let Some(Value::TextTemplate(text)) = &mut call.receiver {
        *text = evaluate(text)?.into();
    }
    for argument in &mut call.arguments {
        if let Value::TextTemplate(text) = &mut argument.value {
            *text = evaluate(text)?.into();
        }
    }
    Ok(())
}
