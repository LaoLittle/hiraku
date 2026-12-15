use super::{LinkedVm, LinkedVmError};
use crate::{Bytecode, LinkedFunction, ModuleId, Value, VmError, limits::{MAX_CALL_FRAMES, MAX_GRAPH_VALUES}};

impl LinkedVm {
    pub(super) fn frame_usage(&self) -> (usize, usize, usize) {
        self.frames.iter().fold((0usize, self.globals.slots.len(), self.objects.value_bytes().saturating_add(self.globals.value_bytes())), |(depth, slots, bytes), (_, vm)| {
            (depth.saturating_add(vm.frame_depth()), slots.saturating_add(vm.frame_slots()), bytes.saturating_add(vm.value_bytes()))
        })
    }

    pub(super) fn admit_entry(&self, registers: u16, locals: u32, incoming_bytes: usize) -> Result<(), LinkedVmError> {
        let (depth, slots, bytes) = self.frame_usage();
        if depth >= MAX_CALL_FRAMES
            || slots.saturating_add(registers as usize).saturating_add(locals as usize) > MAX_GRAPH_VALUES
            || bytes.saturating_add(incoming_bytes) > crate::limits::MAX_VALUE_BYTES
        {
            return Err(VmError::ResourceLimit("execution frame budget exhausted").into());
        }
        Ok(())
    }


    pub(super) fn admit_call_entry(&mut self, registers: u16, locals: u32, incoming_bytes: usize) -> Result<(), LinkedVmError> {
        let result = self.admit_entry(registers, locals, incoming_bytes);
        if result.is_err() {
            if let Some((_, caller)) = self.frames.last_mut() { caller.rewind_pending_call(); }
        }
        result
    }
    pub(super) fn admit_invocation(&mut self, callable: &Value, arguments: &[crate::CallArgument]) -> Result<(), LinkedVmError> {
        let owner = match callable {
            Value::Function { module: Some(owner), .. } | Value::Closure { module: Some(owner), .. } => ModuleId(*owner),
            _ => return Err(VmError::TypeMismatch("linked invocation requires a module-owned callable").into()),
        };
        let source = self.program.modules.get(owner.0 as usize).ok_or(LinkedVmError::UnknownModule(owner))?;
        let code = source.execution_bytecode();
        let (registers, locals) = match callable {
            Value::Closure { region, .. } => {
                let metadata = code.regions.get(*region as usize).ok_or(VmError::UnknownRegion(*region))?;
                (metadata.register_count, code.local_count)
            }
            Value::Function { symbol, .. } => {
                let target = code.function_index(*symbol).map(|function| LinkedFunction::Script { module: owner, function: function as u32 })
                    .or_else(|| source.resolve_execution(*symbol)).ok_or(LinkedVmError::UnlinkedCall(*symbol))?;
                let LinkedFunction::Script { module, function } = target else { return Ok(()); };
                let code: &Bytecode = self.program.modules.get(module.0 as usize).ok_or(LinkedVmError::UnknownModule(module))?.execution_bytecode();
                let metadata = code.functions.get(function as usize).ok_or(VmError::UnknownFunction(function))?;
                (metadata.register_count, code.local_count)
            }
            _ => unreachable!("callable owner checked"),
        };
        let incoming_bytes = crate::objects::graph::admit_roots_work(arguments.iter().map(|argument| &argument.value))?.bytes
            .saturating_add(callable.admitted_bytes()?);
        self.admit_call_entry(registers, locals, incoming_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BuiltinId, BuiltinManifest, LinkedVmEvent};

    #[test]
    fn alternating_modules_share_one_restorable_call_depth_budget() {
        let natives = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
        for (argument, succeeds) in [(1021, true), (1022, false)] {
            let project = crate::compile_project(vec![
                crate::ScriptSource { path: "library.hks".into(), namespace: None,
                    source: "global fn bounce(n: Int) -> Int { if n == 0 { return 7 }\n @helper.descend(n - 1) }".into() },
                crate::ScriptSource { path: "helper.hks".into(), namespace: None,
                    source: "global fn descend(n: Int) -> Int { if n == 0 { return 7 }\n @library.bounce(n - 1) }".into() },
                crate::ScriptSource { path: "main.hks".into(), namespace: None,
                    source: format!("global let answer = @helper.descend({argument})") },
            ], &natives).unwrap();
            let mut vm = LinkedVm::new(project.program.clone(), project.paths["main.hks"]).unwrap();
            let outcome = loop {
                match vm.step() {
                    Ok(Some(LinkedVmEvent::Completed(_))) => break Ok(()),
                    Ok(_) => {}
                    Err(error) => break Err(error),
                }
            };
            if succeeds {
                outcome.unwrap();
                assert_eq!(vm.current_globals().unwrap()["main.answer"], Value::Int(7));
            } else {
                assert!(matches!(outcome, Err(LinkedVmError::Vm(VmError::ResourceLimit(_)))));
                assert_eq!(vm.frame_usage().0, MAX_CALL_FRAMES);
                let restored = LinkedVm::restore(vm.snapshot(), project.program).expect("aggregate boundary restores");
                assert_eq!(restored.frame_usage().0, MAX_CALL_FRAMES);
            }
        }
    }
}
