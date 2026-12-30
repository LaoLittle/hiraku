use std::collections::{BTreeMap, BTreeSet};

use hiraku_script::native::{NativeError, NativeRegistry};
use hiraku_script::{LinkedVm, LinkedVmEvent, StatementValue, Value};

#[derive(Debug, thiserror::Error)]
pub enum CompositionError {
    #[error("{0}")]
    Vm(String),
    #[error("{0}")]
    Native(#[from] NativeError),
    #[error("UI invocation exceeded its instruction budget")]
    BudgetExceeded,
    #[error("bare strings are not UI nodes; wrap the value with text(...)")]
    BareString,
    #[error("UI VM stopped without completing or requesting a native call")]
    MissingCompletion,
}

fn step_composition<C>(
    vm: &mut LinkedVm,
    registry: &NativeRegistry<C>,
    context: &mut C,
    mut budget: u32,
    mut commit: impl FnMut(&mut C),
) -> Result<(), CompositionError> {
    loop {
        let event = vm.step_with_budget(&mut budget).map_err(|error| {
            if matches!(
                error,
                hiraku_script::LinkedVmError::Vm(hiraku_script::VmError::Panic { .. })
            ) {
                return CompositionError::Vm(error.to_string());
            }
            let snapshot = vm.snapshot();
            CompositionError::Vm(match snapshot.frames.last() {
                Some(frame) => format!(
                    "{error} in module {} at {:?}:{}",
                    frame.module.0,
                    frame.vm.location,
                    frame.vm.pc.saturating_sub(1)
                ),
                None => error.to_string(),
            })
        })?;
        match event {
            Some(LinkedVmEvent::BudgetExhausted) => return Err(CompositionError::BudgetExceeded),
            Some(LinkedVmEvent::Call(call)) => {
                let value = registry.call(context, &call)?;
                vm.resume(value)
                    .map_err(|error| CompositionError::Vm(error.to_string()))?;
            }
            Some(LinkedVmEvent::Statement(StatementValue::Commit | StatementValue::Value(_))) => {
                commit(context)
            }
            Some(LinkedVmEvent::Statement(
                StatementValue::String(_) | StatementValue::TextTemplate(_),
            )) => return Err(CompositionError::BareString),
            Some(LinkedVmEvent::Completed(_)) => {
                // Helper function tails may complete without a statement event.
                commit(context);
                return Ok(());
            }
            None => return Err(CompositionError::MissingCompletion),
        }
    }
}

fn export_owned_globals(
    vm: &LinkedVm,
    owned_globals: &BTreeSet<String>,
) -> Result<BTreeMap<String, Value>, CompositionError> {
    if owned_globals.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut exported = BTreeMap::new();
    for name in owned_globals {
        if let Some(value) = vm
            .export_global(name)
            .map_err(|error| CompositionError::Vm(error.to_string()))?
            && value != Value::Uninitialized
        {
            exported.insert(name.clone(), value);
        }
    }
    Ok(exported)
}

/// Execute one composition invocation on a `LinkedVm` whose globals and
/// read-only flags have already been configured by the caller.
/// Returns `Ok(None)` when no globals or objects were mutated during execution,
/// avoiding redundant global exports on pure UI closures.
pub fn compose_prepared<C>(
    vm: &mut LinkedVm,
    registry: &NativeRegistry<C>,
    context: &mut C,
    owned_globals: &BTreeSet<String>,
    budget: u32,
    commit: impl FnMut(&mut C),
) -> Result<Option<BTreeMap<String, Value>>, CompositionError> {
    let rev_before = vm.global_revision();
    step_composition(vm, registry, context, budget, commit)?;
    if owned_globals.is_empty() || vm.global_revision() == rev_before {
        return Ok(None);
    }
    export_owned_globals(vm, owned_globals).map(Some)
}

/// Execute one composition invocation using the ordinary linked VM.
/// The host owns node drafts and seals them at statement boundaries. Return
/// values are not implicitly emitted as nodes. Only mount-owned globals can
/// be written; the resulting state is published after successful completion.
/// The caller retains the VM to persist initialized library names and their
/// global values alongside mount-owned state at explicit session boundaries.
pub fn compose<C>(
    vm: &mut LinkedVm,
    registry: &NativeRegistry<C>,
    context: &mut C,
    globals: &BTreeMap<String, Value>,
    owned_globals: &BTreeSet<String>,
    budget: u32,
    commit: impl FnMut(&mut C),
) -> Result<BTreeMap<String, Value>, CompositionError> {
    if !globals.is_empty() {
        vm.set_current_globals(globals)
            .map_err(|error| CompositionError::Vm(error.to_string()))?;
        let read_only: BTreeSet<String> = globals
            .keys()
            .filter(|name| !owned_globals.contains(*name))
            .cloned()
            .collect();
        if !read_only.is_empty() {
            vm.set_read_only_globals(read_only);
        }
    }
    step_composition(vm, registry, context, budget, commit)?;
    export_owned_globals(vm, owned_globals)
}
