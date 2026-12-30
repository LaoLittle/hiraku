//! Execution of runtime-linked native and cross-module script calls.
use serde::{Deserialize, Serialize};
mod budget;

use crate::{
    BuiltinCall, LinkedFunction, LinkedProgram, ModuleId, StatementValue, Value, Vm, VmError,
    VmEvent, VmSnapshot,
};

#[derive(Clone, Debug, PartialEq)]
pub enum LinkedVmEvent {
    BudgetExhausted,
    Call(BuiltinCall),
    Statement(StatementValue),
    Completed(Value),
}


#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinkedVmFrameSnapshot {
    pub module: ModuleId,
    pub vm: VmSnapshot,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinkedVmSnapshot {
    pub objects: crate::ObjectHeap,
    pub globals: crate::GlobalFrameSnapshot,
    pub modules: Vec<crate::ProgramFingerprint>,
    pub frames: Vec<LinkedVmFrameSnapshot>,
    /// Next dependency in frames[0]'s initialization order.
    pub initialization_index: usize,
    /// frames[1] is an initializer; frames[0] has not started yet.
    pub initializing: bool,
    /// A named-library top-level entry initializes, but never reruns its root.
    pub initialization_only: bool,
}

pub struct LinkedVm {
    objects: crate::ObjectHeap,
    globals: crate::GlobalFrame,
    program: LinkedProgram,
    frames: Vec<(ModuleId, Vm)>,
    initialization_index: usize,
    initializing: bool,
    initialization_only: bool,
}

/// Shared dispatch for linked executors. Module ownership is interpreted once,
/// before any region or symbol is looked up in a bytecode table.
pub enum PreparedInvocation {
    Script { module: ModuleId, vm: Vm },
    Native(BuiltinCall),
}

pub fn prepare_invocation(
    program: &LinkedProgram,
    callable: Value,
    arguments: Vec<crate::CallArgument>,
    objects: &mut crate::ObjectHeap,
) -> Result<PreparedInvocation, LinkedVmError> {
    let callable_work = match crate::objects::graph::admit_work(&callable) {
        Ok(work) => work,
        Err(error) => {
            crate::objects::graph::discard(callable);
            for argument in arguments { crate::objects::graph::discard(argument.value); }
            return Err(error.into());
        }
    };
    let arg_works = arguments
        .iter()
        .map(|argument| crate::objects::graph::admit_work(&argument.value))
        .collect::<Result<Vec<_>, _>>();
    let arg_works = match arg_works {
        Ok(works) => works,
        Err(error) => {
            crate::objects::graph::discard(callable);
            for argument in arguments { crate::objects::graph::discard(argument.value); }
            return Err(error.into());
        }
    };
    let owner = match &callable {
        Value::Function {
            module: Some(owner),
            ..
        }
        | Value::Closure {
            module: Some(owner),
            ..
        } => ModuleId(*owner),
        _ => {
            return Err(VmError::TypeMismatch(
                "linked invocation requires a module-owned callable",
            )
            .into());
        }
    };
    let source = program
        .modules
        .get(owner.0 as usize)
        .ok_or(LinkedVmError::UnknownModule(owner))?;
    let target = match &callable {
        Value::Function { symbol, .. } => Some(
            source
                .execution_bytecode()
                .function_index(*symbol)
                .map(|function| LinkedFunction::Script {
                    module: owner,
                    function: function as u32,
                })
                .or_else(|| source.resolve_execution(*symbol))
                .ok_or(LinkedVmError::UnlinkedCall(*symbol))?,
        ),
        _ => None,
    };
    if let Some(LinkedFunction::Native(builtin)) = target {
        return Ok(PreparedInvocation::Native(BuiltinCall {
            builtin,
            receiver: None,
            arguments,
        }));
    }
    // Import portable graphs into the execution's shared heap, not a temporary
    // callee heap which will be swapped out before the callee starts.
    let mut values = Vec::with_capacity(arguments.len());
    for (argument, work) in arguments.into_iter().zip(arg_works) {
        values.push(objects.import_admitted_with_work(argument.value, work)?);
    }
    let (module, mut vm) = match target {
        Some(LinkedFunction::Script { module, function }) => {
            let code = program
                .modules
                .get(module.0 as usize)
                .ok_or(LinkedVmError::UnknownModule(module))?
                .execution_bytecode()
                .clone();
            (module, Vm::from_imported_function(code, function, values)?)
        }
        None => {
            let callable = objects.import_admitted_with_work(callable, callable_work)?;
            let Value::Closure {
                region,
                captures,
                type_bindings,
                ..
            } = callable
            else {
                return Err(VmError::TypeMismatch("expected Function").into());
            };
            (
                owner,
                Vm::from_imported_closure(
                    source.execution_bytecode().clone(),
                    region,
                    captures,
                    type_bindings,
                    values,
                )?,
            )
        }
        Some(LinkedFunction::Native(_)) => unreachable!("native call returned above"),
    };
    vm.set_module(module);
    vm.set_linked_modules(std::sync::Arc::clone(&program.modules));
    Ok(PreparedInvocation::Script { module, vm })
}

impl LinkedVm {
    /// Library entries initialize their dependency chain and return Unit. Story
    /// navigation policies must reject such entries before constructing a VM.
    pub fn new(program: LinkedProgram, entry: ModuleId) -> Result<Self, LinkedVmError> {
        let module = program
            .modules
            .get(entry.0 as usize)
            .ok_or(LinkedVmError::UnknownModule(entry))?;
        let mut vm = Vm::new(module.execution_bytecode().clone())?;
        vm.set_module(entry);
        vm.set_linked_modules(std::sync::Arc::clone(&program.modules));
        if vm.frame_slots().saturating_add(program.globals.len()) > crate::limits::MAX_GRAPH_VALUES {
            return Err(VmError::ResourceLimit("execution slot budget exhausted").into());
        }
        Self::validate_initialization_order(&program, entry)?;
        let initialization_only = module.name.is_some();
        Ok(Self {
            objects: crate::ObjectHeap::default(),
            globals: crate::GlobalFrame::new(program.globals.clone()),
            program,
            frames: vec![(entry, vm)],
            initialization_index: 0,
            initializing: false,
            initialization_only,
        })
    }

    #[cfg(test)]
    pub(crate) fn from_globals(
        program: LinkedProgram,
        entry: ModuleId,
        globals: crate::GlobalFrame,
        objects: crate::ObjectHeap,
        run_as_story_entry: bool,
    ) -> Result<Self, LinkedVmError> {
        let mut vm = Self::new(program, entry)?;
        vm.globals = globals;
        vm.objects = objects;
        if run_as_story_entry {
            vm.initialization_only = false;
            vm.initialization_index = vm.program.modules[entry.0 as usize]
                .initialization_order()
                .len();
        }
        Ok(vm)
    }

    #[cfg(test)]
    pub(crate) fn into_globals_and_objects(self) -> (crate::GlobalFrame, crate::ObjectHeap) {
        (self.globals, self.objects)
    }

    /// Starts an independent invocation of a save-safe callable while sharing
    /// the same linked module set. This is used by embeddings which evaluate a
    /// trailing closure after a native builder has inspected it.
    pub fn from_callable(
        program: LinkedProgram,
        callable: &Value,
        mut arguments: Vec<Value>,
    ) -> Result<Self, LinkedVmError> {
        crate::objects::graph::admit_owned_values(&mut arguments)?;
        crate::objects::graph::admit(callable)?;
        let _owner = match callable {
            Value::Closure {
                module: Some(module),
                ..
            } => ModuleId(*module),
            Value::Closure { module: None, .. } => {
                return Err(LinkedVmError::UnboundClosureModule);
            }
            Value::Function {
                module: Some(module),
                ..
            } => ModuleId(*module),
            Value::Function { module: None, .. } => {
                return Err(LinkedVmError::UnboundFunctionModule);
            }
            _ => {
                return Err(LinkedVmError::Vm(VmError::TypeMismatch(
                    "expected Function",
                )));
            }
        };
        let mut objects = crate::ObjectHeap::default();
        let prepared = prepare_invocation(
            &program,
            callable.clone(),
            arguments
                .into_iter()
                .map(|value| crate::CallArgument { label: None, value })
                .collect(),
            &mut objects,
        )?;
        let PreparedInvocation::Script { module, vm } = prepared else {
            return Err(LinkedVmError::Vm(VmError::TypeMismatch(
                "an independent VM entry requires a script callable",
            )));
        };
        if vm.frame_slots().saturating_add(program.globals.len()) > crate::limits::MAX_GRAPH_VALUES {
            return Err(VmError::ResourceLimit("execution slot budget exhausted").into());
        }
        Self::validate_initialization_order(&program, module)?;
        Ok(Self {
            objects,
            globals: crate::GlobalFrame::new(program.globals.clone()),
            program,
            frames: vec![(module, vm)],
            initialization_index: 0,
            initializing: false,
            initialization_only: false,
        })
    }

    pub fn program(&self) -> &LinkedProgram {
        &self.program
    }

    /// Cheap invalidation token covering global stores, module initialization,
    /// and aliased object mutations in this VM.
    pub fn global_revision(&self) -> crate::GlobalRevision {
        self.globals.revision(&self.objects)
    }

    /// Export a single global by name without exporting unrelated session globals.
    pub fn export_global(&self, name: &str) -> Result<Option<Value>, LinkedVmError> {
        self.globals
            .export_global(name, &self.objects)
            .map_err(|error| LinkedVmError::GlobalExport {
                name: name.to_owned(),
                error,
            })
    }

    /// Loads or updates a single global and configures its read-only flag without
    /// rescanning or re-freezing unrelated globals.
    pub fn load_global(
        &mut self,
        name: &str,
        value: Value,
        read_only: bool,
    ) -> Result<(), LinkedVmError> {
        let mut globals = self.globals.clone();
        let mut objects = self.objects.clone();
        globals.set_global_with_read_only(name, value, read_only, &mut objects)?;
        let frame_bytes = self
            .frames
            .iter()
            .fold(0usize, |bytes, (_, vm)| bytes.saturating_add(vm.value_bytes()));
        if frame_bytes
            .saturating_add(globals.value_bytes())
            .saturating_add(objects.value_bytes())
            > crate::limits::MAX_VALUE_BYTES
        {
            return Err(crate::objects::graph::budget_error().into());
        }
        self.globals = globals;
        self.objects = objects;
        Ok(())
    }

    /// Resets the execution stack to invoke another callable in the same
    /// `LinkedProgram`, preserving already-loaded `globals`, `initialized_modules`,
    /// and the shared `ObjectHeap`.
    pub fn reset_for_callable(
        &mut self,
        callable: &Value,
        arguments: Vec<Value>,
    ) -> Result<(), LinkedVmError> {
        self.reset_for_owned_callable(callable.clone(), arguments)
    }

    /// Owned variant of [`Self::reset_for_callable`] avoiding an extra clone
    /// of the closure and its capture vector when the caller owns `callable`.
    pub fn reset_for_owned_callable(
        &mut self,
        callable: Value,
        mut arguments: Vec<Value>,
    ) -> Result<(), LinkedVmError> {
        match &callable {
            Value::Closure {
                module: Some(_), ..
            }
            | Value::Function {
                module: Some(_), ..
            } => {}
            Value::Closure { module: None, .. } => {
                crate::objects::graph::discard(callable);
                for value in arguments { crate::objects::graph::discard(value); }
                return Err(LinkedVmError::UnboundClosureModule);
            }
            Value::Function { module: None, .. } => {
                crate::objects::graph::discard(callable);
                for value in arguments { crate::objects::graph::discard(value); }
                return Err(LinkedVmError::UnboundFunctionModule);
            }
            _ => {
                let err = crate::objects::graph::admit_owned_values(&mut arguments)
                    .and_then(|()| crate::objects::graph::admit(&callable).map(|_| ()));
                crate::objects::graph::discard(callable);
                for value in arguments { crate::objects::graph::discard(value); }
                err?;
                return Err(LinkedVmError::Vm(VmError::TypeMismatch(
                    "expected Function",
                )));
            }
        }
        self.frames.clear();
        if self.objects.collection_due() {
            self.objects.collect_with_roots(|visit| {
                self.globals.visit_object_roots(visit);
                Ok(())
            })?;
        }
        let prepared = prepare_invocation(
            &self.program,
            callable,
            arguments
                .into_iter()
                .map(|value| crate::CallArgument { label: None, value })
                .collect(),
            &mut self.objects,
        )?;
        let PreparedInvocation::Script { module, vm } = prepared else {
            return Err(LinkedVmError::Vm(VmError::TypeMismatch(
                "an independent VM entry requires a script callable",
            )));
        };
        if vm.frame_slots().saturating_add(self.program.globals.len())
            > crate::limits::MAX_GRAPH_VALUES
        {
            return Err(VmError::ResourceLimit("execution slot budget exhausted").into());
        }
        Self::validate_initialization_order(&self.program, module)?;
        self.frames.push((module, vm));
        self.initialization_index = 0;
        self.initializing = false;
        self.initialization_only = false;
        Ok(())
    }

    /// Runs `f` with all globals treated as read-only and all pre-existing
    /// objects in `self.objects` frozen (while still permitting freshly allocated
    /// local objects during `f`), unconditionally restoring prior access guards.
    pub fn with_read_only_invocation<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let prev_globals_ro = self.globals.set_all_read_only(true);
        let prev_below = self.objects.set_read_only_below(self.objects.next_id());
        let result = f(self);
        self.globals.set_all_read_only(prev_globals_ro);
        self.objects.set_read_only_below(prev_below);
        result
    }

    pub fn initialized_modules(&self) -> &std::collections::BTreeSet<String> {
        self.globals.initialized_modules()
    }

    pub fn set_initialized_modules(&mut self, modules: std::collections::BTreeSet<String>) {
        self.globals.set_initialized_modules(modules);
    }

    pub(crate) fn validate_initialization_order(program: &LinkedProgram, entry: ModuleId) -> Result<(), LinkedVmError> {
        let module = program.modules.get(entry.0 as usize)
            .ok_or(LinkedVmError::UnknownModule(entry))?;
        let mut seen = std::collections::BTreeSet::new();
        for id in module.initialization_order() {
            let dependency = program.modules.get(id.0 as usize)
                .ok_or(LinkedVmError::UnknownModule(*id))?;
            if dependency.name.is_none() || !seen.insert(*id) {
                return Err(VmError::InvalidSnapshot("invalid library initialization order".into()).into());
            }
        }
        if module.name.is_some() && !seen.contains(&entry) {
            return Err(VmError::InvalidSnapshot("library initialization order omits itself".into()).into());
        }
        Ok(())
    }

    fn start_initializer(&mut self) -> Result<(), LinkedVmError> {
        if self.initializing { return Ok(()); }
        let entry = self.frames.first().ok_or(LinkedVmError::NoFrame)?.0;
        let order = self.program.modules[entry.0 as usize].initialization_order();
        while let Some(id) = order.get(self.initialization_index) {
            let module = self.program.modules.get(id.0 as usize)
                .ok_or(LinkedVmError::UnknownModule(*id))?;
            let name = module.name.as_deref()
                .ok_or_else(|| VmError::InvalidSnapshot("script in initialization order".into()))?;
            if self.globals.initialized_modules().contains(name) {
                self.initialization_index += 1;
                continue;
            }
            let code = module.execution_bytecode();
            self.admit_entry(code.register_count, code.local_count, 0)?;
            let mut init_vm = Vm::new(code.clone())?;
            init_vm.set_module(*id);
            init_vm.set_linked_modules(std::sync::Arc::clone(&self.program.modules));
            self.frames.push((*id, init_vm));
            self.initializing = true;
            break;
        }
        Ok(())
    }

    /// Symbols of the currently executing module, including a yielded host call.
    pub fn symbols(&self) -> &crate::symbol::SymbolManifest {
        &self
            .frames
            .last()
            .expect("an active linked VM has a frame")
            .1
            .bytecode()
            .symbols
    }

    /// Source of the currently executing module, including a yielded host call.
    pub fn source_path(&self) -> Option<&str> {
        Some(self.frames.last()?.1.bytecode().debug.source.as_ref()?.path.as_str())
    }

    /// Host access policy, inherited by subsequently invoked script modules.
    pub fn set_read_only_globals(&mut self, names: std::collections::BTreeSet<String>) {
        self.globals.set_read_only_globals(names);
    }

    /// Make a fresh invocation's input object graph read-only without restricting
    /// objects subsequently allocated by the function itself.
    pub fn freeze_invocation_inputs(&mut self) -> Result<(), LinkedVmError> {
        let (_, vm) = self.frames.first_mut().ok_or(LinkedVmError::NoFrame)?;
        vm.swap_objects(&mut self.objects);
        vm.swap_globals(&mut self.globals);
        let result = vm.freeze_invocation_inputs();
        vm.swap_objects(&mut self.objects);
        vm.swap_globals(&mut self.globals);
        result.map_err(Into::into)
    }

    /// Check entry arguments before any script statement or host effect executes.
    pub fn validate_invocation(&mut self) -> Result<(), LinkedVmError> {
        let (module_id, vm) = self.frames.first_mut().ok_or(LinkedVmError::NoFrame)?;
        vm.set_module(*module_id);
        vm.set_linked_modules(std::sync::Arc::clone(&self.program.modules));
        vm.swap_objects(&mut self.objects);
        vm.swap_globals(&mut self.globals);
        let result = vm.validate_function_arguments();
        vm.swap_objects(&mut self.objects);
        vm.swap_globals(&mut self.globals);
        result.map_err(Into::into)
    }

    /// A safe-point collection across all linked call frames, including host roots.
    pub fn collect_objects(&mut self, host_roots: &[Value]) -> Result<usize, VmError> {
        self.objects.collect_with_roots(|visit| {
            for (_, vm) in &self.frames { vm.visit_object_roots(visit); }
            self.globals.visit_object_roots(visit);
            for root in host_roots {
                crate::objects::graph::admit(root)?;
                crate::value_heap::visit_value_objects(root, visit);
            }
            Ok(())
        })
    }

    /// Session globals, including when the active frame is a library native call.
    pub fn current_globals(
        &self,
    ) -> Result<std::collections::BTreeMap<String, Value>, LinkedVmError> {
        self.globals.export_globals_mapped(&self.objects, |name, error| LinkedVmError::GlobalExport { name: name.to_owned(), error })
    }

    pub fn step(&mut self) -> Result<Option<LinkedVmEvent>, LinkedVmError> {
        self.step_with_budget(&mut 10_000)
    }

    pub fn step_with_budget(
        &mut self,
        remaining: &mut u32,
    ) -> Result<Option<LinkedVmEvent>, LinkedVmError> {
        loop {
            self.start_initializer()?;
            if self.initialization_only && !self.initializing {
                return Ok(Some(LinkedVmEvent::Completed(Value::Unit)));
            }
            if self.objects.collection_due() {
                // LinkedVm exports owned values/portable closures at every host
                // boundary; no host-side object IDs refer into this heap.
                self.collect_objects(&[])?;
            }
            let (depth, slots, bytes) = self.frame_usage();
            if depth > crate::limits::MAX_CALL_FRAMES || slots > crate::limits::MAX_GRAPH_VALUES || bytes > crate::limits::MAX_VALUE_BYTES {
                return Err(VmError::ResourceLimit("execution frame budget exhausted").into());
            }
            let is_root = self.frames.len() == 1;
            let is_initializer = self.initializing && self.frames.len() == 2;
            let (module_id, vm) = self.frames.last_mut().ok_or(LinkedVmError::NoFrame)?;
            vm.set_module(*module_id);
            vm.set_linked_modules(std::sync::Arc::clone(&self.program.modules));
            vm.swap_objects(&mut self.objects);
            vm.swap_globals(&mut self.globals);
            let event = vm.set_outer_frame_budget(depth - vm.frame_depth(), slots - vm.frame_slots(), bytes - vm.value_bytes())
                .and_then(|()| vm.step_with_budget(remaining));
            vm.swap_objects(&mut self.objects);
            vm.swap_globals(&mut self.globals);
            if let Err(mut error) = event {
                if let VmError::Panic { frames, .. } = &mut error {
                    for (_, caller) in self.frames.iter().rev().skip(1) {
                        frames.extend(caller.stack_trace());
                    }
                }
                return Err(error.into());
            }
            let module_id = *module_id;
            let Some(event) = event? else {
                return Ok(None);
            };
            match event {
                VmEvent::Invoke {
                    callable,
                    arguments,
                } => {
                    self.admit_invocation(&callable, &arguments)?;
                    let caller_module = module_id;
                    let arguments = arguments
                        .into_iter()
                        .map(|mut argument| {
                            argument.value = bind_value_module(argument.value, caller_module);
                            argument
                        })
                        .collect();
                    match prepare_invocation(&self.program, callable, arguments, &mut self.objects)?
                    {
                        PreparedInvocation::Script { module, vm } => {
                            self.frames.push((module, vm));
                        }
                        PreparedInvocation::Native(mut call) => {
                            self.objects.export_values(call.receiver.iter_mut().chain(call.arguments.iter_mut().map(|argument| &mut argument.value)))?;
                            return Ok(Some(LinkedVmEvent::Call(call)));
                        }
                    }
                }
                VmEvent::BudgetExhausted => return Ok(Some(LinkedVmEvent::BudgetExhausted)),
                VmEvent::Statement(mut value) => {
                    if let StatementValue::Value(item) = &mut value {
                        *item = self.objects.export(item)?;
                    }
                    return Ok(Some(LinkedVmEvent::Statement(value)));
                }
                VmEvent::Completed(value) => {
                    if is_initializer {
                        let name = self.program.modules[module_id.0 as usize].name.as_deref()
                            .ok_or_else(|| VmError::InvalidSnapshot("initializer has no module name".into()))?;
                        self.globals.mark_module_initialized(name);
                        self.frames.pop();
                        self.initialization_index += 1;
                        self.initializing = false;
                        continue;
                    }
                    let value = bind_value_module(value, module_id);
                    // Retain the completed root's globals for the embedding's commit.
                    if is_root {
                        return Ok(Some(LinkedVmEvent::Completed(self.objects.export(&value)?)));
                    }
                    self.frames.pop().ok_or(LinkedVmError::NoFrame)?;
                    if let Some((_, caller)) = self.frames.last_mut() {
                        caller.swap_objects(&mut self.objects);
                        caller.swap_globals(&mut self.globals);
                        let result = caller.resume(value);
                        caller.swap_globals(&mut self.globals);
                        caller.swap_objects(&mut self.objects);
                        result?;
                        continue;
                    }
                    return Ok(Some(LinkedVmEvent::Completed(value)));
                }
                VmEvent::Call(mut call) => {
                    let module = &self.program.modules[module_id.0 as usize];
                    match module.resolve_execution(call.function) {
                        Some(LinkedFunction::Native(builtin)) => {
                            self.objects.export_values(call.receiver.iter_mut().chain(call.arguments.iter_mut().map(|argument| &mut argument.value)))?;
                            let receiver = call.receiver.map(|value| bind_value_module(value, module_id));
                            let arguments = call.arguments.into_iter().map(|mut argument| {
                                argument.value = bind_value_module(argument.value, module_id);
                                argument
                            }).collect();
                            return Ok(Some(LinkedVmEvent::Call(BuiltinCall {
                                builtin,
                                receiver,
                                arguments,
                            })));
                        }
                        Some(LinkedFunction::Script { module, function }) => {
                            if call.receiver.is_some() {
                                return Err(LinkedVmError::ScriptReceiver);
                            }
                            let bytecode = self
                                .program
                                .modules
                                .get(module.0 as usize)
                                .ok_or(LinkedVmError::UnknownModule(module))?
                                .execution_bytecode()
                                .clone();
                            let metadata = bytecode.functions.get(function as usize).ok_or(VmError::UnknownFunction(function))?;
                            let incoming_bytes = crate::objects::graph::admit_roots_work(call.arguments.iter().map(|argument| &argument.value))?.bytes
                                .saturating_add(crate::objects::graph::admit_types(call.type_bindings.values())?.1);
                            self.admit_call_entry(metadata.register_count, bytecode.local_count, incoming_bytes)?;
                            call.resolve_literal_arguments(&metadata.signature);
                            let arguments = call
                                .arguments
                                .into_iter()
                                .map(|argument| bind_value_module(argument.value, module_id))
                                .collect();
                            let mut callee = Vm::from_imported_function(bytecode, function, arguments)?;
                            callee.set_type_bindings(call.type_bindings)?;
                            self.frames.push((module, callee));
                        }
                        None => return Err(LinkedVmError::UnlinkedCall(call.function)),
                    }
                }
            }
        }
    }

    pub fn resume(&mut self, value: Value) -> Result<(), LinkedVmError> {
        let vm = &mut self.frames.last_mut().ok_or(LinkedVmError::NoFrame)?.1;
        vm.swap_objects(&mut self.objects);
        vm.swap_globals(&mut self.globals);
        let result = vm.resume(value);
        vm.swap_objects(&mut self.objects);
        vm.swap_globals(&mut self.globals);
        result.map_err(Into::into)
    }

    /// Updates session globals by name, retaining record identities and aliases.
    /// Embeddings use this to evaluate a saved closure against a newer model.
    pub fn set_current_globals(
        &mut self,
        values: &std::collections::BTreeMap<String, Value>,
    ) -> Result<(), LinkedVmError> {
        crate::objects::graph::admit_roots(values.values())?;
        let mut globals = self.globals.clone();
        let mut objects = self.objects.clone();
        for (name, value) in values { globals.set_global(name, value.clone(), &mut objects)?; }
        let frame_bytes = self.frames.iter().fold(0usize, |bytes, (_, vm)| bytes.saturating_add(vm.value_bytes()));
        if frame_bytes.saturating_add(globals.value_bytes()).saturating_add(objects.value_bytes()) > crate::limits::MAX_VALUE_BYTES {
            return Err(crate::objects::graph::budget_error().into());
        }
        self.globals = globals;
        self.objects = objects;
        Ok(())
    }

    pub fn snapshot(&self) -> LinkedVmSnapshot {
        LinkedVmSnapshot {
            objects: self.objects.clone(),
            globals: self.globals.snapshot(),
            modules: self
                .program
                .modules
                .iter()
                .map(|module| module.snapshot_fingerprint())
                .collect(),
            frames: self
                .frames
                .iter()
                .map(|(module, vm)| LinkedVmFrameSnapshot {
                    module: *module,
                    vm: vm.snapshot(),
                })
                .collect(),
            initialization_index: self.initialization_index,
            initializing: self.initializing,
            initialization_only: self.initialization_only,
        }
    }

    pub fn restore(
        mut snapshot: LinkedVmSnapshot,
        program: LinkedProgram,
    ) -> Result<Self, LinkedVmError> {
        let mut admission_error = crate::objects::graph::admit_owned_values(&mut snapshot.globals.values).err();
        for frame in &mut snapshot.frames {
            if let Err(error) = frame.vm.admit_owned() { admission_error.get_or_insert(error); }
        }
        if let Some(error) = admission_error { return Err(error.into()); }
        let global_bytes = crate::objects::graph::admit_roots_work(snapshot.globals.values.iter())?.bytes;
        let (depth, slots, bytes) = snapshot.frames.iter().try_fold((0usize, snapshot.globals.values.len(), global_bytes.saturating_add(snapshot.objects.value_bytes())), |(depth, slots, bytes), frame| {
            Ok::<_, VmError>((depth.saturating_add(frame.vm.call_stack.len()).saturating_add(1), slots.saturating_add(frame.vm.frame_slots()), bytes.saturating_add(frame.vm.admitted_bytes()?)))
        })?;
        if snapshot.frames.is_empty() || depth > crate::limits::MAX_CALL_FRAMES || slots > crate::limits::MAX_GRAPH_VALUES || bytes > crate::limits::MAX_VALUE_BYTES {
            return Err(VmError::InvalidSnapshot(
                "linked execution requires between 1 and 1024 frames".into(),
            )
            .into());
        }
        crate::snapshot_validation::validate_linked_initialization(&program, &snapshot)?;
        if snapshot.modules
            != program
                .modules
                .iter()
                .map(|module| module.snapshot_fingerprint())
                .collect::<Vec<_>>()
        {
            return Err(VmError::ProgramFingerprintMismatch.into());
        }
        let globals = crate::GlobalFrame::restore(program.globals.clone(), snapshot.globals, &snapshot.objects)?;
        globals.validate_initialized_modules(&program)?;
        let frames = snapshot
            .frames
            .into_iter()
            .map(|frame| {
                let bytecode = program
                    .modules
                    .get(frame.module.0 as usize)
                    .ok_or(LinkedVmError::UnknownModule(frame.module))?
                    .execution_bytecode()
                    .clone();
                Ok((
                    frame.module,
                    Vm::restore_with_shared_state(bytecode, frame.vm, &snapshot.objects, &globals)?,
                ))
            })
            .collect::<Result<_, LinkedVmError>>()?;
        Ok(Self {
            program,
            frames,
            objects: snapshot.objects,
            globals,
            initialization_index: snapshot.initialization_index,
            initializing: snapshot.initializing,
            initialization_only: snapshot.initialization_only,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum LinkedVmError {
    Vm(VmError),
    Link(Vec<crate::LinkError>),
    UnknownModule(ModuleId),
    UnlinkedCall(crate::SymbolId),
    ScriptReceiver,
    NoFrame,
    UnboundClosureModule,
    UnboundFunctionModule,
    GlobalExport { name: String, error: VmError },
}

pub fn bind_value_module_in_place(value: &mut Value, module: ModuleId) {
    fn visit<'a>(v: &'a mut Value, module: ModuleId, stack: &mut Vec<&'a mut Value>) {
        match v {
            Value::Function { module: owner, .. } => {
                if owner.is_none() {
                    *owner = Some(module.0);
                }
            }
            Value::Closure {
                module: owner,
                captures,
                ..
            } => {
                if owner.is_none() {
                    *owner = Some(module.0);
                }
                for cap in captures.iter_mut() {
                    match cap {
                        Value::Function { module: o, .. } => {
                            if o.is_none() {
                                *o = Some(module.0);
                            }
                        }
                        Value::Closure { .. }
                        | Value::Optional(Some(_))
                        | Value::Typed { .. }
                        | Value::Tuple(_)
                        | Value::List(_)
                        | Value::Map(_)
                        | Value::TextTemplate(_) => stack.push(cap),
                        _ => {}
                    }
                }
            }
            Value::Optional(Some(inner)) | Value::Typed { value: inner, .. } => {
                stack.push(inner.as_mut());
            }
            Value::Tuple(items) | Value::List(items) => {
                for item in items.iter_mut() {
                    stack.push(item);
                }
            }
            Value::Map(fields) => {
                for item in fields.values_mut() {
                    stack.push(item);
                }
            }
            Value::TextTemplate(template) => {
                if !template.captures.is_empty() {
                    let map = std::sync::Arc::make_mut(&mut template.captures);
                    for item in map.values_mut() {
                        stack.push(item);
                    }
                }
            }
            _ => {}
        }
    }
    let mut stack: Vec<&mut Value> = Vec::new();
    visit(value, module, &mut stack);
    while let Some(v) = stack.pop() {
        visit(v, module, &mut stack);
    }
}

pub fn bind_value_module(mut value: Value, module: ModuleId) -> Value {
    bind_value_module_in_place(&mut value, module);
    value
}

impl From<VmError> for LinkedVmError {
    fn from(value: VmError) -> Self {
        Self::Vm(value)
    }
}

impl std::error::Error for LinkedVmError {}

impl std::fmt::Display for LinkedVmError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Self::Vm(error) = self {
            return std::fmt::Display::fmt(error, formatter);
        }
        if let Self::GlobalExport { name, error } = self {
            return write!(formatter, "cannot export global `{name}`: {error}");
        }
        write!(formatter, "{self:?}")
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        BuiltinId, BuiltinManifest, Bytecode, compile_with_manifest, link_register_modules,
        parse_program,
    };

    use super::*;

    #[test]
    fn independent_imported_function_entry_uses_linker_relocation() {
        let natives = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
        let project = crate::compile_project(
            [
                ("library.hks", "global fn answer() -> Int { 17 }"),
                ("main.hks", "global let callback = @library.answer"),
            ]
            .into_iter()
            .map(|(path, source)| crate::ScriptSource {
                path: path.into(),
                source: source.into(),
                namespace: None,
            })
            .collect(),
            &natives,
        )
        .expect("project");
        let mut vm = LinkedVm::new(project.program.clone(), project.paths["main.hks"]).expect("VM");
        for _ in 0..100 {
            if matches!(
                vm.step().expect("initialize"),
                Some(LinkedVmEvent::Completed(_))
            ) {
                break;
            }
        }
        let callback = vm
            .current_globals()
            .expect("export")
            .remove("main.callback")
            .expect("callback");
        let mut invocation = LinkedVm::from_callable(project.program, &callback, vec![])
            .expect("linked function entry");
        for _ in 0..100 {
            if let Some(LinkedVmEvent::Completed(value)) = invocation.step().expect("invoke") {
                assert_eq!(value, Value::Int(17));
                return;
            }
        }
        panic!("expected completion");
    }

    #[test]
    fn cyclic_global_export_is_an_error_not_a_raw_object_id() {
        let natives = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
        let code = compile("global var value: Any = 1", &natives);
        let program = link_register_modules(vec![code], &natives).expect("link");
        let mut vm = LinkedVm::new(program, ModuleId(0)).expect("VM");
        let reference = vm.objects.allocate(Value::Unit).expect("allocate admitted value");
        let Value::Object(id) = reference else {
            panic!("object reference");
        };
        vm.objects
            .replace(
                id,
                Value::Map(crate::IndexMap::from([(
                    "self".into(),
                    reference.clone(),
                )])),
            )
            .expect("create cycle");
        vm.globals.set_global("value", reference, &mut vm.objects).expect("global");
        vm.collect_objects(&[]).expect("cycle rooted by session");
        assert!(
            matches!(vm.current_globals(), Err(LinkedVmError::GlobalExport { name, error: VmError::CyclicHostValue }) if name == "value")
        );
    }

    fn compile(source: &str, manifest: &BuiltinManifest) -> Bytecode {
        compile_with_manifest(&parse_program(source).expect("source parses"), 31, manifest)
            .expect("source compiles")
    }

    #[test]
    fn project_links_protocol_witnesses_for_structs_and_restores_calls() {
        let mut natives = crate::native::NativeRegistry::<Vec<String>>::new();
        natives
            .register_fn("print", crate::NativeEffect::Effect, |output: &mut Vec<String>, message: String| {
                output.push(message);
                Ok(())
            })
            .expect("register typed print");
        let project = crate::compile_project(
            vec![crate::ScriptSource {
                path: "main.hks".into(),
                namespace: None,
                source: r#"
                struct TestFoo { name: String? }
                protocol Test { fn test(self) -> Unit }
                extend TestFoo: Test {
                    fn test(self) { print(f"name: {self.name ?: "no way"}") }
                }
                extend TestFoo: Colon<String> {
                    type Output = Unit
                    fn colon(self, rhs: String) {
                        self.test()
                        print(f"rhs: {rhs}")
                    }
                }
                fn what<T: Test>(t: T) { t.test() }
                fn forward<U: Test>(value: U) { what(value) }
                let s: TestFoo = .{ name: "Alice" }
                s: "123"
                what(s)
                forward(s)
                what(TestFoo.{ name: null })
            "#
                .into(),
            }],
            &natives.manifest(),
        )
        .expect("generic protocol calls link through the project pipeline");
        let program = project.program;
        let mut vm = LinkedVm::new(program.clone(), project.paths["main.hks"]).expect("entry");
        let mut output = Vec::new();
        let mut completed = false;
        for _ in 0..100 {
            match vm.step().expect("linked generic call") {
                Some(LinkedVmEvent::Call(call)) => {
                    vm = LinkedVm::restore(vm.snapshot(), program.clone())
                        .expect("restore witness call");
                    let value = natives
                        .call(&mut output, &call)
                        .expect("typed native dispatch");
                    vm.resume(value).expect("resume witness call");
                }
                Some(LinkedVmEvent::Completed(_)) => {
                    completed = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(completed, "program must terminate");
        assert_eq!(
            output,
            [
                "name: Alice",
                "rhs: 123",
                "name: Alice",
                "name: Alice",
                "name: no way"
            ]
        );
    }

    #[test]
    fn executes_and_restores_cross_module_global_calls() {
        let natives = BuiltinManifest::new([("nativeEcho", BuiltinId(4))]);
        let provider = compile(
            "global var decoy = 99\nglobal var shared = 0\nglobal fn greet(name: String) { shared += 1; nativeEcho(name) }",
            &natives,
        );
        let consumer = compile(
            "global var shared = 7\nglobal var visible = 3\ngreet(\"alice\")",
            &BuiltinManifest::new([("greet", BuiltinId(100))]),
        );
        let program =
            link_register_modules(vec![provider, consumer], &natives).expect("modules link");
        let mut vm = LinkedVm::new(program.clone(), ModuleId(1)).expect("entry starts");
        assert_ne!(program.modules[0].bytecode.global_slots, program.modules[1].bytecode.global_slots);
        let call = loop {
            if let Some(LinkedVmEvent::Call(call)) = vm.step().expect("native call yields") { break call; }
        };
        let globals = vm.current_globals().expect("session visible inside provider");
        assert_eq!(globals["shared"], Value::Int(8));
        assert_eq!(globals["visible"], Value::Int(3));
        assert!(!globals.contains_key("decoy"));
        assert_eq!(call.builtin, BuiltinId(4));
        assert_eq!(call.arguments[0].value, Value::String("alice".into()));

        let snapshot = vm.snapshot();
        assert_eq!(snapshot.globals.values.len(), program.globals.len());
        assert!(snapshot.frames.iter().all(|frame| frame.vm.globals.is_empty()));
        let mut restored = LinkedVm::restore(snapshot, program).expect("linked frames restore");
        restored
            .resume(Value::String("hello".into()))
            .expect("call resumes");
        loop {
            if matches!(
                restored.step().expect("execution succeeds"),
                Some(LinkedVmEvent::Completed(_))
            ) {
                break;
            }
        }
    }

    #[test]
    fn named_functions_keep_their_module_when_crossing_a_native_boundary() {
        let natives = BuiltinManifest::new([("capture", BuiltinId(10))]);
        let module = compile("fn read() -> String { \"value\" }\ncapture(read)", &natives);
        let program = link_register_modules(vec![module], &natives).expect("module links");
        let mut vm = LinkedVm::new(program, ModuleId(0)).expect("entry starts");
        let Some(LinkedVmEvent::Call(call)) = vm.step().expect("capture yields") else {
            panic!("expected native capture call")
        };
        let function = call.arguments[0].value.clone();
        assert!(matches!(
            function,
            Value::Function {
                module: Some(0),
                ..
            }
        ));

        let mut child = LinkedVm::from_callable(vm.program().clone(), &function, Vec::new())
            .expect("bound function invokes");
        assert_eq!(
            child.step().expect("function executes"),
            Some(LinkedVmEvent::Completed(Value::String("value".into())))
        );
    }

    #[test]
    fn reset_for_callable_and_read_only_invocation_preserve_isolation_and_mutability() {
        let natives = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
        let project = crate::compile_project(
            vec![crate::ScriptSource {
                path: "main.hks".into(),
                namespace: None,
                source: r#"
                    global var count: Int = 1
                    global var bag = .{ n: 10 }

                    global fn bump() -> Int {
                        count = count + 1
                        bag.n = bag.n + 5
                        count * 100 + bag.n
                    }

                    global fn read_with_local() -> Int {
                        var tmp = .{ v: bag.n }
                        tmp.v = tmp.v + count
                        tmp.v
                    }

                    global fn try_write_scalar() -> Int {
                        count = 999
                        count
                    }

                    global fn try_write_record() -> Int {
                        bag.n = 999
                        bag.n
                    }

                    global fn make_capturing_mutator() -> () -> Int {
                        var captured = .{ x: 7 }
                        {
                            captured.x = captured.x + 1
                            captured.x
                        }
                    }
                "#
                .into(),
            }],
            &natives,
        )
        .expect("project compiles");
        let entry = project.paths["main.hks"];
        let mut vm = LinkedVm::new(project.program.clone(), entry).expect("entry vm");
        let run_to_completion = |vm: &mut LinkedVm| -> Result<Value, LinkedVmError> {
            loop {
                match vm.step()? {
                    Some(LinkedVmEvent::Completed(value)) => return Ok(value),
                    Some(LinkedVmEvent::Statement(_)) => {}
                    other => panic!("unexpected event: {other:?}"),
                }
            }
        };
        run_to_completion(&mut vm).expect("module initializes");

        let fn_val = |name: &str| {
            let sym = project.program.modules[entry.0 as usize]
                .execution_bytecode()
                .symbols
                .find(name)
                .unwrap_or_else(|| panic!("missing symbol {name}"));
            Value::Function {
                module: Some(entry.0),
                symbol: sym,
            }
        };

        // 1. Writable composition call mutates both scalar and record globals.
        vm.reset_for_callable(&fn_val("main.bump"), Vec::new())
            .expect("reset bump");
        assert_eq!(run_to_completion(&mut vm).unwrap(), Value::Int(215));

        // 2. Read-only invocation can read updated globals AND mutate a freshly allocated local record.
        vm.reset_for_callable(&fn_val("main.read_with_local"), Vec::new())
            .expect("reset read_with_local");
        let ro_val = vm
            .with_read_only_invocation(|vm| run_to_completion(vm))
            .expect("read_with_local succeeds in read-only scope");
        assert_eq!(ro_val, Value::Int(17));

        // 3. Read-only invocation rejects writing owned global scalar.
        vm.reset_for_callable(&fn_val("main.try_write_scalar"), Vec::new())
            .expect("reset try_write_scalar");
        let scalar_err = vm.with_read_only_invocation(|vm| run_to_completion(vm));
        assert_eq!(scalar_err, Err(LinkedVmError::Vm(VmError::ReadOnlyValue)));

        // 4. Read-only invocation rejects mutating owned global record field.
        vm.reset_for_callable(&fn_val("main.try_write_record"), Vec::new())
            .expect("reset try_write_record");
        let record_err = vm.with_read_only_invocation(|vm| run_to_completion(vm));
        assert_eq!(record_err, Err(LinkedVmError::Vm(VmError::ReadOnlyValue)));

        // 5. Read-only invocation rejects mutating a closure-captured record.
        vm.reset_for_callable(&fn_val("main.make_capturing_mutator"), Vec::new())
            .expect("reset make_capturing_mutator");
        let captured_closure = run_to_completion(&mut vm).expect("create closure");
        vm.reset_for_callable(&captured_closure, Vec::new())
            .expect("reset captured closure");
        let captured_err = vm.with_read_only_invocation(|vm| run_to_completion(vm));
        assert_eq!(captured_err, Err(LinkedVmError::Vm(VmError::ReadOnlyValue)));

        // 6. After read-only errors, outer owned globals remain intact AND writable!
        vm.reset_for_owned_callable(fn_val("main.bump"), Vec::new())
            .expect("reset bump again");
        assert_eq!(run_to_completion(&mut vm).unwrap(), Value::Int(320));
        assert_eq!(vm.export_global("main.count").unwrap(), Some(Value::Int(3)));
    }
}
