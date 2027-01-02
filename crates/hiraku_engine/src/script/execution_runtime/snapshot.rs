//! Shared-heap execution checkpoint validation and restoration.

use hiraku_script::{GlobalFrame, Vm, VmError, VmStatus};

use crate::script::execution_runtime::{
    ExecutionMode, ExecutionRuntime, ExecutionRuntimeError, ExecutionRuntimeSnapshot,
    ExecutionSnapshot, ExecutionState, ExecutionUsage,
};

impl ExecutionRuntimeSnapshot {
    pub(crate) fn matches_program(&self, program: &hiraku_script::LinkedProgram, entry: hiraku_script::ModuleId) -> bool {
        let matches = |module: &hiraku_script::LinkedModule, saved: &hiraku_script::ProgramFingerprint| {
            saved.0.split_once(':') == Some((module.fingerprint.0.as_str(), module.execution_fingerprint.0.as_str()))
        };
        self.modules.len() == program.modules.len()
            && program.modules.get(entry.0 as usize).is_some_and(|module| matches(module, &self.program))
            && program.modules.iter().zip(&self.modules).all(|(module, saved)| matches(module, saved))
    }
}

impl ExecutionRuntime {
    #[cfg(test)]
    pub(crate) fn restore(
        code: impl Into<crate::script::story::StoryProgram>,
        snapshot: ExecutionRuntimeSnapshot,
    ) -> Result<Self, ExecutionRuntimeError> {
        Self::restore_with_modules(
            code,
            snapshot,
            &crate::script::custom_modules::CustomNativeModules::default(),
        )
    }

    pub(crate) fn restore_with_modules(
        code: impl Into<crate::script::story::StoryProgram>,
        snapshot: ExecutionRuntimeSnapshot,
        modules: &crate::script::custom_modules::CustomNativeModules,
    ) -> Result<Self, ExecutionRuntimeError> {
        snapshot.admit_resources()?;
        let (program, entry) = if modules.has_story_functions() {
            let manifest = crate::script::capabilities::story_manifest_with_modules(modules);
            code.into().link_with_manifest(&manifest)?
        } else {
            code.into().link()?
        };
        let linked = program.modules[entry.0 as usize].clone();
        if !snapshot.matches_program(&program, entry) {
            return Err(VmError::ProgramFingerprintMismatch.into());
        }
        if snapshot.next_execution == 0
            || snapshot
                .executions
                .keys()
                .any(|id| id.0 >= snapshot.next_execution)
        {
            return Err(VmError::InvalidSnapshot(
                "execution IDs exceed the allocation boundary".into(),
            )
            .into());
        }
        for (id, state) in &snapshot.executions {
            if id.is_main() != (state.mode == ExecutionMode::Main) {
                return Err(VmError::InvalidSnapshot(
                    "execution mode does not match its identity".into(),
                )
                .into());
            }
            if state
                .scope_returns
                .iter()
                .any(|(&depth, &scope)| depth == 0 || depth > state.callers.len() || scope == 0)
                || state.scoped_native.is_some_and(|scope| scope == 0)
                || state
                    .scope_exit
                    .as_ref()
                    .is_some_and(|(scope, _)| *scope == 0)
                || (state.scoped_native.is_some() && state.scope_exit.is_some())
                || ((state.scoped_native.is_some() || state.scope_exit.is_some())
                    && !matches!(state.vm.status, VmStatus::WaitingForHost))
            {
                return Err(VmError::InvalidSnapshot("invalid scoped continuation".into()).into());
            }
            if state.callers.iter().any(|(_, caller)| {
                    !matches!(caller.status, VmStatus::WaitingForHost | VmStatus::Ready)
                })
            {
                return Err(VmError::InvalidSnapshot(
                    "saved callers must be bounded and suspended awaiting a callee".into(),
                )
                .into());
            }
        }
        let globals =
            GlobalFrame::restore(program.globals.clone(), snapshot.globals, &snapshot.objects)?;
        if program.modules.iter().filter_map(|module| module.name.as_ref()).any(|name| snapshot.dormant_modules.contains(name)) {
            return Err(VmError::InvalidSnapshot("a linked module cannot be dormant".into()).into());
        }
        let mut initializing = std::collections::BTreeSet::new();
        for state in snapshot.executions.values() {
            if state.initialization_complete {
                let root = state
                    .callers
                    .first()
                    .map_or(state.module, |(module, _)| *module);
                let target = program
                    .modules
                    .get(root.0 as usize)
                    .ok_or(VmError::ProgramFingerprintMismatch)?;
                if state.initializer.is_some()
                    || target.initialization_order.iter().any(|id| {
                        *id != root
                            && program
                                .modules
                                .get(id.0 as usize)
                                .and_then(|module| module.name.as_deref())
                                .is_none_or(|name| !globals.initialized_modules().contains(name))
                    })
                {
                    return Err(VmError::InvalidSnapshot(
                        "incomplete library initialization".into(),
                    )
                    .into());
                }
            }
            if let Some((module, continuation, depth, saved)) = &state.initializer {
                let library = program
                    .modules
                    .get(module.0 as usize)
                    .and_then(|module| module.name.as_deref())
                    .ok_or_else(|| {
                        VmError::InvalidSnapshot("invalid library initializer".into())
                    })?;
                let target = program
                    .modules
                    .get(continuation.0 as usize)
                    .ok_or(VmError::ProgramFingerprintMismatch)?;
                if !target.initialization_order.contains(module)
                    || globals.initialized_modules().contains(library)
                    || !initializing.insert(*module)
                    || saved.status != VmStatus::Ready
                    || *depth > state.callers.len()
                    || state
                        .callers
                        .get(*depth)
                        .map_or(state.module, |(module, _)| *module)
                        != *module
                {
                    return Err(VmError::InvalidSnapshot(
                        "invalid pending library initialization".into(),
                    )
                    .into());
                }
            }
        }
        globals.validate_initialized_modules(&program)?;
        let executions = snapshot
            .executions
            .into_iter()
            .map(|(id, state)| {
                let scope_exit_bytes = state.scope_exit.as_ref().map(|(_, value)| value.admitted_bytes()).transpose()?.unwrap_or(0);
                let code = program
                    .modules
                    .get(state.module.0 as usize)
                    .ok_or(VmError::ProgramFingerprintMismatch)?
                    .execution_bytecode()
                    .clone();
                let callers = state
                    .callers
                    .into_iter()
                    .map(|(module, saved)| {
                        let code = program
                            .modules
                            .get(module.0 as usize)
                            .ok_or(VmError::ProgramFingerprintMismatch)?
                            .execution_bytecode()
                            .clone();
                        Ok((
                            module,
                            Vm::restore_with_shared_state(
                                code,
                                saved,
                                &snapshot.objects,
                                &globals,
                            )?,
                        ))
                    })
                    .collect::<Result<Vec<_>, VmError>>()?;
                let initializer = state
                    .initializer
                    .map(|(module, continuation, depth, saved)| {
                        let code = program
                            .modules
                            .get(continuation.0 as usize)
                            .ok_or(VmError::ProgramFingerprintMismatch)?
                            .execution_bytecode()
                            .clone();
                        Ok::<_, VmError>((
                            module,
                            continuation,
                            depth,
                            Vm::restore_with_shared_state(
                                code,
                                saved,
                                &snapshot.objects,
                                &globals,
                            )?,
                        ))
                    })
                    .transpose()?;
                Vm::restore_with_shared_state(code, state.vm, &snapshot.objects, &globals).map(
                    |vm| {
                        (
                            id,
                            ExecutionState {
                                vm,
                                module: state.module,
                                callers,
                                initializer,
                                initialization_complete: state.initialization_complete,
                                mode: state.mode,
                                paused: state.paused,
                                story_origin: state.story_origin,
                                scope_returns: state.scope_returns,
                                scoped_native: state.scoped_native,
                                scope_exit: state.scope_exit,
                                scope_exit_bytes,
                            },
                        )
                    },
                )
            })
            .collect::<Result<std::collections::BTreeMap<_, _>, _>>()?;
        let usage = executions.values().fold(ExecutionUsage::default(), |usage, state| usage.add(state.private_usage()));
        usage.validate(ExecutionUsage::shared(&snapshot.objects, &globals))?;
        Ok(Self {
            linked,
            text_records: Vec::new(),
            program,
            entry,
            executions,
            next_execution: snapshot.next_execution,
            objects: snapshot.objects,
            globals,
            dormant_modules: snapshot.dormant_modules,
            usage,
        })
    }

    pub(crate) fn snapshot(&self) -> ExecutionRuntimeSnapshot {
        ExecutionRuntimeSnapshot {
            objects: self.objects.clone(),
            program: self.linked.snapshot_fingerprint(),
            modules: self
                .program
                .modules
                .iter()
                .map(|module| module.snapshot_fingerprint())
                .collect(),
            globals: self.globals.snapshot(),
            dormant_modules: self.dormant_modules.clone(),
            next_execution: self.next_execution,
            executions: self
                .executions
                .iter()
                .map(|(id, state)| {
                    (
                        *id,
                        ExecutionSnapshot {
                            vm: state.vm.snapshot(),
                            module: state.module,
                            callers: state
                                .callers
                                .iter()
                                .map(|(module, vm)| (*module, vm.snapshot()))
                                .collect(),
                            initializer: state.initializer.as_ref().map(
                                |(module, continuation, depth, vm)| {
                                    (*module, *continuation, *depth, vm.snapshot())
                                },
                            ),
                            initialization_complete: state.initialization_complete,
                            mode: state.mode,
                            paused: state.paused,
                            story_origin: state.story_origin.clone(),
                            scope_returns: state.scope_returns.clone(),
                            scoped_native: state.scoped_native,
                            scope_exit: state.scope_exit.clone(),
                        },
                    )
                })
                .collect(),
        }
    }
}
