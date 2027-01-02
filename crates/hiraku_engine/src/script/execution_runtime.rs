//! Unified execution model for a linked story program.
//!
//! Every running VM, including the root program and engine-created closures,
//! lives in the same execution table and crosses the same host event boundary.
//! Session globals and the object heap have one owner: the runtime while idle,
//! or the active VM while stepping. Suspended frames retain only local roots.

use std::{collections::BTreeMap, fmt};

use hiraku_script::{
    BuiltinCall, GlobalFrame, GlobalFrameSnapshot, GlobalRevision, LinkedBytecode,
    StatementValue, Value, Vm, VmError, VmSnapshot, VmStatus,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

mod budget;
use budget::ExecutionUsage;
mod snapshot;
mod stepping;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct ExecutionId(u64);

impl ExecutionId {
    pub(crate) const MAIN: Self = Self(0);

    pub(crate) const fn is_main(self) -> bool {
        self.0 == Self::MAIN.0
    }

    pub(crate) const fn from_task_handle(value: u64) -> Self {
        Self(value)
    }

    pub(crate) const fn task_handle(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ExecutionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_main() {
            formatter.write_str("main")
        } else {
            write!(formatter, "{}", self.0)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ExecutionMode {
    Main,
    Interactive,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ExecutionEvent {
    Call {
        execution: ExecutionId,
        call: BuiltinCall,
    },
    Statement {
        execution: ExecutionId,
        value: StatementValue,
    },
    ScopeExited {
        execution: ExecutionId,
        scope: u64,
        value: Value,
    },
    Completed {
        execution: ExecutionId,
        value: Value,
    },
}

impl ExecutionEvent {
    pub(crate) const fn execution(&self) -> ExecutionId {
        match self {
            Self::Call { execution, .. }
            | Self::Statement { execution, .. }
            | Self::Completed { execution, .. }
            | Self::ScopeExited { execution, .. } => *execution,
        }
    }
}

struct ExecutionState {
    vm: Vm,
    module: hiraku_script::ModuleId,
    callers: Vec<(hiraku_script::ModuleId, Vm)>,
    /// Original entry/callable while a dependency's top level is running.
    initializer: Option<(hiraku_script::ModuleId, hiraku_script::ModuleId, usize, Vm)>,
    initialization_complete: bool,
    mode: ExecutionMode,
    paused: bool,
    story_origin: Option<String>,
    scope_returns: BTreeMap<usize, u64>,
    scoped_native: Option<u64>,
    scope_exit: Option<(u64, Value)>,
    scope_exit_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ExecutionSnapshot {
    vm: VmSnapshot,
    module: hiraku_script::ModuleId,
    callers: Vec<(hiraku_script::ModuleId, VmSnapshot)>,
    initializer: Option<(hiraku_script::ModuleId, hiraku_script::ModuleId, usize, VmSnapshot)>,
    initialization_complete: bool,
    mode: ExecutionMode,
    paused: bool,
    story_origin: Option<String>,
    scope_returns: BTreeMap<usize, u64>,
    scoped_native: Option<u64>,
    scope_exit: Option<(u64, Value)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ExecutionRuntimeSnapshot {
    objects: hiraku_script::ObjectHeap,
    /// The save contains state only. Code must be recompiled and match exactly.
    pub(crate) program: hiraku_script::ProgramFingerprint,
    modules: Vec<hiraku_script::ProgramFingerprint>,
    next_execution: u64,
    executions: BTreeMap<ExecutionId, ExecutionSnapshot>,
    globals: GlobalFrameSnapshot,
    /// Completed libraries not linked by the current entry. Their globals
    /// remain in named extra slots until an entry imports them again.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    dormant_modules: std::collections::BTreeSet<String>,
}

impl ExecutionRuntimeSnapshot {
    pub(crate) fn visit_heaps(&mut self, visitor: &mut impl FnMut(&mut hiraku_script::ObjectHeap)) {
        visitor(&mut self.objects);
        for execution in self.executions.values_mut() {
            visitor(&mut execution.vm.objects);
            for (_, caller) in &mut execution.callers {
                visitor(&mut caller.objects);
            }
            if let Some((_, _, _, continuation)) = &mut execution.initializer {
                visitor(&mut continuation.objects);
            }
        }
    }
}

pub(crate) struct ExecutionRuntime {
    text_records: Vec<crate::script::text::RecordedText>,
    objects: hiraku_script::ObjectHeap,
    linked: LinkedBytecode,
    program: hiraku_script::LinkedProgram,
    entry: hiraku_script::ModuleId,
    executions: BTreeMap<ExecutionId, ExecutionState>,
    next_execution: u64,
    globals: GlobalFrame,
    dormant_modules: std::collections::BTreeSet<String>,
    usage: ExecutionUsage,
}

impl ExecutionRuntime {
    pub(crate) fn entry_path(&self) -> Option<&str> {
        self.program
            .modules
            .get(self.entry.0 as usize)?
            .bytecode
            .debug
            .source
            .as_ref()
            .map(|source| source.path.as_str())
    }

    pub(crate) fn canonical_symbols(&self) -> &hiraku_script::symbol::SymbolManifest {
        &self.linked.execution_bytecode().symbols
    }

    pub(crate) fn linked_program(&self) -> &hiraku_script::LinkedProgram {
        &self.program
    }

    /// Defining source of the active native call, unlike the navigation caller.
    pub(crate) fn native_source(&self, execution: ExecutionId) -> Option<&str> {
        self.executions.get(&execution)?.vm.bytecode().debug.source.as_ref()
            .map(|source| source.path.as_str())
    }

    pub(crate) fn scope_tokens(&self) -> impl Iterator<Item = (ExecutionId, u64)> + '_ {
        self.executions.iter().flat_map(|(&execution, state)| {
            state.scope_returns.values().copied()
                .chain(state.scoped_native)
                .chain(state.scope_exit.as_ref().map(|(scope, _)| *scope))
                .map(move |scope| (execution, scope))
        })
    }

    /// Enter the body of a host-owned lexical scope in the existing execution.
    /// Native callables use the same exit event, including a native that waits.
    pub(crate) fn enter_scoped(&mut self, execution: ExecutionId, scope: u64, callable: Value) -> Result<Option<BuiltinCall>, ExecutionRuntimeError> {
        let state = self.executions.get(&execution).ok_or(ExecutionRuntimeError::UnknownExecution(execution))?;
        if scope == 0 || state.scoped_native.is_some() || state.scope_exit.is_some()
            || !matches!(state.vm.status(), VmStatus::WaitingForHost) {
            return Err(VmError::NotWaitingForHost.into());
        }
        let prepared = hiraku_script::linked_vm::prepare_invocation(&self.program, callable, Vec::new(), &mut self.objects)?;
        match prepared {
            hiraku_script::linked_vm::PreparedInvocation::Script { module, vm } => {
                let usage = self.usage.add(ExecutionUsage::vm(&vm));
                usage.validate(ExecutionUsage::shared(&self.objects, &self.globals))?;
                let state = self.executions.get_mut(&execution).expect("validated execution");
                let caller = std::mem::replace(&mut state.vm, vm);
                state.callers.push((state.module, caller));
                state.module = module;
                state.scope_returns.insert(state.callers.len(), scope);
                self.usage = usage;
                Ok(None)
            }
            hiraku_script::linked_vm::PreparedInvocation::Native(call) => {
                self.executions.get_mut(&execution).expect("validated execution").scoped_native = Some(scope);
                Ok(Some(call))
            }
        }
    }
    pub(crate) fn has_executions(&self) -> bool {
        !self.executions.is_empty()
    }
    pub(crate) fn resource_positions(&self) -> Vec<(String, usize)> {
        self.executions
            .values()
            .flat_map(|state| {
                std::iter::once(&state.vm)
                    .chain(state.callers.iter().map(|(_, vm)| vm))
                    .chain(state.initializer.iter().map(|(_, _, _, vm)| vm))
            })
            .flat_map(|vm| vm.source_positions())
            .map(|(path, span)| (path.to_owned(), span.start))
            .collect()
    }
    pub(crate) fn program_for_path(&self, path: &str) -> Option<crate::script::story::StoryProgram> {
        // A call target is part of its caller's closure, not a reproducible
        // top-level entry image for a new session or checkpoint.
        let matches_entry = self.entry_path() == Some(path)
            || self.program.modules.get(self.entry.0 as usize).is_some_and(|m| {
                m.name.as_deref().is_some_and(|name| {
                    hiraku_script::project::canonical_module_name(path).as_deref() == Ok(name)
                })
            });
        matches_entry.then(|| self.entry_program())
    }

    pub(crate) fn current_script(&self) -> Option<&str> {
        self.script_for_execution(ExecutionId::MAIN)
    }

    /// A `story.call` retains a Ready continuation; HKS helper calls retain a
    /// WaitingForHost caller. Only the former enters a different narrative.
    pub(crate) fn story_call_depth(&self, execution: ExecutionId) -> Option<usize> {
        self.executions.get(&execution).map(|state|
            state.callers.iter().filter(|(_, vm)| matches!(vm.status(), VmStatus::Ready)).count())
    }

    fn is_user_story_module(&self, module: hiraku_script::ModuleId) -> bool {
        let module = &self.program.modules[module.0 as usize];
        !module
            .bytecode
            .debug
            .source
            .as_ref()
            .is_some_and(|source| source.path.starts_with("embedded://"))
    }

    pub(crate) fn story_module_for_execution(&self, execution: ExecutionId) -> Option<hiraku_script::ModuleId> {
        let state = self.executions.get(&execution)?;
        if execution == ExecutionId::MAIN {
            let depth = state
                .callers
                .iter()
                .rposition(|(_, vm)| matches!(vm.status(), VmStatus::Ready))
                .map_or(0, |caller| caller + 1);
            let active = match &state.initializer {
                Some((_, owner, at, _)) if *at == depth => *owner,
                _ => state
                    .callers
                    .get(depth)
                    .map_or(state.module, |(module, _)| *module),
            };
            if self.is_user_story_module(active) {
                return Some(active);
            }
        }
        std::iter::once(state.module)
            .chain(state.callers.iter().rev().map(|(module, _)| *module))
            .chain(state.initializer.iter().map(|(_, module, _, _)| *module))
            .find(|module| self.is_user_story_module(*module))
    }

    pub(crate) fn script_for_execution(&self, execution: ExecutionId) -> Option<&str> {
        self.story_module_for_execution(execution)
            .and_then(|module| self.program.modules[module.0 as usize].bytecode.debug.source.as_ref())
            .map(|source| source.path.as_str())
            .or_else(|| self.executions.get(&execution)?.story_origin.as_deref())
    }

    pub(crate) fn current_source_line_for_execution(&self, execution: ExecutionId) -> Option<usize> {
        let state = self.executions.get(&execution)?;
        let (module, vm) = std::iter::once((state.module, &state.vm))
            .chain(state.callers.iter().rev().map(|(m, vm)| (*m, vm)))
            .chain(state.initializer.iter().map(|(_, m, _, vm)| (*m, vm)))
            .find(|(module, _)| self.is_user_story_module(*module))?;
        let (_, span) = vm.source_positions().next()?;
        self.program.modules[module.0 as usize]
            .bytecode
            .source_line(span.start)
    }

    pub(crate) fn user_story_frame_depth(&self, execution: ExecutionId) -> usize {
        let Some(state) = self.executions.get(&execution) else {
            return 0;
        };
        std::iter::once((state.module, &state.vm))
            .chain(state.callers.iter().rev().map(|(m, vm)| (*m, vm)))
            .chain(state.initializer.iter().map(|(_, m, _, vm)| (*m, vm)))
            .filter(|(module, _)| self.is_user_story_module(*module))
            .map(|(_, vm)| vm.frame_depth())
            .sum()
    }

    pub(crate) fn provenance_for_execution(
        &self,
        execution: ExecutionId,
    ) -> Option<crate::stage_inspect::StageProvenance> {
        let state = self.executions.get(&execution)?;
        let (module, vm) = std::iter::once((state.module, &state.vm))
            .chain(state.callers.iter().rev().map(|(m, vm)| (*m, vm)))
            .chain(state.initializer.iter().map(|(_, m, _, vm)| (*m, vm)))
            .find(|(module, _)| self.is_user_story_module(*module))?;
        let bytecode = &self.program.modules[module.0 as usize].bytecode;
        let source = bytecode.debug.source.as_ref()?;
        let (_, span) = vm.source_positions().next()?;
        let clamped_start = span.start.min(source.text.len());
        let clamped_end = span.end.min(source.text.len()).max(clamped_start);
        let line = bytecode.source_line(clamped_start)?;
        let in_helper_call = self.user_story_frame_depth(execution) > 1
            || (!execution.is_main() && self.user_story_frame_depth(ExecutionId::MAIN) > 1);
        Some(crate::stage_inspect::StageProvenance {
            script_path: source.path.clone(),
            line,
            span: Some([clamped_start, clamped_end]),
            in_helper_call,
        })
    }

    pub(crate) fn story_site_for_execution(&self, execution: ExecutionId) -> Option<(String, u32)> {
        let state = self.executions.get(&execution)?;
        let (module, vm) = std::iter::once((state.module, &state.vm))
            .chain(state.callers.iter().rev().map(|(m, vm)| (*m, vm)))
            .chain(state.initializer.iter().map(|(_, m, _, vm)| (*m, vm)))
            .find(|(module, _)| self.is_user_story_module(*module))?;
        let section = self.program.modules[module.0 as usize]
            .bytecode
            .debug
            .source
            .as_ref()
            .map(|source| source.path.clone())
            .or_else(|| state.story_origin.clone())
            .unwrap_or_else(|| format!("module:{}", module.0));
        Some((section, vm.current_site_ordinal()))
    }

    pub(crate) fn has_active_calls(&self) -> bool {
        self.executions
            .get(&ExecutionId::MAIN)
            .is_some_and(|state| !state.callers.is_empty())
    }

    #[cfg(test)]
    pub(crate) fn call_paths(&self) -> Vec<String> {
        let mut paths = Vec::new();
        let mut story_path = None;
        if let Some(state) = self.executions.get(&ExecutionId::MAIN) {
            for (module, vm) in &state.callers {
                if self.is_user_story_module(*module) {
                    let module = &self.program.modules[module.0 as usize];
                    story_path = module.bytecode.debug.source.as_ref().map(|source| source.path.as_str());
                }
                if matches!(vm.status(), VmStatus::Ready) && let Some(path) = story_path {
                    paths.push(path.to_owned());
                }
            }
        }
        paths
    }

    pub(crate) fn entry_program(&self) -> crate::script::story::StoryProgram {
        crate::script::story::StoryProgram::Project { program: self.program.clone(), entry: self.entry }
    }

    /// Source paths of the named library modules this session links; their
    /// values may be retained across a goto.
    pub(crate) fn library_paths(&self) -> Vec<String> {
        self.program.modules.iter().filter(|module| module.name.is_some())
            .filter_map(|module| module.bytecode.debug.source.as_ref().map(|source| source.path.clone()))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn enter_call(&mut self, path: &str) -> Result<(), ExecutionRuntimeError> {
        self.enter_call_on(ExecutionId::MAIN, path)
    }

    pub(crate) fn enter_call_on(
        &mut self,
        execution: ExecutionId,
        path: &str,
    ) -> Result<(), ExecutionRuntimeError> {
        let target_module = hiraku_script::project::canonical_module_name(path).ok();
        let module = self.program.modules.iter().find(|module| {
            self.is_user_story_module(module.id)
                && (module
                    .bytecode
                    .debug
                    .source
                    .as_ref()
                    .is_some_and(|source| source.path == path)
                    || (target_module.is_some() && module.name == target_module))
        })
        .ok_or_else(|| VmError::InvalidSnapshot("called story is not in the linked project".into()))?;
        let vm = Vm::new(module.execution_bytecode().clone())?;
        let usage = self.usage.add(ExecutionUsage::vm(&vm));
        usage.validate(ExecutionUsage::shared(&self.objects, &self.globals))?;
        let state = self.executions.get_mut(&execution)
            .ok_or(ExecutionRuntimeError::UnknownExecution(execution))?;
        let caller = std::mem::replace(&mut state.vm, vm);
        state.callers.push((state.module, caller));
        state.module = module.id;
        state.initialization_complete = false;
        state.paused = false;
        self.usage = usage;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn new(code: impl Into<crate::script::story::StoryProgram>) -> Result<Self, ExecutionRuntimeError> {
        Self::new_with_modules(
            code,
            &crate::script::custom_modules::CustomNativeModules::default(),
        )
    }

    pub(crate) fn new_with_modules(
        code: impl Into<crate::script::story::StoryProgram>,
        modules: &crate::script::custom_modules::CustomNativeModules,
    ) -> Result<Self, ExecutionRuntimeError> {
        let (program, entry) = if modules.has_story_functions() {
            let manifest = crate::script::capabilities::story_manifest_with_modules(modules);
            code.into().link_with_manifest(&manifest)?
        } else {
            code.into().link()?
        };
        let linked = program.modules[entry.0 as usize].clone();
        let vm = Vm::new(linked.execution_bytecode().clone())?;
        let objects = hiraku_script::ObjectHeap::default();
        let globals = GlobalFrame::new(program.globals.clone());
        let usage = ExecutionUsage::vm(&vm);
        usage.validate(ExecutionUsage::shared(&objects, &globals))?;
        let executions = BTreeMap::from([(ExecutionId::MAIN, ExecutionState {
            vm, module: entry, callers: Vec::new(), initializer: None,
            initialization_complete: false, mode: ExecutionMode::Main, paused: false,
            story_origin: None, scope_returns: BTreeMap::new(), scoped_native: None,
            scope_exit: None, scope_exit_bytes: 0,
        })]);
        Ok(Self { objects, text_records: Vec::new(),
            linked, globals, dormant_modules: Default::default(), program, entry, executions, next_execution: 1, usage })
    }



    pub(crate) fn take_text_records(&mut self) -> Vec<crate::script::text::RecordedText> {
        std::mem::take(&mut self.text_records)
    }

    pub(crate) fn last_text_record_for(
        &self,
        rendered: &str,
    ) -> Option<hiraku_text::template::LocalizableText> {
        self.text_records
            .last()
            .filter(|record| record.rendered == rendered)
            .map(|record| record.text.clone())
    }

    /// Drop a child continuation. External effects remain owned by the host.
    pub(crate) fn cancel_child(&mut self, execution: ExecutionId) -> bool {
        if execution.is_main() { return false; }
        let Some(state) = self.executions.remove(&execution) else { return false; };
        // This cache is never deserialized; the removed owner is a strict subset.
        self.usage = self.usage.remove(state.private_usage()).expect("admitted child usage belongs to its runtime");
        true
    }

    #[cfg(test)]
    pub(crate) fn replace_with_callable(&mut self, callback: &Value) -> Result<(), ExecutionRuntimeError> {
        let replacement = self.spawn(callback, ExecutionMode::Interactive)?;
        let mut state = self.executions.remove(&replacement).expect("newly spawned replacement execution exists");
        state.mode = ExecutionMode::Main;
        self.executions.clear();
        self.usage = state.private_usage();
        self.executions.insert(ExecutionId::MAIN, state);
        self.text_records.clear();
        Ok(())
    }

    pub(crate) fn next_execution_handle(&self) -> u64 {
        self.next_execution
    }

    pub(crate) fn spawn(&mut self, closure: &Value, mode: ExecutionMode) -> Result<ExecutionId, ExecutionRuntimeError> {
        self.spawn_with_args(closure, Vec::new(), mode)
    }

    pub(crate) fn spawn_with_args(
        &mut self,
        closure: &Value,
        args: Vec<Value>,
        mode: ExecutionMode,
    ) -> Result<ExecutionId, ExecutionRuntimeError> {
        if mode == ExecutionMode::Main { return Err(ExecutionRuntimeError::InvalidChildMode); }
        let execution = ExecutionId(self.next_execution);
        let next_execution = self.next_execution.checked_add(1).ok_or(ExecutionRuntimeError::ExecutionIdsExhausted)?;
        let story_origin = self.current_script().or_else(|| self.entry_path()).map(str::to_owned);
        closure.admitted_bytes()?;
        let closure = self.objects.import(closure.clone())?;
        let module = match &closure {
            Value::Closure { module: Some(module), .. } | Value::Function { module: Some(module), .. } => hiraku_script::ModuleId(*module),
            _ => self.entry,
        };
        let code = self.program.modules.get(module.0 as usize).ok_or(VmError::ProgramFingerprintMismatch)?.execution_bytecode().clone();
        let vm = Vm::from_callable(code, &closure, args)?;
        let usage = self.usage.add(ExecutionUsage::vm(&vm));
        usage.validate(ExecutionUsage::shared(&self.objects, &self.globals))?;
        self.next_execution = next_execution;
        self.executions.insert(execution, ExecutionState {
            vm, module, callers: Vec::new(), initializer: None, initialization_complete: false,
            mode, paused: false, story_origin, scope_returns: BTreeMap::new(), scoped_native: None,
            scope_exit: None, scope_exit_bytes: 0,
        });
        self.usage = usage;
        Ok(execution)
    }








    pub(crate) fn resume(&mut self, execution: ExecutionId, value: Value) -> Result<(), ExecutionRuntimeError> {
        let shared = ExecutionUsage::shared(&self.objects, &self.globals);
        let state = self.executions.get_mut(&execution).ok_or(ExecutionRuntimeError::UnknownExecution(execution))?;
        if let Some(scope) = state.scoped_native {
            self.objects.validate_roots(std::iter::once(&value))?;
            let bytes = value.admitted_bytes()?;
            let usage = self.usage.add(ExecutionUsage::payload(bytes));
            usage.validate(shared)?;
            state.scoped_native = None;
            state.scope_exit = Some((scope, value));
            state.scope_exit_bytes = bytes;
            self.usage = usage;
            return Ok(());
        }
        let vm = &mut state.vm;
        if !matches!(vm.status(), VmStatus::WaitingForHost) { return Err(VmError::NotWaitingForHost.into()); }
        let outer = self.usage.remove(ExecutionUsage::vm(vm))?;
        vm.swap_objects(&mut self.objects);
        vm.swap_globals(&mut self.globals);
        let result = outer.admit_outer(vm).and_then(|()| vm.resume(value));
        vm.swap_objects(&mut self.objects);
        vm.swap_globals(&mut self.globals);
        self.usage = outer.add(ExecutionUsage::vm(vm));
        result.map_err(Into::into)
    }

    pub(crate) fn pause(&mut self, execution: ExecutionId) -> Result<(), ExecutionRuntimeError> {
        self.executions
            .get_mut(&execution)
            .ok_or(ExecutionRuntimeError::UnknownExecution(execution))?
            .paused = true;
        Ok(())
    }

    pub(crate) fn unpause(&mut self, execution: ExecutionId) -> Result<(), ExecutionRuntimeError> {
        let state = self.executions.get_mut(&execution)
            .ok_or(ExecutionRuntimeError::UnknownExecution(execution))?;
        if !state.paused {
            return Err(VmError::NotWaitingForHost.into());
        }
        state.paused = false;
        Ok(())
    }

    pub(crate) fn is_paused(&self, execution: ExecutionId) -> bool {
        self.executions.get(&execution).is_some_and(|state| state.paused)
    }

    /// Invalidate continuations without advancing the retained main VM.
    pub(crate) fn cancel_pending_work(&mut self) {
        self.executions.retain(|id, state| {
            state.paused = true;
            state.scope_returns.clear();
            state.scoped_native = None;
            state.scope_exit = None;
            state.scope_exit_bytes = 0;
            id.is_main()
        });
        self.usage = self.executions.values().fold(ExecutionUsage::default(), |usage, state| usage.add(state.private_usage()));
    }

    pub(crate) fn object_collection_due(&self) -> bool {
        self.objects.collection_due()
    }

    pub(crate) fn mode(&self, execution: ExecutionId) -> Option<ExecutionMode> {
        self.executions.get(&execution).map(|state| state.mode)
    }

    pub(crate) fn is_waiting_for_host(&self, execution: ExecutionId) -> bool {
        self.executions
            .get(&execution)
            .is_some_and(|state| matches!(state.vm.status(), VmStatus::WaitingForHost))
    }

    pub(crate) fn set_globals(&mut self, values: BTreeMap<String, Value>) -> Result<(), ExecutionRuntimeError> {
        let mut globals = self.globals.clone();
        let mut objects = self.objects.clone();
        for (name, value) in values { globals.set_global(&name, value, &mut objects)?; }
        self.usage.validate(ExecutionUsage::shared(&objects, &globals))?;
        self.globals = globals;
        self.objects = objects;
        Ok(())
    }

    pub(crate) fn encode_ui_payload(&self, value: &Value) -> Result<crate::script::ui::UiPayload, String> {
        let value = self.objects.export(value).map_err(|error| error.to_string())?;
        let symbols = self.canonical_symbols();
        crate::script::ui::UiPayload::encode(&value, symbols)
    }

    pub(crate) fn decode_ui_payload(&self, payload: &crate::script::ui::UiPayload) -> Result<Value, String> {
        let symbols = self.canonical_symbols();
        payload.decode(symbols, &self.program)
    }

    pub(crate) fn ui_result_matches(&self, execution: ExecutionId, component: &str, value: &Value) -> bool {
        if !self.executions.contains_key(&execution) {
            return false;
        }
        let Some((module_name, fn_name)) = hiraku_ui::parse_component_ref(component) else {
            return matches!(value, Value::Unit);
        };
        let Some(module) = self
            .program
            .modules
            .iter()
            .find(|m| m.name.as_deref() == Some(module_name))
        else {
            return false;
        };
        let canonical = format!("{module_name}.{fn_name}");
        let Some(fn_idx) = module
            .bytecode
            .symbols
            .find(&canonical)
            .and_then(|symbol| module.bytecode.function_index(symbol))
            .or_else(|| {
                module
                    .bytecode
                    .symbols
                    .find(fn_name)
                    .and_then(|symbol| module.bytecode.function_index(symbol))
            })
        else {
            return false;
        };
        let sig = &module.bytecode.functions()[fn_idx].signature;
        let expected = match sig.parameters.last() {
            Some(hiraku_script::ScriptType::Struct {
                name, arguments, ..
            }) if module.bytecode.symbols.resolve(*name) == Some("Modal")
                && arguments.len() == 2 =>
            {
                arguments[1].clone()
            }
            Some(hiraku_script::ScriptType::Callable {
                contexts,
                parameters,
                ..
            }) if contexts.is_empty() => match parameters.as_slice() {
                [] => hiraku_script::ScriptType::Unit,
                [arg] => arg.clone(),
                _ => return false,
            },
            _ => hiraku_script::ScriptType::Unit,
        };
        hiraku_script::vm::exported_value_matches(value, &expected).unwrap_or(false)
    }

    pub(crate) fn is_at_entry(&self) -> bool {
        if self.executions.len() != 1 {
            return false;
        }
        let Some(main) = self.executions.get(&ExecutionId::MAIN) else {
            return false;
        };
        if main.module != self.entry
            || !main.callers.is_empty()
            || main.initializer.is_some()
            || main.initialization_complete
            || main.mode != ExecutionMode::Main
            || main.paused
            || !main.scope_returns.is_empty()
            || main.scoped_native.is_some()
            || main.scope_exit.is_some()
        {
            return false;
        }
        let snap = main.vm.snapshot();
        snap.pc == 0
            && snap.call_stack.is_empty()
            && snap.status == VmStatus::Ready
            && snap.location == hiraku_script::vm::CodeLocation::Entry
            && snap.waiting_destination.is_none()
    }

    pub(crate) fn export_entry_globals<'a>(
        &self,
        host_roots: impl IntoIterator<Item = &'a Value>,
    ) -> Result<(hiraku_script::EntryGlobals, hiraku_script::ObjectHeap), ExecutionRuntimeError> {
        let globals = self
            .globals
            .export_entry(&self.program, self.dormant_modules.clone())
            .map_err(|error| VmError::InvalidSnapshot(error.to_string()))?;
        let mut objects = self.objects.clone();
        let frame = &self.globals;
        objects.collect_with_roots(|visit| {
            frame.visit_object_roots(visit);
            for value in host_roots {
                value.visit_object_roots(visit)?;
            }
            Ok(())
        })?;
        Ok((globals, objects))
    }

    pub(crate) fn from_entry_snapshot(
        code: impl Into<crate::script::story::StoryProgram>,
        entry: &hiraku_script::EntryGlobals,
        objects: &hiraku_script::ObjectHeap,
        next_execution: u64,
    ) -> Result<Self, ExecutionEntryImportError> {
        if next_execution == 0 {
            return Err(ExecutionRuntimeError::Vm(VmError::InvalidSnapshot(
                "entry execution counter must be at least 1".into(),
            ))
            .into());
        }
        let (program, entry_module) = code
            .into()
            .link()
            .map_err(ExecutionRuntimeError::from)?;
        let linked = program.modules[entry_module.0 as usize].clone();
        let imported = GlobalFrame::import_entry(entry, objects, &program)?;
        let vm = Vm::new(linked.execution_bytecode().clone())
            .map_err(ExecutionRuntimeError::from)?;
        let usage = ExecutionUsage::vm(&vm);
        usage
            .validate(ExecutionUsage::shared(&imported.objects, &imported.frame))
            .map_err(ExecutionRuntimeError::from)?;
        let executions = BTreeMap::from([(
            ExecutionId::MAIN,
            ExecutionState {
                vm,
                module: entry_module,
                callers: Vec::new(),
                initializer: None,
                initialization_complete: false,
                mode: ExecutionMode::Main,
                paused: false,
                story_origin: None,
                scope_returns: BTreeMap::new(),
                scoped_native: None,
                scope_exit: None,
                scope_exit_bytes: 0,
            },
        )]);
        Ok(Self {
            objects: imported.objects,
            text_records: Vec::new(),
            linked,
            globals: imported.frame,
            dormant_modules: imported.dormant_modules,
            program,
            entry: entry_module,
            executions,
            next_execution,
            usage,
        })
    }

    pub(crate) fn inherit_execution_counter(&mut self, previous: &Self) {
        self.next_execution = self.next_execution.max(previous.next_execution);
    }

    pub(crate) fn transfer_globals(&mut self, previous: &Self) -> Result<(), ExecutionRuntimeError> {
        let (mut globals, objects) = previous.globals.transfer_to(&previous.objects, &previous.program, &self.program)?;
        let (active, dormant) = previous.globals.initialized_modules().iter().chain(&previous.dormant_modules)
            .cloned().partition(|name| self.program.modules.iter().any(|module| module.name.as_ref() == Some(name)));
        globals.set_initialized_modules(active);
        globals.validate_initialized_modules(&self.program)?;
        self.usage.validate(ExecutionUsage::shared(&objects, &globals))?;
        self.globals = globals;
        self.objects = objects;
        self.dormant_modules = dormant;
        Ok(())
    }

    /// Invalidates on global stores, aliased object mutations, and session restore.
    pub(crate) fn globals_revision(&self) -> GlobalRevision {
        self.globals.revision(&self.objects)
    }

    /// Exports one initialized global at an explicit host boundary.
    pub(crate) fn export_global(&self, name: &str) -> Result<Option<Value>, ExecutionRuntimeError> {
        Ok(self.globals.export_global(name, &self.objects)?)
    }

    /// Export named globals for the UI's isolated VM at a host boundary.
    pub(crate) fn export_globals(&self) -> Result<BTreeMap<String, Value>, ExecutionRuntimeError> {
        Ok(self.globals.export_globals(&self.objects)?)
    }


    pub(crate) fn collect_objects_if_due(&mut self, host_roots: &[&Value]) -> Result<(), ExecutionRuntimeError> {
        if self.objects.collection_due() {
            let executions = &self.executions;
            let globals = &self.globals;
            self.objects.collect_with_roots(|visit| {
                for state in executions.values() {
                    state.vm.visit_object_roots(visit);
                    for (_, vm) in &state.callers { vm.visit_object_roots(visit); }
                    if let Some((_, _, _, vm)) = &state.initializer { vm.visit_object_roots(visit); }
                    if let Some((_, value)) = &state.scope_exit { value.visit_object_roots(visit)?; }
                }
                globals.visit_object_roots(visit);
                for value in host_roots { value.visit_object_roots(visit)?; }
                Ok(())
            })?;
        }
        Ok(())
    }

    /// Collects all native handle `(id, type_id)` pairs and task IDs reachable
    /// from active VMs, session globals, the shared object heap, and host roots.
    pub(crate) fn collect_live_handles_and_tasks<'a>(
        &self,
        host_roots: impl IntoIterator<Item = &'a Value>,
        handles: &mut std::collections::BTreeSet<(u64, u32)>,
        tasks: &mut std::collections::BTreeSet<ExecutionId>,
    ) {
        let mut initial = Vec::new();
        for state in self.executions.values() {
            initial.extend(state.vm.object_roots());
            for (_, vm) in &state.callers {
                initial.extend(vm.object_roots());
            }
            if let Some((_, _, _, vm)) = &state.initializer {
                initial.extend(vm.object_roots());
            }
            if let Some((_, value)) = &state.scope_exit {
                initial.push(value.clone());
            }
        }
        initial.extend(self.globals.values());
        initial.extend(host_roots.into_iter().cloned());
        scan_value_graph(initial, &self.objects, handles, tasks);
    }

    pub(crate) fn collect_value_handles_and_tasks<'a>(
        &self,
        roots: impl IntoIterator<Item = &'a Value>,
        handles: &mut std::collections::BTreeSet<(u64, u32)>,
        tasks: &mut std::collections::BTreeSet<ExecutionId>,
    ) {
        let initial: Vec<Value> = roots.into_iter().cloned().collect();
        scan_value_graph(initial, &self.objects, handles, tasks);
    }

}

impl ExecutionRuntimeSnapshot {
    pub(crate) fn collect_live_handles_and_tasks<'a>(
        &self,
        host_roots: impl IntoIterator<Item = &'a Value>,
        handles: &mut std::collections::BTreeSet<(u64, u32)>,
        tasks: &mut std::collections::BTreeSet<ExecutionId>,
    ) {
        let mut initial = Vec::new();
        for state in self.executions.values() {
            initial.extend(state.vm.object_roots().cloned());
            for (_, vm) in &state.callers {
                initial.extend(vm.object_roots().cloned());
            }
            if let Some((_, _, _, vm)) = &state.initializer {
                initial.extend(vm.object_roots().cloned());
            }
            if let Some((_, value)) = &state.scope_exit {
                initial.push(value.clone());
            }
        }
        initial.extend(self.globals.object_roots().cloned());
        initial.extend(host_roots.into_iter().cloned());
        scan_value_graph(initial, &self.objects, handles, tasks);
    }

    pub(crate) fn collect_value_handles_and_tasks<'a>(
        &self,
        roots: impl IntoIterator<Item = &'a Value>,
        handles: &mut std::collections::BTreeSet<(u64, u32)>,
        tasks: &mut std::collections::BTreeSet<ExecutionId>,
    ) {
        let initial: Vec<Value> = roots.into_iter().cloned().collect();
        scan_value_graph(initial, &self.objects, handles, tasks);
    }
}

fn scan_value_graph(
    mut stack: Vec<Value>,
    heap: &hiraku_script::ObjectHeap,
    handles: &mut std::collections::BTreeSet<(u64, u32)>,
    tasks: &mut std::collections::BTreeSet<ExecutionId>,
) {
    let mut visited = std::collections::BTreeSet::new();
    while let Some(value) = stack.pop() {
        match value {
            Value::Object(id) => {
                if visited.insert(id)
                    && let Ok(inner) = heap.get(id)
                {
                    stack.push(inner);
                }
            }
            Value::Handle { type_id, id } => {
                handles.insert((id, type_id));
            }
            Value::Task(id) => {
                tasks.insert(ExecutionId(id));
            }
            Value::Optional(Some(inner)) => stack.push(*inner),
            Value::Typed { value, .. } => stack.push(*value),
            Value::Tuple(items) | Value::List(items) => stack.extend(items),
            Value::Map(entries) => stack.extend(entries.into_values()),
            Value::TextTemplate(template) => {
                stack.extend(template.captures.values().cloned());
            }
            Value::Closure {
                objects, captures, ..
            } => {
                if let Some(portable_heap) = objects {
                    scan_value_graph(captures, &portable_heap, handles, tasks);
                } else {
                    stack.extend(captures);
                }
            }
            Value::Unit
            | Value::Optional(None)
            | Value::Null
            | Value::Uninitialized
            | Value::Ellipsis
            | Value::Bool(_)
            | Value::Int(_)
            | Value::UInt(_)
            | Value::Number(_)
            | Value::Duration(_)
            | Value::String(_)
            | Value::Symbol(_)
            | Value::Selector(_)
            | Value::Module(_)
            | Value::Function { .. } => {}
        }
    }
}

#[derive(Debug, Error)]
pub(crate) enum ExecutionRuntimeError {
    #[error("HKS callable dispatch failed: {0}")]
    Callable(#[from] hiraku_script::linked_vm::LinkedVmError),
    #[error("HKS VM failed: {0}")]
    Vm(VmError),
    #[error("unknown story execution {0}")]
    UnknownExecution(ExecutionId),
    #[error("the root execution mode cannot be used for a closure")]
    InvalidChildMode,
    #[error("story execution identifiers are exhausted")]
    ExecutionIdsExhausted,
    #[error("HKS bytecode link failed: {0:?}")]
    Link(Vec<hiraku_script::LinkError>),
    #[error("HKS call references an unlinked symbol {0:?}")]
    UnlinkedCall(hiraku_script::SymbolId),
    #[error("HKS string template failed: {0}")]
    Text(#[from] hiraku_text::TextError),
}

impl From<VmError> for ExecutionRuntimeError {
    fn from(error: VmError) -> Self {
        Self::Vm(error)
    }
}

#[derive(Debug, Error)]
pub(crate) enum ExecutionEntryImportError {
    #[error(transparent)]
    Globals(#[from] hiraku_script::EntryGlobalsError),
    #[error(transparent)]
    Runtime(#[from] ExecutionRuntimeError),
}




#[cfg(test)]
mod tests;

#[cfg(test)]
mod budget_tests;

#[cfg(test)]
mod source_line_tests {
    use super::*;
    use crate::script::story::compile_story_bytecode;

    #[test]
    fn current_source_line_and_provenance_match_exact_lines_with_crlf_and_utf8() {
        let source = "\"第一行\"\r\n\r\n\"第二行 🚀\"\n\"第三行\"";
        let code = compile_story_bytecode("scene.hks", source).expect("compile fixture");
        let mut runtime = ExecutionRuntime::new(code).expect("runtime");

        let mut lines = Vec::new();
        for _ in 0..64 {
            match runtime.step().expect("step") {
                Some(ExecutionEvent::Statement { .. }) => {
                    let line = runtime
                        .current_source_line_for_execution(ExecutionId::MAIN)
                        .expect("source line");
                    let prov = runtime
                        .provenance_for_execution(ExecutionId::MAIN)
                        .expect("provenance");
                    assert_eq!(prov.line, line);
                    assert_eq!(prov.script_path, "scene.hks");
                    lines.push(line);
                }
                Some(ExecutionEvent::Completed { .. }) => break,
                _ => {}
            }
        }
        assert_eq!(lines, vec![1, 3, 4]);
    }
}
