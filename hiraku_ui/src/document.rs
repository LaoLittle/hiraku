use std::collections::{BTreeMap, BTreeSet};

use hiraku_script::{
    BuiltinManifest, LinkedProgram, LinkedVm, LinkedVmError, ModuleId, RenderOptions, ScriptSource,
    SourceMap, SymbolId, Value, parse_program, render_diagnostics,
};

use crate::compiler::{FunctionRef, ModulePlan, UnitSummary};
use crate::{CompositionPlan, UiCompiler};

/// UI-exclusive sources follow the same path convention as UI entrypoints.
/// Other script sources can be shared with UI only when their modules are neutral.
pub fn is_ui_source_path(path: &str) -> bool {
    path.ends_with(".hks")
        && (path.ends_with(".ui.hks") || path.starts_with("ui/") || path.contains("/ui/"))
}

/// A reusable compiled UI document. Widget schemas and library sources belong
/// to the embedding application; this crate does not prescribe a widget set.
#[derive(Clone, Debug)]
pub struct UiDocument {
    pub program: LinkedProgram,
    pub entry: ModuleId,
    pub entry_symbol: Option<SymbolId>,
    execution_entry_symbol: Option<SymbolId>,
    pub owned_globals: BTreeSet<String>,
    /// Canonical declarations of reachable libraries, persisted separately from
    /// writable UI-owned state together with completed initializer names.
    pub library_globals: BTreeSet<String>,
    pub plan: CompositionPlan,
    call_contract: Result<hiraku_script::contract::FunctionContract, UiCompileError>,
    wire_symbols: hiraku_script::SymbolManifest,
}

#[derive(Clone, Debug, thiserror::Error)]
#[error("{0}")]
pub struct UiCompileError(pub String);

impl UiDocument {
    /// The caller-facing one-record input and source-declared `Result`.
    /// Rendering return types are independent of the boundary result.
    pub fn call_contract(
        &self,
    ) -> Result<hiraku_script::contract::FunctionContract, UiCompileError> {
        self.call_contract.clone()
    }

    /// Canonical wire names retaining the compiled entry's local symbol indices.
    /// The manifest is Arc-backed and cached once per compiled document.
    pub fn wire_symbols(&self) -> &hiraku_script::SymbolManifest {
        &self.wire_symbols
    }
    /// The compiled rendering-entry contract. Its result is the rendering
    /// function's result, not the eventual value returned by a modal UI.
    /// Nominal symbols belong to `program`; unrelated programs must not reuse them.
    pub fn entry_signature(&self) -> Option<&hiraku_script::FunctionSignature> {
        let name = self.entry_symbol?;
        let code = &self.program.modules[self.entry.0 as usize].bytecode;
        code.function_index(name).map(|index| &code.functions()[index].signature)
    }
    pub fn compile(
        path: &str,
        sources: Vec<ScriptSource>,
        manifest: &BuiltinManifest,
        options: RenderOptions,
    ) -> Result<Self, UiCompileError> {
        Self::compile_with_policy(path, sources, manifest, options, &Default::default())
    }

    /// Compile with host-owned, exact-source grants. The document never stores
    /// or derives native authority from source declarations or serialized data.
    pub fn compile_with_policy(
        path: &str,
        sources: Vec<ScriptSource>,
        manifest: &BuiltinManifest,
        options: RenderOptions,
        policy: &hiraku_script::ProjectLinkPolicy,
    ) -> Result<Self, UiCompileError> {
        let mut source_map = SourceMap::new();
        for source in &sources {
            source_map.insert(&source.path, &source.source);
        }
        if source_map
            .get(&hiraku_script::SourceId::new(path))
            .is_none()
        {
            source_map.insert(path, "");
        }
        Self::compile_checked_with_policy(path, sources, manifest, policy)
            .map_err(|errors| UiCompileError(render_diagnostics(&errors, &source_map, options)))
    }

    pub fn compile_checked(
        path: &str,
        sources: Vec<ScriptSource>,
        manifest: &BuiltinManifest,
    ) -> Result<Self, Vec<hiraku_script::Diagnostic>> {
        Self::compile_checked_with_policy(path, sources, manifest, &Default::default())
    }

    /// Structured diagnostics with the embedding's explicit source policy.
    pub fn compile_checked_with_policy(
        path: &str,
        sources: Vec<ScriptSource>,
        manifest: &BuiltinManifest,
        policy: &hiraku_script::ProjectLinkPolicy,
    ) -> Result<Self, Vec<hiraku_script::Diagnostic>> {
        use hiraku_script::{Diagnostic, DiagnosticLabel, SourceId};
        let entry_error = |message: String, span: Option<hiraku_script::Span>| {
            vec![Diagnostic::error(message).with_code("HKS-UI").with_label(
                DiagnosticLabel::primary(
                    SourceId::new(path),
                    span.map_or(0..0, |span| span.range()),
                ),
            )]
        };
        let source = sources
            .iter()
            .find(|source| source.path == path)
            .ok_or_else(|| {
                entry_error(
                    format!("UI document `{path}` is missing from the project"),
                    None,
                )
            })?;
        let parsed = parse_program(&source.source).map_err(|errors| {
            errors
                .into_iter()
                .map(|error| error.diagnostic(SourceId::new(path)))
                .collect::<Vec<_>>()
        })?;
        if source.namespace.is_some() || parsed.module.is_some() {
            return Err(entry_error(
                "a named library cannot be used as a UI entrypoint".into(),
                parsed.module.as_ref().map(|module| module.span),
            ));
        }
        let owned_globals = parsed
            .statements
            .iter()
            .filter_map(|statement| match statement {
                hiraku_script::Stmt::Global { name, .. }
                    if !manifest.globals().contains_key(name) => Some(name.clone()),
                _ => None,
            })
            .collect();
        let entries = parsed
            .statements
            .iter()
            .filter_map(|statement| {
                let hiraku_script::Stmt::Function {
                    attributes,
                    exported,
                    name,
                    ..
                } = statement
                else {
                    return None;
                };
                attributes
                    .iter()
                    .find(|attribute| attribute.name == "ui")
                    .map(|attribute| (*exported, name.clone(), attribute.span))
            })
            .collect::<Vec<_>>();
        if entries.len() > 1 {
            return Err(entry_error(
                "a UI module may declare only one `@ui` entrypoint".into(),
                Some(entries[1].2),
            ));
        }
        if entries.first().is_some_and(|(exported, _, _)| !exported) {
            return Err(entry_error(
                "the `@ui` entrypoint must be declared with `global fn`".into(),
                Some(entries[0].2),
            ));
        }
        let metadata = hiraku_script::project::resolve_project_metadata(&sources, manifest)
            .map_err(|errors| {
                errors
                    .into_iter()
                    .map(|error| error.error.diagnostic(SourceId::new(error.path)))
                    .collect::<Vec<_>>()
            })?;
        let call_contract = if let Some((_, name, span)) = entries.first() {
            let signature = metadata.function_signature(path, name).ok_or_else(|| {
                entry_error(format!("UI entrypoint `{name}` has no declaration signature"), Some(*span))
            })?;
            if signature.receiver.is_some()
                || signature.variadic.is_some()
                || !matches!(signature.parameters.as_slice(), [hiraku_script::ScriptType::Record(_)])
            {
                return Err(entry_error(
                    "the `@ui` entrypoint must accept exactly one structural record parameter".into(),
                    Some(*span),
                ));
            }
            metadata.function_contract_with_result(path, name, "Result")
        } else {
            metadata.type_signature(path, "Result")
                .ok_or_else(|| hiraku_script::contract::ContractError::MissingDeclaration("Result".into()))
                .and_then(|result| {
                    hiraku_script::contract::FunctionContract::new(
                        &hiraku_script::FunctionSignature {
                            receiver: None,
                            parameters: vec![hiraku_script::ScriptType::Record(Default::default())],
                            variadic: None,
                            result: result.clone(),
                            auto_bounds: Vec::new(),
                        },
                        metadata.symbols(path).expect("resolved UI symbols"),
                        metadata.type_origins(path).expect("resolved UI provenance"),
                    )
                })
        }
        .map_err(|error| UiCompileError(format!("invalid UI call contract: {error}")));
        let mut compiler = UiCompiler::default();
        let project =
            hiraku_script::project::compile_project_with_policy_and_hir_pass(sources, manifest, policy, &mut compiler)
                .map_err(|errors| {
                    let diagnostics = errors
                        .into_iter()
                        .map(|error| error.error.diagnostic(SourceId::new(error.path)))
                        .collect::<Vec<_>>();
                    diagnostics
                })?;
        let entry = project.paths[path];
        let ui_modules = project.paths.iter()
            .filter(|(path, _)| is_ui_source_path(path))
            .map(|(_, id)| *id)
            .collect::<BTreeSet<_>>();
        let bytecode = &project.program.modules[entry.0 as usize].bytecode;
        let entry_symbol = entries
            .first()
            .map(|(_, name, _)| {
                bytecode.symbols.find(name).ok_or_else(|| {
                    entry_error(format!("UI entrypoint `{name}` was not interned"), None)
                })
            })
            .transpose()?;
        let execution_entry_symbol = entry_symbol.map(|symbol| {
            bytecode.function_index(symbol)
                .and_then(|index| project.program.modules[entry.0 as usize].execution_bytecode().functions().get(index))
                .map(|function| function.name)
                .ok_or_else(|| entry_error("UI execution entrypoint could not be mapped from its source function".into(), None))
        }).transpose()?;
        // Imports include constants and type-only libraries, while linked calls
        // also cover implicit host prelude helpers. Ignore unrelated sources.
        let mut reachable = BTreeSet::new();
        let mut pending = vec![entry];
        while let Some(id) = pending.pop() {
            if !reachable.insert(id) {
                continue;
            }
            let module = &project.program.modules[id.0 as usize];
            if let Some(name) = &module.name
                && !module.neutral
                && !ui_modules.contains(&id)
            {
                let span = parsed.statements.iter().find_map(|statement| {
                    let hiraku_script::Stmt::Import { path, span, .. } = statement else {
                        return None;
                    };
                    let imported = path.join(".");
                    (imported == *name || imported.starts_with(&format!("{name}.")))
                        .then_some(*span)
                });
                return Err(entry_error(
                    format!("UI imports require a neutral story library; `{name}` is not neutral"),
                    span,
                ));
            }
            pending.extend(module.initialization_order.iter().copied());
            pending.extend(module.calls().values().filter_map(|target| match target {
                hiraku_script::LinkedFunction::Script { module, .. } => Some(*module),
                hiraku_script::LinkedFunction::Native(_) => None,
            }));
        }
        let mut library_globals = BTreeSet::new();
        let mut module_plans: BTreeMap<ModuleId, &ModulePlan> = BTreeMap::new();
        for (dependency_path, id) in &project.paths {
            if !reachable.contains(id) {
                continue;
            }
            if *id != entry
                && project.program.modules[id.0 as usize].name.is_some()
                && let Some(globals) = compiler.declared_globals.get(dependency_path)
            {
                library_globals.extend(globals.iter().cloned());
            }
            if let Some(module_plan) = compiler.modules.get(dependency_path) {
                module_plans.insert(*id, module_plan);
            }
        }
        let plan = build_composition_plan(
            &project.program,
            entry,
            entry_symbol.and_then(|symbol| bytecode.symbols.resolve(symbol)),
            &module_plans,
        );
        let origins = project.type_origins.get(&entry).ok_or_else(|| {
            entry_error("compiled UI entry is missing its type provenance".into(), None)
        })?;
        let wire_symbols = hiraku_script::contract::wire_symbols(&bytecode.symbols, origins)
            .map_err(|error| entry_error(format!("invalid UI wire symbols: {error}"), None))?;
        Ok(Self {
            call_contract,
            wire_symbols,
            program: project.program,
            entry,
            entry_symbol,
            execution_entry_symbol,
            owned_globals,
            library_globals,
            plan,
        })
    }

    pub fn initializer(&self) -> Result<Option<LinkedVm>, LinkedVmError> {
        self.entry_symbol
            .map(|_| LinkedVm::new(self.program.clone(), self.entry))
            .transpose()
    }

    pub fn invocation(&self, arguments: Vec<Value>) -> Result<LinkedVm, UiInvocationError> {
        let mut vm = if let Some(symbol) = self.execution_entry_symbol {
            LinkedVm::from_callable(
                self.program.clone(),
                &Value::Function {
                    module: Some(self.entry.0),
                    symbol,
                },
                arguments,
            )
        } else if matches!(arguments.as_slice(), [Value::Map(fields)] if fields.is_empty()) {
            LinkedVm::new(self.program.clone(), self.entry)
        } else {
            return Err(UiInvocationError::InvalidRootInput);
        }
        .map_err(UiInvocationError::Vm)?;
        vm.validate_invocation().map_err(UiInvocationError::Vm)?;
        vm.freeze_invocation_inputs()
            .map_err(UiInvocationError::Vm)?;
        Ok(vm)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum UnitKey {
    Entry(ModuleId),
    Function(ModuleId, usize),
}

impl UnitKey {
    fn module(self) -> ModuleId {
        match self {
            Self::Entry(module) | Self::Function(module, _) => module,
        }
    }
}

fn build_composition_plan(
    program: &LinkedProgram,
    entry: ModuleId,
    entry_function_name: Option<&str>,
    module_plans: &BTreeMap<ModuleId, &ModulePlan>,
) -> CompositionPlan {
    let mut plan = CompositionPlan::default();
    if let Some(entry_plan) = module_plans.get(&entry) {
        plan.sites = entry_plan.sites.clone();
    }
    for module_plan in module_plans.values() {
        for unit in std::iter::once(&module_plan.entry)
            .chain(module_plan.functions.iter().map(|(_, unit)| unit))
        {
            plan.native_calls.extend(unit.native_calls.iter().cloned());
            plan.read_globals.extend(unit.read_globals.iter().cloned());
        }
    }

    let unit_summary = |key: UnitKey| -> Option<&UnitSummary> {
        let module_plan = module_plans.get(&key.module())?;
        match key {
            UnitKey::Entry(_) => Some(&module_plan.entry),
            UnitKey::Function(_, index) => module_plan.functions.get(index).map(|(_, unit)| unit),
        }
    };

    let resolve_ref = |from: ModuleId, target: &FunctionRef| -> Vec<UnitKey> {
        match target {
            FunctionRef::Local(index) => vec![UnitKey::Function(from, *index)],
            FunctionRef::External(name) => {
                let module = &program.modules[from.0 as usize];
                if let Some(symbol) = module.bytecode.symbols.find(name)
                    && let Some(hiraku_script::LinkedFunction::Script {
                        module: target_module,
                        function: target_index,
                    }) = module.calls().get(&symbol)
                {
                    let target_bytecode = &program.modules[target_module.0 as usize].bytecode;
                    if let Some(target_name) = target_bytecode
                        .functions()
                        .get(*target_index as usize)
                        .and_then(|function| target_bytecode.symbols.resolve(function.name))
                        && let Some(target_plan) = module_plans.get(target_module)
                    {
                        return target_plan
                            .functions
                            .iter()
                            .enumerate()
                            .filter(|(_, (candidate, _))| candidate == target_name)
                            .map(|(index, _)| UnitKey::Function(*target_module, index))
                            .collect();
                    }
                }
                // Fallback for inlined external helpers not present in linked call tables.
                let mut resolved = Vec::new();
                for (&module_id, candidate_plan) in module_plans {
                    let module_name = program.modules[module_id.0 as usize].name.as_deref();
                    let local = module_name
                        .and_then(|prefix| name.strip_prefix(prefix))
                        .and_then(|tail| tail.strip_prefix('.'))
                        .unwrap_or(name.as_str());
                    for (index, (candidate, _)) in candidate_plan.functions.iter().enumerate() {
                        if candidate == local || candidate == name {
                            resolved.push(UnitKey::Function(module_id, index));
                        }
                    }
                }
                resolved
            }
        }
    };

    let mut structural_queue = Vec::new();
    if let Some(entry_name) = entry_function_name {
        if let Some(entry_plan) = module_plans.get(&entry) {
            for (index, (name, _)) in entry_plan.functions.iter().enumerate() {
                if name == entry_name {
                    structural_queue.push(UnitKey::Function(entry, index));
                }
            }
        }
    } else {
        structural_queue.push(UnitKey::Entry(entry));
    }

    let mut structural_visited = BTreeSet::new();
    while let Some(key) = structural_queue.pop() {
        if !structural_visited.insert(key) {
            continue;
        }
        let Some(summary) = unit_summary(key) else {
            continue;
        };
        plan.structural_globals
            .extend(summary.structural_globals.iter().cloned());
        plan.structural_paths
            .extend(summary.structural_paths.iter().cloned());
        for target in &summary.structural_calls {
            structural_queue.extend(resolve_ref(key.module(), target));
        }
        if summary.has_dynamic_structural_call
            && let Some(module_plan) = module_plans.get(&key.module())
        {
            for target in &module_plan.entry.structural_calls {
                structural_queue.extend(resolve_ref(key.module(), target));
            }
        }
    }

    let mut composition_queue: Vec<UnitKey> = structural_visited.iter().copied().collect();
    let mut composition_visited = BTreeSet::new();
    while let Some(key) = composition_queue.pop() {
        if !composition_visited.insert(key) {
            continue;
        }
        let Some(summary) = unit_summary(key) else {
            continue;
        };
        plan.composition_native_calls
            .extend(summary.composition_native_calls.iter().cloned());
        for target in summary
            .structural_calls
            .iter()
            .chain(summary.property_calls.iter())
        {
            composition_queue.extend(resolve_ref(key.module(), target));
        }
    }

    plan
}

#[derive(Debug, thiserror::Error)]
pub enum UiInvocationError {
    #[error("a shorthand UI root requires exactly one empty record argument")]
    InvalidRootInput,
    #[error("{0}")]
    Vm(LinkedVmError),
}
