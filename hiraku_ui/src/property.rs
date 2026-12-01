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
        let mut reads = BTreeSet::new();
        let mut visited = BTreeSet::new();
        let mut pending = vec![getter.clone()];
        let mut opaque = false;
        while let Some(callable) = pending.pop() {
            use hiraku_script::{
                linker::{LinkedFunction, ModuleId},
                vm::{Constant, Instruction},
            };
            let (module, region, index) = match callable {
                Value::Closure { module, region, .. } => (module.unwrap_or(0), true, region),
                Value::Function { module, symbol } => {
                    let Some(owner) = program.modules.get(module.unwrap_or(0) as usize) else {
                        opaque = true;
                        continue;
                    };
                    // A local function used only as a first-class value need
                    // not have an entry in the direct-call linker table.
                    let function = owner.execution_bytecode().function_index(symbol)
                        .map(|function| LinkedFunction::Script {
                            module: owner.id,
                            function: function as u32,
                        })
                        .or_else(|| owner.resolve_execution(symbol));
                    match function {
                        Some(LinkedFunction::Script {
                            module: ModuleId(module),
                            function,
                        }) => (module, false, function),
                        Some(LinkedFunction::Native(builtin)) => {
                            if let Some(dependencies) = native_reads(builtin) {
                                reads.extend(dependencies);
                            } else {
                                opaque = true;
                            }
                            continue;
                        }
                        _ => {
                            opaque = true;
                            continue;
                        }
                    }
                }
                _ => {
                    opaque = true;
                    continue;
                }
            };
            if !visited.insert((module, region, index)) {
                continue;
            }
            let Some(owner) = program.modules.get(module as usize) else {
                opaque = true;
                continue;
            };
            let code = owner.execution_bytecode();
            let instructions = if region {
                code.regions.get(index as usize).map(|r| &r.instructions)
            } else {
                code.functions().get(index as usize).map(|f| &f.instructions)
            };
            let Some(instructions) = instructions else {
                opaque = true;
                continue;
            };
            for instruction in instructions {
                match instruction {
                    Instruction::LoadGlobal { global, .. }
                    | Instruction::GlobalInitialized { global, .. } => {
                        if let Some(name) = code.global_name(*global) {
                            reads.insert(name.to_owned());
                        }
                    }
                    Instruction::Call(call) => {
                        pending.push(Value::Function {
                            module: Some(module),
                            symbol: call.function,
                        });
                    }
                    Instruction::Constant {
                        value: Constant::Function(function),
                        ..
                    } => {
                        pending.push(Value::Function {
                            module: Some(module),
                            symbol: *function,
                        });
                    }
                    Instruction::MakeClosure { region, .. } => pending.push(Value::Closure {
                        module: Some(module),
                        region: *region,
                        captures: vec![],
                        objects: None,
                        type_bindings: vec![],
                    }),
                    // A dynamic callee or native host may read inputs not visible in bytecode.
                    Instruction::CallValue(_) => opaque = true,
                    _ => {}
                }
            }
        }
        if opaque {
            reads.extend(globals.keys().cloned());
            reads.extend(opaque_reads);
        }
        globals.retain(|name, _| reads.contains(name));
        Self {
            program,
            getter,
            globals,
            dependencies: reads,
            initialized_modules: BTreeSet::new(),
        }
    }

    /// Runs the ordinary script VM with read-only captured inputs. Only natives
    /// explicitly declared Pure or Query may execute; callbacks own effects.
    pub fn evaluate<C>(
        &self,
        registry: &NativeRegistry<C>,
        context: &mut C,
        mut budget: u32,
    ) -> Result<Value, PropertyError> {
        let mut vm = LinkedVm::from_callable(self.program.clone(), &self.getter, Vec::new())?;
        vm.set_current_globals(&self.globals)?;
        vm.set_initialized_modules(self.initialized_modules.clone());
        vm.set_read_only_globals(self.globals.keys().cloned().collect());
        vm.freeze_invocation_inputs()?;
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
