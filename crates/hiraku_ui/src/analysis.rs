use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use hiraku_script::{
    BuiltinId, LinkedProgram, ModuleId, Register, Value,
    linker::LinkedFunction,
    vm::{Bytecode, Constant, Instruction, RegisterSlice},
};

/// Identifies an executable bytecode unit within a [`LinkedProgram`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CallableKey {
    Region { module: u32, region: u32 },
    Function { module: u32, function: u32 },
}

/// Exact transitive global reads/writes and native calls reached from a callable.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallableAccess {
    /// Globals read (`LoadGlobal` / `GlobalInitialized`) transitively.
    pub reads: BTreeSet<String>,
    /// Globals written (`StoreGlobal`) transitively.
    pub writes: BTreeSet<String>,
    /// Resolved native builtins called transitively.
    pub native_calls: BTreeSet<BuiltinId>,
    /// Modules transitively entered by this callable.
    pub modules: BTreeSet<u32>,
    /// True when a dynamic `CallValue`, unresolved callee, or non-callable is reached.
    pub opaque: bool,
}

impl CallableAccess {
    /// True if `name` is either read or written transitively.
    pub fn accesses(&self, name: &str) -> bool {
        self.reads.contains(name) || self.writes.contains(name)
    }

    /// Iterator over all global names read or written transitively.
    pub fn all_globals(&self) -> impl Iterator<Item = &String> {
        self.reads.union(&self.writes)
    }
}

/// Conservative summary of how a document accesses a single global root.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlobalFieldAccess {
    /// True if the global escapes as a whole value (stored in a local/global,
    /// passed as an argument, returned, mutated, etc.) instead of exclusively
    /// being projected through `GetMember`.
    pub whole: bool,
    /// Top-level member names read via `GetMember` on this global.
    pub fields: BTreeSet<String>,
}

impl GlobalFieldAccess {
    pub fn is_empty(&self) -> bool {
        !self.whole && self.fields.is_empty()
    }
}

/// Runtime-only analysis cache attached to [`crate::UiDocument`] (not serialized).
#[derive(Debug, Default)]
pub(crate) struct DocumentAnalysisCache {
    callable_access: BTreeMap<CallableKey, Arc<CallableAccess>>,
    module_all_globals: BTreeMap<u32, Arc<BTreeSet<String>>>,
    global_field_access: BTreeMap<String, GlobalFieldAccess>,
    reachable_modules: Option<Vec<u32>>,
}

impl DocumentAnalysisCache {
    pub(crate) fn callable_access(
        &mut self,
        program: &LinkedProgram,
        callable: &Value,
    ) -> Arc<CallableAccess> {
        if let Some(key) = callable_key(program, callable) {
            return self
                .callable_access
                .entry(key)
                .or_insert_with(|| {
                    Arc::new(analyze_callable_key(program, key, false))
                })
                .clone();
        }
        Arc::new(analyze_callable_access(program, callable, false))
    }

    pub(crate) fn module_referenced_globals(
        &mut self,
        program: &LinkedProgram,
        owner: u32,
    ) -> Arc<BTreeSet<String>> {
        self.module_all_globals
            .entry(owner)
            .or_insert_with(|| Arc::new(collect_module_referenced_globals(program, owner)))
            .clone()
    }

    pub(crate) fn global_field_access(
        &mut self,
        program: &LinkedProgram,
        entry: ModuleId,
        global_name: &str,
    ) -> GlobalFieldAccess {
        if let Some(existing) = self.global_field_access.get(global_name) {
            return existing.clone();
        }
        let reachable = self
            .reachable_modules
            .get_or_insert_with(|| compute_reachable_modules(program, entry))
            .clone();
        let access = analyze_global_field_access_in_modules(program, &reachable, global_name);
        self.global_field_access
            .insert(global_name.to_owned(), access.clone());
        access
    }
}

/// Resolve a `Value::Closure` or `Value::Function` to a cacheable [`CallableKey`],
/// if it maps to a script bytecode unit.
pub fn callable_key(program: &LinkedProgram, callable: &Value) -> Option<CallableKey> {
    match callable {
        Value::Closure { module, region, .. } => Some(CallableKey::Region {
            module: module.unwrap_or(0),
            region: *region,
        }),
        Value::Function { module, symbol } => {
            let owner = program.modules.get(module.unwrap_or(0) as usize)?;
            let target = owner
                .execution_bytecode()
                .function_index(*symbol)
                .map(|function| LinkedFunction::Script {
                    module: owner.id,
                    function: function as u32,
                })
                .or_else(|| owner.resolve_execution(*symbol))?;
            match target {
                LinkedFunction::Script {
                    module: ModuleId(module),
                    function,
                } => Some(CallableKey::Function { module, function }),
                LinkedFunction::Native(_) => None,
            }
        }
        _ => None,
    }
}

/// Compute transitive global reads/writes and native calls for a runtime callable.
///
/// When `follow_nested_closures` is `false`, `MakeClosure` and `Constant::Function`
/// instructions are not descended into unless invoked via `CallValue` (which sets
/// `opaque = true`). This avoids pulling globals from nested child UI closures,
/// reactive property getters, or deferred event handlers into an outer builder.
pub fn analyze_callable_access(
    program: &LinkedProgram,
    callable: &Value,
    follow_nested_closures: bool,
) -> CallableAccess {
    match callable {
        Value::Closure { module, region, .. } => analyze_callable_key(
            program,
            CallableKey::Region {
                module: module.unwrap_or(0),
                region: *region,
            },
            follow_nested_closures,
        ),
        Value::Function { module, symbol } => {
            let Some(owner) = program.modules.get(module.unwrap_or(0) as usize) else {
                return CallableAccess {
                    opaque: true,
                    ..CallableAccess::default()
                };
            };
            let target = owner
                .execution_bytecode()
                .function_index(*symbol)
                .map(|function| LinkedFunction::Script {
                    module: owner.id,
                    function: function as u32,
                })
                .or_else(|| owner.resolve_execution(*symbol));
            match target {
                Some(LinkedFunction::Script {
                    module: ModuleId(module),
                    function,
                }) => analyze_callable_key(
                    program,
                    CallableKey::Function { module, function },
                    follow_nested_closures,
                ),
                Some(LinkedFunction::Native(builtin)) => {
                    let mut access = CallableAccess::default();
                    access.native_calls.insert(builtin);
                    access
                }
                None => CallableAccess {
                    opaque: true,
                    ..CallableAccess::default()
                },
            }
        }
        _ => CallableAccess {
            opaque: true,
            ..CallableAccess::default()
        },
    }
}

fn analyze_callable_key(
    program: &LinkedProgram,
    root: CallableKey,
    follow_nested_closures: bool,
) -> CallableAccess {
    let mut access = CallableAccess::default();
    let mut visited = BTreeSet::new();
    let mut pending = vec![root];

    while let Some(key) = pending.pop() {
        if !visited.insert(key) {
            continue;
        }
        let module = match key {
            CallableKey::Region { module, .. } | CallableKey::Function { module, .. } => module,
        };
        let Some(owner) = program.modules.get(module as usize) else {
            access.opaque = true;
            continue;
        };
        access.modules.insert(module);
        let code = owner.execution_bytecode();
        let instructions = match key {
            CallableKey::Region { region, .. } => {
                code.regions.get(region as usize).map(|r| &r.instructions)
            }
            CallableKey::Function { function, .. } => {
                code.functions().get(function as usize).map(|f| &f.instructions)
            }
        };
        let Some(instructions) = instructions else {
            access.opaque = true;
            continue;
        };

        for instruction in instructions {
            match instruction {
                Instruction::LoadGlobal { global, .. }
                | Instruction::GlobalInitialized { global, .. } => {
                    if let Some(name) = code.global_name(*global) {
                        access.reads.insert(name.to_owned());
                    }
                }
                Instruction::StoreGlobal { global, .. } => {
                    if let Some(name) = code.global_name(*global) {
                        access.writes.insert(name.to_owned());
                    }
                }
                Instruction::Call(call) => {
                    // Match `Vm::exec` precedence: receiverless calls check local
                    // functions first, then linked calls/natives.
                    let resolved = if call.receiver.is_none() {
                        code.function_index(call.function)
                            .map(|function| LinkedFunction::Script {
                                module: owner.id,
                                function: function as u32,
                            })
                            .or_else(|| owner.resolve_execution(call.function))
                    } else {
                        owner.resolve_execution(call.function)
                    };
                    match resolved {
                        Some(LinkedFunction::Script {
                            module: ModuleId(target_module),
                            function,
                        }) => {
                            pending.push(CallableKey::Function {
                                module: target_module,
                                function,
                            });
                        }
                        Some(LinkedFunction::Native(builtin)) => {
                            access.native_calls.insert(builtin);
                        }
                        None => {
                            access.opaque = true;
                        }
                    }
                }
                Instruction::Constant {
                    value: Constant::Function(symbol),
                    ..
                } if follow_nested_closures => {
                    let resolved = code
                        .function_index(*symbol)
                        .map(|function| LinkedFunction::Script {
                            module: owner.id,
                            function: function as u32,
                        })
                        .or_else(|| owner.resolve_execution(*symbol));
                    match resolved {
                        Some(LinkedFunction::Script {
                            module: ModuleId(target_module),
                            function,
                        }) => pending.push(CallableKey::Function {
                            module: target_module,
                            function,
                        }),
                        Some(LinkedFunction::Native(builtin)) => {
                            access.native_calls.insert(builtin);
                        }
                        None => access.opaque = true,
                    }
                }
                Instruction::MakeClosure { region, .. } if follow_nested_closures => {
                    pending.push(CallableKey::Region {
                        module,
                        region: *region,
                    });
                }
                Instruction::CallValue(_) => {
                    access.opaque = true;
                }
                _ => {}
            }
        }
    }

    access
}

/// Conservative module-wide fallback for opaque callables (collects all globals
/// referenced in `owner` and its `initialization_order` dependencies).
pub fn collect_module_referenced_globals(
    program: &LinkedProgram,
    owner: u32,
) -> BTreeSet<String> {
    let mut globals = BTreeSet::new();
    let dependencies = program
        .modules
        .get(owner as usize)
        .map(|module| module.initialization_order.as_ref())
        .unwrap_or(&[]);
    for module in program
        .modules
        .iter()
        .filter(|module| module.id.0 == owner || dependencies.contains(&module.id))
    {
        let code = module.execution_bytecode();
        for instruction in code
            .instructions
            .iter()
            .chain(code.functions().iter().flat_map(|f| &f.instructions))
            .chain(code.regions.iter().flat_map(|r| &r.instructions))
        {
            let global = match instruction {
                Instruction::LoadGlobal { global, .. }
                | Instruction::StoreGlobal { global, .. }
                | Instruction::GlobalInitialized { global, .. } => *global,
                _ => continue,
            };
            if let Some(name) = code.global_name(global) {
                globals.insert(name.to_owned());
            }
        }
    }
    globals
}

fn compute_reachable_modules(program: &LinkedProgram, entry: ModuleId) -> Vec<u32> {
    let mut reachable = BTreeSet::new();
    let mut pending = vec![entry];
    while let Some(id) = pending.pop() {
        if !reachable.insert(id.0) {
            continue;
        }
        let Some(module) = program.modules.get(id.0 as usize) else {
            continue;
        };
        pending.extend(module.initialization_order.iter().copied());
        pending.extend(module.calls().values().filter_map(|target| match target {
            LinkedFunction::Script { module, .. } => Some(*module),
            LinkedFunction::Native(_) => None,
        }));
    }
    reachable.into_iter().collect()
}

fn analyze_global_field_access_in_modules(
    program: &LinkedProgram,
    modules: &[u32],
    global_name: &str,
) -> GlobalFieldAccess {
    let mut access = GlobalFieldAccess::default();
    for &module_id in modules {
        let Some(module) = program.modules.get(module_id as usize) else {
            continue;
        };
        let code = module.execution_bytecode();
        analyze_instructions_field_access(code, &code.instructions, global_name, &mut access);
        if access.whole {
            return access;
        }
        for function in code.functions() {
            analyze_instructions_field_access(
                code,
                &function.instructions,
                global_name,
                &mut access,
            );
            if access.whole {
                return access;
            }
        }
        for region in &code.regions {
            analyze_instructions_field_access(code, &region.instructions, global_name, &mut access);
            if access.whole {
                return access;
            }
        }
    }
    access
}

/// Flow-sensitive forward dataflow analysis tracking which registers may hold
/// the value of `global_name`. Any use other than `GetMember` (or register
/// copy via `Move` / `AssertNonNull`) conservatively sets `access.whole = true`.
fn analyze_instructions_field_access(
    code: &Bytecode,
    instructions: &[Instruction],
    global_name: &str,
    access: &mut GlobalFieldAccess,
) {
    if instructions.is_empty() {
        return;
    }
    let mentions_target = instructions.iter().any(|instruction| {
        matches!(
            instruction,
            Instruction::LoadGlobal { global, .. }
                if code.global_name(*global) == Some(global_name)
        )
    });
    if !mentions_target {
        return;
    }

    let len = instructions.len();
    let mut in_sets: Vec<BTreeSet<u16>> = vec![BTreeSet::new(); len];
    let mut visited = vec![false; len];
    let mut worklist = VecDeque::new();
    let mut in_queue = vec![false; len];
    worklist.push_back(0usize);
    in_queue[0] = true;

    while let Some(pc) = worklist.pop_front() {
        in_queue[pc] = false;
        visited[pc] = true;
        let mut live = in_sets[pc].clone();
        let instruction = &instructions[pc];

        match instruction {
            Instruction::LoadGlobal { dst, global } => {
                if code.global_name(*global) == Some(global_name) {
                    live.insert(dst.0);
                } else {
                    live.remove(&dst.0);
                }
            }
            Instruction::GetMember {
                dst,
                object,
                member,
                ..
            } => {
                if live.contains(&object.0) {
                    if let Some(field) = code.symbols.resolve(*member) {
                        access.fields.insert(field.to_owned());
                    } else {
                        access.whole = true;
                        return;
                    }
                }
                live.remove(&dst.0);
            }
            Instruction::Move { dst, src } | Instruction::AssertNonNull { dst, value: src } => {
                if live.contains(&src.0) {
                    live.insert(dst.0);
                } else {
                    live.remove(&dst.0);
                }
            }
            other => {
                let mut escaped = false;
                visit_read_registers(other, |reg| {
                    if live.contains(&reg.0) {
                        escaped = true;
                    }
                });
                if escaped {
                    access.whole = true;
                    return;
                }
                if let Some(dst) = write_register(other) {
                    live.remove(&dst.0);
                }
            }
        }

        let mut enqueue = |target: usize| {
            if target >= len {
                return;
            }
            let prev_len = in_sets[target].len();
            in_sets[target].extend(live.iter().copied());
            if (!visited[target] || in_sets[target].len() > prev_len) && !in_queue[target] {
                in_queue[target] = true;
                worklist.push_back(target);
            }
        };

        match instruction {
            Instruction::Jump(target) => enqueue(*target),
            Instruction::Branch {
                then_target,
                else_target,
                ..
            } => {
                enqueue(*then_target);
                enqueue(*else_target);
            }
            Instruction::Return(_) | Instruction::Halt | Instruction::Panic { .. } => {}
            _ => enqueue(pc + 1),
        }
    }
}

fn visit_slice(slice: RegisterSlice, f: &mut impl FnMut(Register)) {
    for offset in 0..slice.count {
        if let Ok(offset) = u16::try_from(offset)
            && let Some(reg) = slice.start.0.checked_add(offset)
        {
            f(Register(reg));
        }
    }
}

/// Exhaustive visit of all operand registers read by an [`Instruction`].
fn visit_read_registers(instruction: &Instruction, mut f: impl FnMut(Register)) {
    match instruction {
        Instruction::InitializeParameters
        | Instruction::Udf(_)
        | Instruction::Constant { .. }
        | Instruction::MakeClosure { .. }
        | Instruction::LoadLocal { .. }
        | Instruction::LoadGlobal { .. }
        | Instruction::GlobalInitialized { .. }
        | Instruction::Jump(_)
        | Instruction::Halt => {}
        Instruction::Panic { message } => f(*message),
        Instruction::Move { src, .. }
        | Instruction::StoreLocal { src, .. }
        | Instruction::StoreGlobal { src, .. } => f(*src),
        Instruction::GetMember { object, .. } | Instruction::TupleIndex { object, .. } => {
            f(*object)
        }
        Instruction::SetMember { object, value, .. } => {
            f(*object);
            f(*value);
        }
        Instruction::UnaryMinus { value, .. }
        | Instruction::ToString { value, .. }
        | Instruction::MakeOptional { value, .. }
        | Instruction::IsVariant { value, .. }
        | Instruction::VariantField { value, .. }
        | Instruction::AssertNonNull { value, .. }
        | Instruction::Statement { value, .. }
        | Instruction::FormatDebug { value, .. } => f(*value),
        Instruction::JoinStrings { values, .. }
        | Instruction::MakeTuple { values, .. }
        | Instruction::MakeList { values, .. }
        | Instruction::MakeVariant { values, .. } => visit_slice(*values, &mut f),
        Instruction::MakeTextTemplate(ins) => visit_slice(ins.values, &mut f),
        Instruction::Cast(ins) => f(ins.value),
        Instruction::AutoOp(ins) => {
            if let Some(value) = ins.value {
                f(value);
            }
        }
        Instruction::Binary { left, right, .. }
        | Instruction::StructuralEqual { left, right, .. }
        | Instruction::StringContains { left, right, .. }
        | Instruction::StringStartsWith { left, right, .. }
        | Instruction::StringEndsWith { left, right, .. } => {
            f(*left);
            f(*right);
        }
        Instruction::MakeMap(ins) => visit_slice(ins.values, &mut f),
        Instruction::Call(ins) => {
            if let Some(receiver) = ins.receiver {
                f(receiver);
            }
            visit_slice(ins.arguments, &mut f);
        }
        Instruction::CallValue(ins) => {
            f(ins.callee);
            visit_slice(ins.arguments, &mut f);
        }
        Instruction::Branch { condition, .. } => f(*condition),
        Instruction::Return(value) => {
            if let Some(value) = value {
                f(*value);
            }
        }
        Instruction::FormatValue(ins) => f(ins.value),
    }
}

/// Exhaustive destination register written by an [`Instruction`], if any.
fn write_register(instruction: &Instruction) -> Option<Register> {
    match instruction {
        Instruction::Constant { dst, .. }
        | Instruction::Move { dst, .. }
        | Instruction::MakeClosure { dst, .. }
        | Instruction::LoadLocal { dst, .. }
        | Instruction::LoadGlobal { dst, .. }
        | Instruction::GlobalInitialized { dst, .. }
        | Instruction::GetMember { dst, .. }
        | Instruction::UnaryMinus { dst, .. }
        | Instruction::ToString { dst, .. }
        | Instruction::JoinStrings { dst, .. }
        | Instruction::MakeOptional { dst, .. }
        | Instruction::Binary { dst, .. }
        | Instruction::MakeTuple { dst, .. }
        | Instruction::MakeList { dst, .. }
        | Instruction::IsVariant { dst, .. }
        | Instruction::VariantField { dst, .. }
        | Instruction::MakeVariant { dst, .. }
        | Instruction::AssertNonNull { dst, .. }
        | Instruction::TupleIndex { dst, .. }
        | Instruction::StructuralEqual { dst, .. }
        | Instruction::FormatDebug { dst, .. }
        | Instruction::StringContains { dst, .. }
        | Instruction::StringStartsWith { dst, .. }
        | Instruction::StringEndsWith { dst, .. } => Some(*dst),
        Instruction::MakeTextTemplate(ins) => Some(ins.dst),
        Instruction::Cast(ins) => Some(ins.dst),
        Instruction::AutoOp(ins) => Some(ins.dst),
        Instruction::MakeMap(ins) => Some(ins.dst),
        Instruction::Call(ins) => Some(ins.dst),
        Instruction::CallValue(ins) => Some(ins.dst),
        Instruction::FormatValue(ins) => Some(ins.dst),
        Instruction::InitializeParameters
        | Instruction::Panic { .. }
        | Instruction::Udf(_)
        | Instruction::StoreLocal { .. }
        | Instruction::StoreGlobal { .. }
        | Instruction::SetMember { .. }
        | Instruction::Statement { .. }
        | Instruction::Jump(_)
        | Instruction::Branch { .. }
        | Instruction::Return(_)
        | Instruction::Halt => None,
    }
}
