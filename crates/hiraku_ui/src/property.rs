use crate::analysis::{CallableAccess, analyze_callable_access};
use hiraku_script::native::{NativeError, NativeRegistry};
use hiraku_script::{BuiltinId, LinkedProgram, LinkedVm, LinkedVmEvent, NativeEffect, Value};
use std::collections::{BTreeMap, BTreeSet};

/// One-way property computation. Not a script-visible value and not serialized:
/// the mounted component recompiles/recreates it. Writes belong to callbacks.
#[derive(Clone, Debug)]
pub struct PropertyComputation {
    pub program: LinkedProgram,
    pub getter: Value,
    pub globals: BTreeMap<String, Value>,
    /// Conservative transitive reads of this callable, not the whole document.
    pub dependencies: BTreeSet<String>,
    /// Completed library initializers accompanying the captured global values.
    /// Hosts preserve this set when reusing a mounted document's session.
    pub initialized_modules: BTreeSet<String>,
    /// Last `UiModels::revision()` synced into `globals` (`u64::MAX` if unsynced).
    pub synced_models_revision: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum PropertyError {
    #[error("property VM failed: {0}")]
    Vm(hiraku_script::linked_vm::LinkedVmError),
    #[error("property native call failed: {0}")]
    Native(#[from] NativeError),
    #[error("UI property cannot invoke native {builtin:?} with effect {effect:?}")]
    DisallowedNativeEffect {
        builtin: BuiltinId,
        effect: Option<NativeEffect>,
    },
    #[error("UI property exceeded its instruction budget")]
    BudgetExceeded,
    #[error("UI property stopped without returning a value")]
    MissingReturn,
}

impl From<hiraku_script::linked_vm::LinkedVmError> for PropertyError {
    fn from(error: hiraku_script::linked_vm::LinkedVmError) -> Self {
        Self::Vm(error)
    }
}

impl PropertyComputation {
    pub fn new(program: LinkedProgram, getter: Value, globals: BTreeMap<String, Value>) -> Self {
        Self::with_native_reads(program, getter, globals, |_| None, std::iter::empty())
    }

    /// Host-declared implicit reads, keyed by the resolved native identity.
    /// An empty set means the native depends only on its arguments.
    /// Unknown functions remain conservative; script calls are scanned normally.
    /// Opaque callees also subscribe to the host's conservative implicit inputs.
    pub fn with_native_reads(
        program: LinkedProgram,
        getter: Value,
        mut globals: BTreeMap<String, Value>,
        native_reads: impl Fn(BuiltinId) -> Option<BTreeSet<String>>,
        opaque_reads: impl IntoIterator<Item = String>,
    ) -> Self {
        let access = analyze_callable_access(&program, &getter, true);
        Self::from_access(
            program,
            getter,
            &access,
            native_reads,
            opaque_reads,
            |needed| {
                if let Some(needed) = needed {
                    globals.retain(|name, _| needed.contains(name));
                }
                globals
            },
        )
    }

    /// Builds a property computation from precomputed (e.g. document-cached)
    /// [`CallableAccess`], resolving only the exact required globals lazily
    /// instead of materializing every global before filtering.
    pub fn from_access(
        program: LinkedProgram,
        getter: Value,
        access: &CallableAccess,
        native_reads: impl Fn(BuiltinId) -> Option<BTreeSet<String>>,
        opaque_reads: impl IntoIterator<Item = String>,
        resolve_globals: impl FnOnce(Option<&BTreeSet<String>>) -> BTreeMap<String, Value>,
    ) -> Self {
        let mut reads = access.reads.clone();
        let mut opaque = access.opaque;
        for &builtin in &access.native_calls {
            if let Some(dependencies) = native_reads(builtin) {
                reads.extend(dependencies);
            } else {
                opaque = true;
            }
        }
        let globals = if opaque {
            let globals = resolve_globals(None);
            reads.extend(globals.keys().cloned());
            reads.extend(opaque_reads);
            globals
        } else {
            resolve_globals(Some(&reads))
        };
        Self {
            program,
            getter,
            globals,
            dependencies: reads,
            initialized_modules: BTreeSet::new(),
            synced_models_revision: u64::MAX,
        }
    }

    /// Runs the ordinary script VM with read-only captured inputs. Only natives
    /// explicitly declared Pure or Query may execute; callbacks own effects.
    pub fn evaluate<C>(
        &self,
        registry: &NativeRegistry<C>,
        context: &mut C,
        budget: u32,
    ) -> Result<Value, PropertyError> {
        let mut vm = LinkedVm::from_callable(self.program.clone(), &self.getter, Vec::new())?;
        if !self.globals.is_empty() {
            let has_host_stamps = self.globals.keys().any(|name| name.starts_with('\0'));
            if has_host_stamps {
                let script_globals: BTreeMap<String, Value> = self
                    .globals
                    .iter()
                    .filter(|(name, _)| !name.starts_with('\0'))
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect();
                if !script_globals.is_empty() {
                    vm.set_current_globals(&script_globals)?;
                    vm.set_read_only_globals(script_globals.keys().cloned().collect());
                }
            } else {
                vm.set_current_globals(&self.globals)?;
                vm.set_read_only_globals(self.globals.keys().cloned().collect());
            }
        }
        if !self.initialized_modules.is_empty() {
            vm.set_initialized_modules(self.initialized_modules.clone());
        }
        vm.freeze_invocation_inputs()?;
        Self::run_on_vm(&mut vm, registry, context, budget)
    }

    /// Runs a property getter on an already-configured `LinkedVm` whose
    /// invocation frame and read-only guard are active.
    pub fn run_on_vm<C>(
        vm: &mut LinkedVm,
        registry: &NativeRegistry<C>,
        context: &mut C,
        mut budget: u32,
    ) -> Result<Value, PropertyError> {
        loop {
            match vm.step_with_budget(&mut budget)? {
                Some(LinkedVmEvent::BudgetExhausted) => return Err(PropertyError::BudgetExceeded),
                Some(LinkedVmEvent::Call(call)) => {
                    let effect = registry.effect(call.builtin);
                    if !matches!(effect, Some(NativeEffect::Pure | NativeEffect::Query)) {
                        return Err(PropertyError::DisallowedNativeEffect {
                            builtin: call.builtin,
                            effect,
                        });
                    }
                    vm.resume(registry.call(context, &call)?)?;
                }
                Some(LinkedVmEvent::Completed(value)) => return Ok(value),
                Some(LinkedVmEvent::Statement(_)) => {}
                None => return Err(PropertyError::MissingReturn),
            }
        }
    }
}
