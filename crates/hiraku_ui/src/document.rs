use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use hiraku_script::{
    BuiltinManifest, Expr, ExprKind, LinkedProgram, LinkedVm, LinkedVmError, ModuleId, Program,
    RenderOptions, ScriptSource, ScriptType, SourceMap, Stmt, SymbolId, TypeExpr, TypeExprKind,
    Value, parse_program, render_diagnostics,
};

use crate::analysis::{CallableAccess, DocumentAnalysisCache, GlobalFieldAccess};
use crate::compiler::{FunctionRef, ModulePlan, UnitSummary};
use crate::{CompositionPlan, UiCompiler};

/// Parse a canonical UI component reference `"module.path::fn_name"` into `(module, fn_name)`.
pub fn parse_component_ref(raw: &str) -> Option<(&str, &str)> {
    let (module, func) = raw.split_once("::")?;
    (!module.is_empty() && !func.is_empty()).then_some((module, func))
}

/// Format a canonical UI component reference `"module.path::fn_name"`.
pub fn format_component_ref(module: &str, func: &str) -> String {
    format!("{module}::{func}")
}

/// Returns true if a return type annotation resolves to `UiNode`.
pub fn is_ui_node_type(ty: &TypeExpr) -> bool {
    match &ty.kind {
        TypeExprKind::Named(name) => name == "UiNode",
        _ => false,
    }
}

/// List all exported `global fn ... -> UiNode` function names in a parsed HKS program.
pub fn exported_ui_functions(program: &Program) -> Vec<String> {
    program
        .statements
        .iter()
        .filter_map(|stmt| match stmt {
            Stmt::Function {
                exported: true,
                name,
                return_type: Some(ret),
                ..
            } if is_ui_node_type(ret) => Some(name.clone()),
            _ => None,
        })
        .collect()
}

/// Returns true if a parsed HKS program exports at least one `-> UiNode` component function.
pub fn has_ui_component_exports(program: &Program) -> bool {
    !exported_ui_functions(program).is_empty()
}

/// Calling convention of a compiled UI entry function.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiEntryMode {
    /// Top-level script body (no explicit entry function).
    TopLevel,
    /// `global fn view() -> UiNode`
    NoArgs,
    /// `global fn view(props: P) -> UiNode`
    PropsOnly,
    /// `global fn modal(close: Fn(R) -> Unit) -> UiNode` or `close: Fn() -> Unit`
    Modal {
        close_takes_value: bool,
        result_is_unit: bool,
        result_is_optional: bool,
    },
    /// `global fn modal(props: P, close: Fn(R) -> Unit) -> UiNode` or `close: Fn() -> Unit`
    ModalWithProps {
        close_takes_value: bool,
        result_is_unit: bool,
        result_is_optional: bool,
    },
}

impl UiEntryMode {
    pub fn is_modal(self) -> bool {
        matches!(self, Self::Modal { .. } | Self::ModalWithProps { .. })
    }

    pub fn close_takes_value(self) -> Option<bool> {
        match self {
            Self::Modal {
                close_takes_value, ..
            }
            | Self::ModalWithProps {
                close_takes_value, ..
            } => Some(close_takes_value),
            _ => None,
        }
    }

    pub fn result_is_unit(self) -> bool {
        match self {
            Self::Modal { result_is_unit, .. } | Self::ModalWithProps { result_is_unit, .. } => {
                result_is_unit
            }
            _ => true,
        }
    }

    pub fn result_is_optional(self) -> bool {
        match self {
            Self::Modal {
                result_is_optional, ..
            }
            | Self::ModalWithProps {
                result_is_optional, ..
            } => result_is_optional,
            _ => false,
        }
    }
}

/// A reusable compiled UI document. Widget schemas and library sources belong
/// to the embedding application; this crate does not prescribe a widget set.
#[derive(Clone, Debug)]
pub struct UiDocument {
    pub program: LinkedProgram,
    pub entry: ModuleId,
    pub entry_symbol: Option<SymbolId>,
    execution_entry_symbol: Option<SymbolId>,
    pub entry_mode: UiEntryMode,
    pub owned_globals: BTreeSet<String>,
    /// Canonical declarations of reachable libraries, persisted separately from
    /// writable UI-owned state together with completed initializer names.
    pub library_globals: BTreeSet<String>,
    pub plan: CompositionPlan,
    wire_symbols: hiraku_script::SymbolManifest,
    analysis: Arc<RwLock<DocumentAnalysisCache>>,
}

/// Serializable representation of a compiled [`UiDocument`] for bytecode HDP bundles.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SerializedUiDocument {
    pub program: hiraku_script::SerializedLinkedProgram,
    pub entry: ModuleId,
    pub entry_symbol: Option<SymbolId>,
    pub execution_entry_symbol: Option<SymbolId>,
    pub entry_mode: UiEntryMode,
    pub owned_globals: BTreeSet<String>,
    pub library_globals: BTreeSet<String>,
    pub plan: CompositionPlan,
    pub wire_symbols: hiraku_script::SymbolManifest,
}

#[derive(Clone, Debug, thiserror::Error)]
#[error("{0}")]
pub struct UiCompileError(pub String);

impl UiDocument {
    pub fn to_serializable(&self, strip_source_text: bool) -> SerializedUiDocument {
        SerializedUiDocument {
            program: self.program.to_serializable(strip_source_text),
            entry: self.entry,
            entry_symbol: self.entry_symbol,
            execution_entry_symbol: self.execution_entry_symbol,
            entry_mode: self.entry_mode,
            owned_globals: self.owned_globals.clone(),
            library_globals: self.library_globals.clone(),
            plan: self.plan.clone(),
            wire_symbols: self.wire_symbols.clone(),
        }
    }

    pub fn from_serializable(
        data: SerializedUiDocument,
        native_manifest: Arc<BuiltinManifest>,
    ) -> Result<Self, String> {
        let program = LinkedProgram::from_serializable(data.program, native_manifest)?;
        let execution_entry_symbol = match data.entry_symbol {
            Some(symbol) => {
                let entry_module = program.modules.get(data.entry.0 as usize).ok_or_else(|| {
                    format!("UI entry module {} out of range", data.entry.0)
                })?;
                let index = entry_module
                    .bytecode
                    .function_index(symbol)
                    .ok_or_else(|| "UI entry function missing from bytecode".to_string())?;
                Some(
                    entry_module
                        .execution_bytecode()
                        .functions()
                        .get(index)
                        .ok_or_else(|| "UI execution entry function missing".to_string())?
                        .name,
                )
            }
            None => data.execution_entry_symbol,
        };
        Ok(Self {
            program,
            entry: data.entry,
            entry_symbol: data.entry_symbol,
            execution_entry_symbol,
            entry_mode: data.entry_mode,
            owned_globals: data.owned_globals,
            library_globals: data.library_globals,
            plan: data.plan,
            wire_symbols: data.wire_symbols,
            analysis: Arc::new(RwLock::new(DocumentAnalysisCache::default())),
        })
    }

    /// Cached exact transitive global reads/writes and native calls for a callable
    /// inside this document's linked program.
    pub fn callable_access(&self, callable: &Value) -> Arc<CallableAccess> {
        let mut cache = self
            .analysis
            .write()
            .unwrap_or_else(|error| error.into_inner());
        cache.callable_access(&self.program, callable)
    }

    /// Cached conservative module-wide global references for `owner` and its
    /// `initialization_order` dependencies (fallback for opaque callables).
    pub fn module_referenced_globals(&self, owner: u32) -> Arc<BTreeSet<String>> {
        let mut cache = self
            .analysis
            .write()
            .unwrap_or_else(|error| error.into_inner());
        cache.module_referenced_globals(&self.program, owner)
    }

    /// Cached flow-sensitive summary of how this document accesses `global_name`
    /// across all modules reachable from its entrypoint.
    pub fn global_field_access(&self, global_name: &str) -> GlobalFieldAccess {
        let mut cache = self
            .analysis
            .write()
            .unwrap_or_else(|error| error.into_inner());
        cache.global_field_access(&self.program, self.entry, global_name)
    }

    /// The execution callable value for this document's entrypoint function, if any.
    pub fn entry_callable(&self) -> Option<Value> {
        self.execution_entry_symbol.map(|symbol| Value::Function {
            module: Some(self.entry.0),
            symbol,
        })
    }
    /// Canonical wire names retaining the compiled entry's local symbol indices.
    /// The manifest is Arc-backed and cached once per compiled document.
    pub fn wire_symbols(&self) -> &hiraku_script::SymbolManifest {
        &self.wire_symbols
    }

    /// The compiled rendering-entry signature.
    pub fn entry_signature(&self) -> Option<&hiraku_script::FunctionSignature> {
        let name = self.entry_symbol?;
        let code = &self.program.modules[self.entry.0 as usize].bytecode;
        code.function_index(name)
            .map(|index| &code.functions()[index].signature)
    }

    pub fn compile(
        path: &str,
        sources: Vec<ScriptSource>,
        manifest: &BuiltinManifest,
        options: RenderOptions,
    ) -> Result<Self, UiCompileError> {
        Self::compile_function_with_policy(
            path,
            None,
            sources,
            manifest,
            options,
            &Default::default(),
        )
    }

    pub fn compile_function(
        path: &str,
        entry_function: Option<&str>,
        sources: Vec<ScriptSource>,
        manifest: &BuiltinManifest,
        options: RenderOptions,
    ) -> Result<Self, UiCompileError> {
        Self::compile_function_with_policy(
            path,
            entry_function,
            sources,
            manifest,
            options,
            &Default::default(),
        )
    }

    pub fn compile_with_policy(
        path: &str,
        sources: Vec<ScriptSource>,
        manifest: &BuiltinManifest,
        options: RenderOptions,
        policy: &hiraku_script::ProjectLinkPolicy,
    ) -> Result<Self, UiCompileError> {
        Self::compile_function_with_policy(path, None, sources, manifest, options, policy)
    }

    /// Compile a UI document (and optional exported component function) with host-owned grants.
    pub fn compile_function_with_policy(
        path: &str,
        entry_function: Option<&str>,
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
        Self::compile_function_checked_with_policy(path, entry_function, sources, manifest, policy)
            .map_err(|errors| UiCompileError(render_diagnostics(&errors, &source_map, options)))
    }

    pub fn compile_checked(
        path: &str,
        sources: Vec<ScriptSource>,
        manifest: &BuiltinManifest,
    ) -> Result<Self, Vec<hiraku_script::Diagnostic>> {
        Self::compile_function_checked_with_policy(
            path,
            None,
            sources,
            manifest,
            &Default::default(),
        )
    }

    pub fn compile_checked_with_policy(
        path: &str,
        sources: Vec<ScriptSource>,
        manifest: &BuiltinManifest,
        policy: &hiraku_script::ProjectLinkPolicy,
    ) -> Result<Self, Vec<hiraku_script::Diagnostic>> {
        Self::compile_function_checked_with_policy(path, None, sources, manifest, policy)
    }

    /// Structured diagnostics with the embedding's explicit source policy.
    pub fn compile_function_checked_with_policy(
        path: &str,
        entry_function: Option<&str>,
        sources: Vec<ScriptSource>,
        manifest: &BuiltinManifest,
        policy: &hiraku_script::ProjectLinkPolicy,
    ) -> Result<Self, Vec<hiraku_script::Diagnostic>> {
        use hiraku_script::{Diagnostic, DiagnosticLabel, SourceId};
        let entry_error = |message: String, span: Option<hiraku_script::Span>| {
            vec![
                Diagnostic::error(message)
                    .with_code("HKS-UI")
                    .with_label(DiagnosticLabel::primary(
                        SourceId::new(path),
                        span.map_or(0..0, |span| span.range()),
                    )),
            ]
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

        // Check that any explicitly requested entry function exists and is exported.
        let entry_fn_ast = if let Some(fn_name) = entry_function {
            let found = parsed.statements.iter().find_map(|stmt| match stmt {
                Stmt::Function {
                    exported,
                    name,
                    parameters,
                    body,
                    span,
                    ..
                } if name == fn_name => Some((*exported, parameters, body, *span)),
                _ => None,
            });
            match found {
                Some((false, _, _, span)) => {
                    return Err(entry_error(
                        format!("UI component function `{fn_name}` must be declared with `global fn`"),
                        Some(span),
                    ));
                }
                Some((true, params, body, span)) => Some((fn_name, params, body, span)),
                None => {
                    return Err(entry_error(
                        format!("UI component function `{fn_name}` not found in `{path}`"),
                        None,
                    ));
                }
            }
        } else {
            None
        };

        let mut compiler = UiCompiler::default();
        let project = hiraku_script::project::compile_project_with_policy_and_hir_pass(
            sources,
            manifest,
            policy,
            &mut compiler,
        )
        .map_err(|errors| {
            errors
                .into_iter()
                .map(|error| error.error.diagnostic(SourceId::new(error.path)))
                .collect::<Vec<_>>()
        })?;
        let entry = project.paths[path];
        let entry_module = &project.program.modules[entry.0 as usize];
        let module_prefix = entry_module.name.as_deref();
        let owned_globals = parsed
            .statements
            .iter()
            .filter_map(|statement| match statement {
                hiraku_script::Stmt::Global { name, .. }
                    if !manifest.globals().contains_key(name) =>
                {
                    Some(match module_prefix {
                        Some(prefix) => format!("{prefix}.{name}"),
                        None => name.clone(),
                    })
                }
                _ => None,
            })
            .collect();

        let bytecode = &entry_module.bytecode;
        let entry_symbol = entry_function
            .map(|fn_name| {
                let canonical = match module_prefix {
                    Some(prefix) => format!("{prefix}.{fn_name}"),
                    None => fn_name.to_owned(),
                };
                bytecode
                    .symbols
                    .find(&canonical)
                    .or_else(|| bytecode.symbols.find(fn_name))
                    .ok_or_else(|| {
                        entry_error(format!("UI component `{fn_name}` was not interned"), None)
                    })
            })
            .transpose()?;
        let execution_entry_symbol = entry_symbol
            .map(|symbol| {
                bytecode
                    .function_index(symbol)
                    .and_then(|index| {
                        entry_module
                            .execution_bytecode()
                            .functions()
                            .get(index)
                    })
                    .map(|function| function.name)
                    .ok_or_else(|| {
                        entry_error(
                            "UI execution entrypoint could not be mapped from its source function"
                                .into(),
                            None,
                        )
                    })
            })
            .transpose()?;

        // Determine calling convention from the compiled entry signature (using only ordinary
        // parameters after any `@:context(...)` slots) and enforce modal `close` usage safety.
        let entry_mode = if let Some(symbol) = entry_symbol {
            let func = bytecode
                .function_index(symbol)
                .map(|index| &bytecode.functions()[index])
                .ok_or_else(|| {
                    entry_error("UI component function signature missing".into(), None)
                })?;
            let mode = classify_entry_signature(&func.signature, func.context_count);
            if mode.is_modal()
                && let Some((fn_name, params, body, span)) = entry_fn_ast
                && let Some(close_param) = params.last()
                && !modal_body_can_close(body, &close_param.name)
            {
                return Err(entry_error(
                    format!(
                        "modal UI function `{fn_name}` never uses its `{}` callback (and does not navigate away via `story.goto`/`storage.load`); callers of `ui.open` would wait forever",
                        close_param.name
                    ),
                    Some(span),
                ));
            }
            mode
        } else {
            UiEntryMode::TopLevel
        };

        let mut reachable = BTreeSet::new();
        let mut pending = vec![entry];
        while let Some(id) = pending.pop() {
            if !reachable.insert(id) {
                continue;
            }
            let module = &project.program.modules[id.0 as usize];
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
            entry_error(
                "compiled UI entry is missing its type provenance".into(),
                None,
            )
        })?;
        let wire_symbols = hiraku_script::contract::wire_symbols(&bytecode.symbols, origins)
            .map_err(|error| entry_error(format!("invalid UI wire symbols: {error}"), None))?;
        Ok(Self {
            wire_symbols,
            program: project.program,
            entry,
            entry_symbol,
            execution_entry_symbol,
            entry_mode,
            owned_globals,
            library_globals,
            plan,
            analysis: Arc::new(RwLock::new(DocumentAnalysisCache::default())),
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
        } else if arguments.is_empty()
            || matches!(arguments.as_slice(), [Value::Map(fields)] if fields.is_empty())
        {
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

fn classify_close_param(ty: &ScriptType) -> Option<(bool, bool, bool)> {
    let ScriptType::Callable {
        contexts,
        receiver: None,
        parameters,
        result,
    } = ty
    else {
        return None;
    };
    if !contexts.is_empty() {
        return None;
    }
    if !matches!(result.as_ref(), ScriptType::Unit | ScriptType::Any) {
        return None;
    }
    match parameters.as_slice() {
        [] => Some((false, true, false)),
        [arg] => {
            let result_is_unit = matches!(arg, ScriptType::Unit);
            let result_is_optional = matches!(arg, ScriptType::Optional(_));
            Some((true, result_is_unit, result_is_optional))
        }
        _ => None,
    }
}

fn classify_entry_signature(
    sig: &hiraku_script::FunctionSignature,
    context_count: u8,
) -> UiEntryMode {
    let ctx_count = usize::from(context_count).min(sig.parameters.len());
    match &sig.parameters[ctx_count..] {
        [] => UiEntryMode::NoArgs,
        [single] => {
            if let Some((close_takes_value, result_is_unit, result_is_optional)) =
                classify_close_param(single)
            {
                UiEntryMode::Modal {
                    close_takes_value,
                    result_is_unit,
                    result_is_optional,
                }
            } else {
                UiEntryMode::PropsOnly
            }
        }
        [_, second] => {
            if let Some((close_takes_value, result_is_unit, result_is_optional)) =
                classify_close_param(second)
            {
                UiEntryMode::ModalWithProps {
                    close_takes_value,
                    result_is_unit,
                    result_is_optional,
                }
            } else {
                UiEntryMode::PropsOnly
            }
        }
        _ => UiEntryMode::PropsOnly,
    }
}

/// Checks whether a modal UI function body references its `close` parameter
/// or performs an explicit exit/navigation (`story.goto`, `storage.load`, `ui.close`, `app.exit`).
fn modal_body_can_close(block: &hiraku_script::Block, close_param: &str) -> bool {
    fn walk_block(block: &hiraku_script::Block, close_param: &str) -> bool {
        block
            .statements
            .iter()
            .any(|stmt| walk_stmt(stmt, close_param))
    }

    fn walk_stmt(stmt: &Stmt, close_param: &str) -> bool {
        let mut found = false;
        stmt.visit_expressions(|expr| found |= walk_expr(expr, close_param));
        if !found {
            stmt.visit_blocks(|block, _| found |= walk_block(block, close_param));
        }
        found
    }

    fn walk_expr(expr: &Expr, close_param: &str) -> bool {
        match &expr.kind {
            ExprKind::Ident(name) => name == close_param,
            ExprKind::Member { object, name } => {
                if let ExprKind::Ident(owner) = &object.kind {
                    let full = format!("{owner}.{name}");
                    if matches!(
                        full.as_str(),
                        "story.goto"
                            | "storage.load"
                            | "storage.loadAuto"
                            | "storage.loadQuick"
                            | "ui.close"
                            | "ui.complete"
                            | "app.exit"
                            | "app.quit"
                            | "app.returnToTitle"
                    ) {
                        return true;
                    }
                }
                walk_expr(object, close_param)
            }
            _ => {
                let mut found = false;
                expr.visit_operands(|operand| found |= walk_expr(operand, close_param));
                found
            }
        }
    }

    walk_block(block, close_param)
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
    #[error("a top-level UI root expects no arguments")]
    InvalidRootInput,
    #[error("{0}")]
    Vm(LinkedVmError),
}
