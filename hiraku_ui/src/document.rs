use std::collections::BTreeSet;

use hiraku_script::{
    BuiltinManifest, LinkedProgram, LinkedVm, LinkedVmError, ModuleId, RenderOptions, ScriptSource,
    SourceMap, SymbolId, Value, parse_program, render_diagnostics,
};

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
        let mut plan = compiler.plans.remove(path).unwrap_or_default();
        let mut library_globals = BTreeSet::new();
        for (dependency_path, id) in &project.paths {
            if *id == entry || !reachable.contains(id) {
                continue;
            }
            if project.program.modules[id.0 as usize].name.is_some()
                && let Some(globals) = compiler.declared_globals.get(dependency_path)
            {
                library_globals.extend(globals.iter().cloned());
            }
            let Some(dependency) = compiler.plans.get(dependency_path) else {
                continue;
            };
            plan.native_calls
                .extend(dependency.native_calls.iter().cloned());
            plan.composition_native_calls.extend(dependency.composition_native_calls.iter().cloned());
            plan.read_globals
                .extend(dependency.read_globals.iter().cloned());
            plan.structural_globals
                .extend(dependency.structural_globals.iter().cloned());
            plan.structural_paths
                .extend(dependency.structural_paths.iter().cloned());
        }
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

#[derive(Debug, thiserror::Error)]
pub enum UiInvocationError {
    #[error("a shorthand UI root requires exactly one empty record argument")]
    InvalidRootInput,
    #[error("{0}")]
    Vm(LinkedVmError),
}
