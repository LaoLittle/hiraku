//! Platform-independent project compilation with lexical module imports,
//! dependency-first inference, and canonical library identities.
use crate::{
    BuiltinManifest, CompileError, FunctionSignature, LinkedProgram, ModuleId, Program, SymbolId,
    SymbolManifest,
};
use std::{collections::BTreeMap, sync::Arc};

mod metadata;
pub mod references;

/// Reserved segment names that cannot be used as script or folder names.
pub const RESERVED_MODULE_SEGMENTS: &[&str] = &["root", "super", "self", "id"];

/// Normalize a filesystem path segment (script stem or folder name) into its
/// module identifier segment, converting hyphens `-` to underscores `_`
/// (e.g. `b101-end` -> `b101_end`, `load-grid` -> `load_grid`), matching Cargo's
/// crate-to-module naming convention.
pub fn normalize_module_segment(segment: &str) -> String {
    segment.replace('-', "_")
}

/// Validate a single module path segment (script stem or folder name).
pub fn is_valid_module_segment(segment: &str) -> bool {
    let mut chars = segment.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// Derive a canonical dot-separated module name from a script path
/// (e.g. `ch01/adv01.hks` -> `ch01.adv01`, `scripts/b101-end.hks` -> `scripts.b101_end`,
/// `hdp://main/scripts/entry.hks` -> `scripts.entry`).
pub fn canonical_module_name(path: &str) -> Result<String, String> {
    let normalized = path.replace('\\', "/");
    let stripped = if let Some(rest) = normalized.strip_prefix("hdp://") {
        rest.find('/').map_or(rest, |slash| &rest[slash + 1..])
    } else if let Some(rest) = normalized.strip_prefix("memory://") {
        rest
    } else {
        normalized.as_str()
    };
    let stripped = stripped
        .trim_start_matches('/')
        .trim_start_matches("./");
    let without_ext = stripped.strip_suffix(".hks").unwrap_or(stripped);
    if without_ext.is_empty() {
        return Err(format!("empty script path `{path}`"));
    }
    let mut segments = Vec::new();
    for (index, raw_segment) in without_ext.split('/').enumerate() {
        let segment = normalize_module_segment(raw_segment);
        if !is_valid_module_segment(&segment) {
            return Err(format!(
                "invalid module segment `{raw_segment}` in `{path}`; script and folder names must be valid identifiers (letters, digits, `_`, `-`, not starting with a digit)"
            ));
        }
        if RESERVED_MODULE_SEGMENTS.contains(&segment.as_str()) {
            return Err(format!(
                "reserved name `{raw_segment}` cannot be used as a script or folder name in `{path}`"
            ));
        }
        if index == 0 && segment == "intrinsics" {
            return Err(format!(
                "module prefix `intrinsics` is reserved for compiler intrinsics in `{path}`"
            ));
        }
        segments.push(segment);
    }
    Ok(segments.join("."))
}

pub(crate) use metadata::Budget;
mod origins;
pub use origins::TypeOrigins;
mod visibility;
pub(crate) use visibility::{CallSpecView, FunctionView, GlobalView};

#[derive(Clone, Debug)]
pub struct ScriptSource {
    pub path: String,
    pub namespace: Option<String>,
    pub source: String,
}

#[derive(Clone, Debug, Default)]
pub struct ProjectInterface {
    pub(crate) receiver_functions: Arc<std::collections::BTreeSet<SymbolId>>,
    pub(crate) types: Arc<BTreeMap<String, Arc<crate::Stmt>>>,
    pub(crate) nominal_origins: Arc<BTreeMap<String, String>>,
    // Source attributes travel alongside signatures without changing the runtime ABI.
    pub(crate) must_use_functions: Arc<std::collections::BTreeSet<SymbolId>>,
    pub(crate) statement_hooks: Arc<std::collections::BTreeSet<SymbolId>>,
    pub(crate) type_parameters: Arc<BTreeMap<SymbolId, Arc<[SymbolId]>>>,
    pub(crate) symbols: SymbolManifest,
    pub(crate) functions: Arc<BTreeMap<SymbolId, Arc<FunctionSignature>>>,
    pub(crate) call_specs: Arc<BTreeMap<SymbolId, Arc<crate::call_binding::FunctionCallSpec>>>,
    pub(crate) struct_constructions:
        Arc<BTreeMap<String, Arc<crate::call_binding::StructConstructionSpec>>>,
    pub(crate) globals: Arc<BTreeMap<Arc<str>, Arc<(crate::ScriptType, bool)>>>,
    pub(crate) namespaces: Arc<BTreeMap<String, usize>>,
    pub(crate) unqualified_globals: Arc<std::collections::BTreeSet<Arc<str>>>,
    pub(crate) require_text_ids: bool,
    visibility: Option<Arc<visibility::ModuleVisibility>>,
}

#[derive(Clone, Debug)]
pub struct CompiledProject {
    pub paths: BTreeMap<String, ModuleId>,
    /// Canonical dot-separated module name (e.g. `ch01.adv01`) -> `ModuleId`.
    pub modules: BTreeMap<String, ModuleId>,
    pub program: LinkedProgram,
    /// Nominal declaration provenance, scoped to each compiled module.
    /// Libraries use declared module names; bare scripts use source paths.
    pub type_origins: BTreeMap<ModuleId, TypeOrigins>,
}

impl CompiledProject {
    /// Resolve a script definition's contract without exporting native
    /// capabilities or assuming another program uses the same SymbolIds.
    pub fn function_contract(
        &self,
        module: ModuleId,
        symbol: SymbolId,
    ) -> Result<crate::contract::FunctionContract, crate::contract::ContractError> {
        use crate::contract::{ContractError, FunctionContract};
        let bytecode = &self
            .program
            .modules
            .get(module.0 as usize)
            .ok_or(ContractError::MissingModule(module))?
            .bytecode;
        let signature = &bytecode
            .functions
            .iter()
            .find(|function| function.name == symbol)
            .ok_or(ContractError::MissingFunction { module, symbol })?
            .signature;
        let origins = self
            .type_origins
            .get(&module)
            .ok_or(ContractError::MissingModule(module))?;
        FunctionContract::new(signature, &bytecode.symbols, origins)
    }
}

#[derive(Clone, Debug)]
pub struct ProjectError {
    pub path: String,
    pub error: CompileError,
}

/// Host-owned grants for exact source paths. Never loaded from script metadata
/// or snapshots; the embedding must authenticate its library sources first.
#[derive(Clone, Debug, Default)]
pub struct ProjectLinkPolicy {
    grants: BTreeMap<String, std::collections::BTreeSet<String>>,
    require_text_ids: bool,
}

impl ProjectLinkPolicy {
    pub fn grant(&mut self, path: impl Into<String>, capability: impl Into<String>) {
        self.grants
            .entry(path.into())
            .or_default()
            .insert(capability.into());
    }

    /// Reject format string interpolation where translatable text is expected.
    /// `${...}` where translatable text is expected.
    pub fn require_text_ids(&mut self, required: bool) {
        self.require_text_ids = required;
    }
}

impl ProjectInterface {
    /// Compile an independent library with an existing module's symbol identities.
    /// This imports no functions and grants no native capabilities.
    pub fn with_symbols(symbols: SymbolManifest) -> Self {
        Self {
            symbols,
            ..Self::default()
        }
    }
}

pub fn compile_project_with_policy(
    sources: Vec<ScriptSource>,
    natives: &BuiltinManifest,
    policy: &ProjectLinkPolicy,
) -> Result<CompiledProject, Vec<ProjectError>> {
    compile_project_impl(sources, natives, None, Some(policy))
}

/// Combines an embedding's trusted HIR pass with its normal linker capability
/// policy. The pass is not a script capability and does not grant one.
pub fn compile_project_with_policy_and_hir_pass(
    sources: Vec<ScriptSource>,
    natives: &BuiltinManifest,
    policy: &ProjectLinkPolicy,
    pass: &mut dyn crate::hir::HirPass,
) -> Result<CompiledProject, Vec<ProjectError>> {
    compile_project_impl(sources, natives, Some(pass), Some(policy))
}

pub fn compile_project(
    sources: Vec<ScriptSource>,
    natives: &BuiltinManifest,
) -> Result<CompiledProject, Vec<ProjectError>> {
    compile_project_impl(sources, natives, None, None)
}

pub fn compile_project_with_hir_pass(
    sources: Vec<ScriptSource>,
    natives: &BuiltinManifest,
    pass: &mut dyn crate::hir::HirPass,
) -> Result<CompiledProject, Vec<ProjectError>> {
    compile_project_impl(sources, natives, Some(pass), None)
}

/// Summary of which modules executed [`crate::vm::compile_with_hir_pass`] vs reused cached
/// [`crate::Bytecode`] during [`compile_project_incremental`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IncrementalCompileReport {
    /// Module paths that executed full HIR/MIR/register-codegen compilation in this build.
    pub compiled_modules: Vec<String>,
    /// Module paths whose cached bytecode & inferred exports were reused without running
    /// [`crate::vm::compile_with_hir_pass`].
    pub cached_modules: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ModuleCompileCacheKey {
    namespace: Option<String>,
    source_hash: u64,
    natives_hash: u64,
    natives_call_interface_hash: u64,
    require_text_ids: bool,
    dependency_fingerprints: Vec<(String, [u8; 32])>,
}

#[derive(Clone, Debug)]
struct CachedModuleArtifact {
    key: ModuleCompileCacheKey,
    inferred_exports_fp: [u8; 32],
    artifact_symbols: SymbolManifest,
    inferred_globals: Vec<(Arc<str>, crate::ScriptType, bool)>,
    inferred_functions: Vec<(String, FunctionSignature)>,
    module_text_ids: Vec<(String, String, Option<crate::Span>)>,
    bytecode: crate::Bytecode,
}

/// Stateful per-module bytecode & export-interface cache for selective incremental project
/// compilation (§13 `#9`).
///
/// Reuses a module's compiled [`crate::Bytecode`] (genuinely skipping
/// [`crate::vm::compile_with_hir_pass`]) whenever its own `source_hash` and the effective call
/// interfaces (`FunctionSignature`, `FunctionCallSpec` parameter labels & `= const` defaults,
/// nominal types & `StructConstructionSpec` field defaults, and inferred exported types) of all
/// transitive dependencies are unchanged — while automatically invalidating and recompiling caller
/// modules when an imported `= const` default changes!
#[derive(Clone, Debug, Default)]
pub struct IncrementalProjectCache {
    entries: BTreeMap<String, CachedModuleArtifact>,
    compile_counts: BTreeMap<String, usize>,
}

impl IncrementalProjectCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.compile_counts.clear();
    }

    /// Total number of times [`crate::vm::compile_with_hir_pass`] actually ran for `path`
    /// across incremental builds using this cache instance.
    pub fn compile_count(&self, path: &str) -> usize {
        self.compile_counts.get(path).copied().unwrap_or(0)
    }

    /// Total module compilations executed across all paths in this cache instance.
    pub fn total_compilations(&self) -> usize {
        self.compile_counts.values().copied().sum()
    }
}

/// Compiles `sources` selectively using `cache`, skipping [`crate::vm::compile_with_hir_pass`]
/// for clean modules whose own source and transitive dependency call interfaces are unchanged.
pub fn compile_project_incremental(
    sources: Vec<ScriptSource>,
    natives: &BuiltinManifest,
    cache: &mut IncrementalProjectCache,
) -> Result<(CompiledProject, IncrementalCompileReport), Vec<ProjectError>> {
    compile_project_incremental_impl(sources, natives, None, None, Some(cache))
}

/// Policy-aware variant of [`compile_project_incremental`].
pub fn compile_project_incremental_with_policy(
    sources: Vec<ScriptSource>,
    natives: &BuiltinManifest,
    policy: &ProjectLinkPolicy,
    cache: &mut IncrementalProjectCache,
) -> Result<(CompiledProject, IncrementalCompileReport), Vec<ProjectError>> {
    compile_project_incremental_impl(sources, natives, None, Some(policy), Some(cache))
}

/// Declaration-only project metadata. Bodies are neither typed nor executed.
#[derive(Clone, Debug)]
pub struct ProjectMetadata {
    modules: BTreeMap<String, DeclarationMetadata>,
}

#[derive(Clone, Debug)]
pub(crate) struct DeclarationMetadata {
    pub symbols: SymbolManifest,
    pub functions: BTreeMap<String, FunctionSignature>,
    pub call_specs: BTreeMap<String, Arc<crate::call_binding::FunctionCallSpec>>,
    pub types: BTreeMap<String, crate::ScriptType>,
    pub struct_constructions: BTreeMap<String, Arc<crate::call_binding::StructConstructionSpec>>,
    pub origins: TypeOrigins,
}

impl ProjectMetadata {
    pub fn function_signature(&self, path: &str, name: &str) -> Option<&FunctionSignature> {
        self.modules.get(path)?.functions.get(name)
    }

    pub fn function_call_spec(
        &self,
        path: &str,
        name: &str,
    ) -> Option<&crate::call_binding::FunctionCallSpec> {
        self.modules.get(path)?.call_specs.get(name).map(Arc::as_ref)
    }

    pub fn struct_construction_spec(
        &self,
        path: &str,
        name: &str,
    ) -> Option<&crate::call_binding::StructConstructionSpec> {
        self.modules
            .get(path)?
            .struct_constructions
            .get(name)
            .map(Arc::as_ref)
    }

    /// Deterministic fingerprint of a module's public/declared call interface,
    /// including parameter labels, constant parameter defaults, and nominal
    /// struct field defaults, so changing a default value in module A invalidates
    /// downstream callers in module B.
    pub fn module_call_interface_fingerprint(
        &self,
        path: &str,
    ) -> Option<crate::ProgramFingerprint> {
        let module = self.modules.get(path)?;
        crate::fingerprint::fingerprint(&(
            &module.functions,
            &module.call_specs,
            &module.types,
            &module.struct_constructions,
        ))
        .ok()
    }

    pub fn type_signature(&self, path: &str, name: &str) -> Option<&crate::ScriptType> {
        self.modules.get(path)?.types.get(name)
    }

    pub fn function_contract(
        &self,
        path: &str,
        name: &str,
    ) -> Result<crate::contract::FunctionContract, crate::contract::ContractError> {
        let module = self
            .modules
            .get(path)
            .ok_or_else(|| crate::contract::ContractError::MissingDeclaration(path.into()))?;
        let signature = module
            .functions
            .get(name)
            .ok_or_else(|| crate::contract::ContractError::MissingDeclaration(name.into()))?;
        crate::contract::FunctionContract::new(signature, &module.symbols, &module.origins)
    }

    /// Export annotated inputs with a separately declared result in the same
    /// module's symbol space, without typing the function implementation.
    pub fn function_contract_with_result(
        &self,
        path: &str,
        function: &str,
        result: &str,
    ) -> Result<crate::contract::FunctionContract, crate::contract::ContractError> {
        let module = self
            .modules
            .get(path)
            .ok_or_else(|| crate::contract::ContractError::MissingDeclaration(path.into()))?;
        let mut signature = module
            .functions
            .get(function)
            .ok_or_else(|| crate::contract::ContractError::MissingDeclaration(function.into()))?
            .clone();
        signature.result = module
            .types
            .get(result)
            .ok_or_else(|| crate::contract::ContractError::MissingDeclaration(result.into()))?
            .clone();
        crate::contract::FunctionContract::new(&signature, &module.symbols, &module.origins)
    }

    /// A zero-parameter signature whose result is the annotated declaration.
    pub fn type_contract(
        &self,
        path: &str,
        name: &str,
    ) -> Result<crate::contract::FunctionContract, crate::contract::ContractError> {
        let module = self
            .modules
            .get(path)
            .ok_or_else(|| crate::contract::ContractError::MissingDeclaration(path.into()))?;
        let result = module
            .types
            .get(name)
            .ok_or_else(|| crate::contract::ContractError::MissingDeclaration(name.into()))?
            .clone();
        crate::contract::FunctionContract::new(
            &FunctionSignature {
                receiver: None,
                parameters: vec![],
                variadic: None,
                result,
                auto_bounds: Vec::new(),
            },
            &module.symbols,
            &module.origins,
        )
    }

    pub fn symbols(&self, path: &str) -> Option<&SymbolManifest> {
        Some(&self.modules.get(path)?.symbols)
    }
    pub fn type_origins(&self, path: &str) -> Option<&TypeOrigins> {
        Some(&self.modules.get(path)?.origins)
    }
}

pub fn resolve_project_metadata(
    sources: &[ScriptSource],
    natives: &BuiltinManifest,
) -> Result<ProjectMetadata, Vec<ProjectError>> {
    resolve_project_metadata_borrowed(sources, natives)
}

/// Resolve a selection from a shared source snapshot without copying its text.
pub fn resolve_project_metadata_borrowed<S: std::borrow::Borrow<ScriptSource>>(
    sources: &[S],
    natives: &BuiltinManifest,
) -> Result<ProjectMetadata, Vec<ProjectError>> {
    let mut prepared = prepare_project(sources, natives)?;
    let mut budget = prepared.budget;
    let base = origins::shared_base(
        prepared.type_owners,
        &prepared.sources,
        &prepared.parsed,
        natives,
        &mut budget,
    )
    .map_err(|error| {
        vec![ProjectError {
            path: String::new(),
            error,
        }]
    })?;
    let mut modules = BTreeMap::new();
    let mut errors = Vec::new();
    for (source, program) in prepared.sources.iter().zip(&prepared.parsed) {
        let scoped_natives = natives.for_source(&source.path);
        let origins = TypeOrigins::for_module(base.clone(), source, program, &mut budget).map_err(
            |error| {
                vec![ProjectError {
                    path: source.path.clone(),
                    error,
                }]
            },
        )?;
        match crate::hir::resolve_declaration_metadata(
            program,
            &scoped_natives,
            &prepared.interface,
            origins,
            &mut budget,
        ) {
            Ok(mut metadata) => {
                budget.symbols(&metadata.symbols).map_err(|error| {
                    vec![ProjectError {
                        path: source.path.clone(),
                        error,
                    }]
                })?;
                prepared.interface.symbols = metadata.symbols.clone();
                metadata.symbols.discard_lookup_cache();
                budget.retain_symbols(&metadata.symbols).map_err(|error| {
                    vec![ProjectError {
                        path: source.path.clone(),
                        error,
                    }]
                })?;
                budget
                    .charge(
                        1,
                        visibility::map_growth::<String, DeclarationMetadata>(modules.len())
                            .map_err(|error| {
                                vec![ProjectError {
                                    path: source.path.clone(),
                                    error,
                                }]
                            })?
                            .saturating_add(source.path.len()),
                    )
                    .map_err(|error| {
                        vec![ProjectError {
                            path: source.path.clone(),
                            error,
                        }]
                    })?;
                modules.insert(source.path.clone(), metadata);
            }
            Err(declarations) => {
                errors.extend(declarations.into_iter().map(|error| ProjectError {
                    path: source.path.clone(),
                    error: CompileError {
                        message: error.message,
                        span: Some(error.span),
                    },
                }))
            }
        }
    }
    if errors.is_empty() {
        Ok(ProjectMetadata { modules })
    } else {
        Err(errors)
    }
}

struct ResolvedSource<'source> {
    path: String,
    namespace: Option<String>,
    explicit_namespace: bool,
    source: &'source str,
}

struct PreparedProject<'source> {
    sources: Vec<ResolvedSource<'source>>,
    parsed: Vec<Program>,
    paths: BTreeMap<String, ModuleId>,
    module_ids: BTreeMap<String, ModuleId>,
    exports: Vec<std::collections::BTreeSet<std::sync::Arc<str>>>,
    dependencies: Vec<Vec<usize>>,
    visible: Vec<std::collections::BTreeSet<std::sync::Arc<str>>>,
    interface: ProjectInterface,
    type_owners: BTreeMap<String, String>,
    function_owners: Arc<BTreeMap<SymbolId, usize>>,
    function_index: visibility::FunctionIndex,
    budget: Budget,
}

fn prepare_project<'source, S: std::borrow::Borrow<ScriptSource>>(
    sources: &'source [S],
    natives: &BuiltinManifest,
) -> Result<PreparedProject<'source>, Vec<ProjectError>> {
    if sources.len() > crate::limits::MAX_SYNTAX_NODES {
        return Err(vec![ProjectError {
            path: String::new(),
            error: CompileError {
                message: "project source count budget exceeded".into(),
                span: None,
            },
        }]);
    }
    let mut source_bytes = 0usize;
    let mut identity_bytes = 0usize;
    for source in sources {
        let source = source.borrow();
        source_bytes = source_bytes.saturating_add(source.source.len());
        identity_bytes = identity_bytes
            .saturating_add(source.path.len())
            .saturating_add(source.namespace.as_ref().map_or(0, String::len));
        if source_bytes > crate::limits::MAX_SOURCE_BYTES
            || identity_bytes > crate::limits::MAX_SOURCE_BYTES
        {
            return Err(vec![ProjectError {
                path: String::new(),
                error: CompileError {
                    message: "project source byte budget exceeded".into(),
                    span: None,
                },
            }]);
        }
    }
    let mut errors = Vec::new();
    let mut units = Vec::new();
    for original in sources {
        let original = original.borrow();
        let is_embedded = original.path.starts_with("embedded://");
        let is_synthetic = original.path.starts_with('<') && original.path.ends_with('>');
        let explicit_namespace = original.namespace.is_some();
        let derived_namespace = if let Some(ns) = &original.namespace {
            Some(ns.clone())
        } else if is_embedded || is_synthetic {
            None
        } else {
            match canonical_module_name(&original.path) {
                Ok(name) => Some(name),
                Err(message) => {
                    errors.push(ProjectError {
                        path: original.path.clone(),
                        error: CompileError {
                            message,
                            span: None,
                        },
                    });
                    None
                }
            }
        };
        let source = ResolvedSource {
            path: original.path.clone(),
            namespace: derived_namespace,
            explicit_namespace,
            source: &original.source,
        };
        match crate::parse_program(&source.source) {
            Ok(program) => {
                units.push((source, program));
            }
            Err(parse_errors) => {
                errors.extend(parse_errors.into_iter().map(|error| ProjectError {
                    path: source.path.clone(),
                    error: CompileError {
                        message: error.message,
                        span: Some(error.span),
                    },
                }))
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    // Library identity and symbol allocation must not depend on physical location.
    units.sort_by(|(a, _), (b, _)| match (&a.namespace, &b.namespace) {
        (Some(a), Some(b)) => a.cmp(b),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.path.cmp(&b.path),
    });
    let (sources, mut parsed): (Vec<_>, Vec<_>) = units.into_iter().unzip();
    for (source, program) in sources.iter().zip(&mut parsed) {
        if program.module.is_none()
            && let Some(name) = &source.namespace
        {
            program.module = Some(crate::ModuleDeclaration {
                name: name.clone(),
                span: crate::Span { start: 0, end: 0 },
            });
        }
    }
    let mut paths = BTreeMap::new();
    let mut module_ids = BTreeMap::new();
    let mut names = BTreeMap::new();
    let mut lower_names: BTreeMap<String, String> = BTreeMap::new();
    let mut folders = std::collections::BTreeSet::new();
    // Map folder prefix -> (lowercase child segment -> original child segment)
    let mut folder_children: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (index, source) in sources.iter().enumerate() {
        if paths
            .insert(source.path.clone(), ModuleId(index as u32))
            .is_some()
        {
            errors.push(ProjectError {
                path: source.path.clone(),
                error: CompileError {
                    message: "duplicate script path".into(),
                    span: None,
                },
            });
        }
        if let Some(name) = &source.namespace {
            if names.insert(name.clone(), index).is_some() {
                errors.push(ProjectError {
                    path: source.path.clone(),
                    error: CompileError {
                        message: format!("duplicate module `{name}`"),
                        span: parsed[index].module.as_ref().map(|header| header.span),
                    },
                });
            } else {
                module_ids.insert(name.clone(), ModuleId(index as u32));
                let lower = name.to_ascii_lowercase();
                if let Some(previous) = lower_names.insert(lower, name.clone()) {
                    errors.push(ProjectError {
                        path: source.path.clone(),
                        error: CompileError {
                            message: format!(
                                "module `{name}` conflicts with `{previous}` (case-insensitive collision)"
                            ),
                            span: None,
                        },
                    });
                }
            }
            if !source.path.starts_with("embedded://") {
                let parts: Vec<&str> = name.split('.').collect();
                for depth in 0..parts.len() {
                    let parent = if depth == 0 {
                        String::new()
                    } else {
                        parts[..depth].join(".")
                    };
                    if depth > 0 {
                        folders.insert(parent.clone());
                    }
                    let child = parts[depth];
                    let child_lower = child.to_ascii_lowercase();
                    let siblings = folder_children.entry(parent.clone()).or_default();
                    if let Some(existing) = siblings.get(&child_lower) {
                        if existing != child {
                            errors.push(ProjectError {
                                path: source.path.clone(),
                                error: CompileError {
                                    message: format!(
                                        "module or folder `{child}` conflicts with `{existing}` (case-insensitive collision)"
                                    ),
                                    span: None,
                                },
                            });
                        }
                    } else {
                        siblings.insert(child_lower, child.to_owned());
                    }
                }
            }
        }
    }
    // Rust 2018-style `foo.hks` + `foo/` coexistence: reject any export in `foo.hks`
    // whose name collides with a direct child module or subfolder in `foo/`.
    for (index, (source, program)) in sources.iter().zip(&parsed).enumerate() {
        let Some(mod_name) = &source.namespace else {
            continue;
        };
        if source.path.starts_with("embedded://") {
            continue;
        }
        let Some(children) = folder_children.get(mod_name) else {
            continue;
        };
        let _ = index;
        for statement in &program.statements {
            if let Some((decl_name, true)) = crate::named::declaration(statement) {
                if children.values().any(|child| child == decl_name) {
                    errors.push(ProjectError {
                        path: source.path.clone(),
                        error: CompileError {
                            message: format!(
                                "exported member `{decl_name}` in module `{mod_name}` conflicts with submodule `{mod_name}.{decl_name}`"
                            ),
                            span: Some(crate::cst::statement_span(statement)),
                        },
                    });
                }
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let namespace_bytes = sources
        .iter()
        .zip(&parsed)
        .fold(0usize, |work, (source, program)| {
            program
                .statements
                .iter()
                .filter_map(crate::named::declaration)
                .filter(|(_, exported)| *exported)
                .fold(work, |work, (name, _)| {
                    work.saturating_add(
                        name.len()
                            .saturating_add(source.namespace.as_ref().map_or(0, String::len))
                            .saturating_add(2)
                            .saturating_mul(2),
                    )
                })
        })
        .saturating_add(natives.globals().keys().fold(0usize, |work, name| {
            work.saturating_add(name.len()).saturating_add(1)
        }));
    let namespace_budget = crate::named::Budget::new(namespace_bytes).map_err(|error| {
        vec![ProjectError {
            path: String::new(),
            error,
        }]
    })?;
    let exports = sources
        .iter()
        .zip(&parsed)
        .map(|(source, program)| {
            program
                .statements
                .iter()
                .filter_map(crate::named::declaration)
                .filter(|(_, exported)| *exported)
                .map(|(name, _)| {
                    std::sync::Arc::<str>::from(
                        source
                            .namespace
                            .as_ref()
                            .map_or_else(|| name.to_owned(), |ns| format!("{ns}.{name}")),
                    )
                })
                .collect::<std::collections::BTreeSet<_>>()
        })
        .collect::<Vec<_>>();
    let mut dependencies = Vec::new();
    let mut visible = Vec::new();
    let mut native_functions: std::collections::BTreeSet<String> = natives
        .callable_name_candidates()
        .map(|(name, _)| name)
        .collect();
    for (name, _) in natives.names() {
        if let Some((owner, prop)) = name
            .split_once("::get#")
            .or_else(|| name.split_once("::set#"))
            && !owner.is_empty()
            && !prop.is_empty()
        {
            native_functions.insert(format!("{owner}.{prop}"));
        }
    }
    let mut prelude_visible: std::collections::BTreeSet<std::sync::Arc<str>> = natives
        .globals()
        .keys()
        .map(|name| std::sync::Arc::<str>::from(name.as_str()))
        .collect();
    let mut prelude_deps: Vec<usize> = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        if source.path.starts_with("embedded://") && source.namespace.is_some() {
            prelude_deps.push(index);
            prelude_visible.extend(exports[index].iter().cloned());
        }
    }
    for (index, (source, program)) in sources.iter().zip(&mut parsed).enumerate() {
        let local_prelude_deps: Vec<usize> = prelude_deps
            .iter()
            .copied()
            .filter(|&dep| dep != index)
            .collect();
        let scope = crate::named::Scope::new(
            program,
            source.namespace.as_deref(),
            &exports,
            &names,
            &folders,
            &native_functions,
            &prelude_visible,
            &local_prelude_deps,
            &namespace_budget,
        )
        .map_err(|compilation| {
            compilation
                .into_iter()
                .map(|error| ProjectError {
                    path: source.path.clone(),
                    error,
                })
                .collect::<Vec<_>>()
        })?;
        match scope.normalize(program) {
            Ok((names, imports)) => {
                visible.push(names);
                dependencies.push(imports);
            }
            Err(compilation) => {
                dependencies.push(Vec::new());
                errors.extend(compilation.into_iter().map(|error| ProjectError {
                    path: source.path.clone(),
                    error,
                }));
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut budget = Budget::new();
    budget
        .charge(
            1,
            10 * (2 * std::mem::size_of::<usize>() + std::mem::size_of::<BTreeMap<usize, usize>>()),
        )
        .map_err(|error| {
            vec![ProjectError {
                path: String::new(),
                error,
            }]
        })?;
    budget.symbols(natives.symbols()).map_err(|error| {
        vec![ProjectError {
            path: String::new(),
            error,
        }]
    })?;
    let names = Arc::new(names);
    let mut interface = ProjectInterface {
        symbols: natives.symbols().clone(),
        namespaces: names.clone(),
        ..ProjectInterface::default()
    };
    let mut type_owners = BTreeMap::new();
    for (source, program) in sources.iter().zip(&parsed) {
        for declaration in &program.statements {
            let (crate::Stmt::Struct {
                exported: true,
                name,
                span,
                ..
            }
            | crate::Stmt::Enum {
                exported: true,
                name,
                span,
                ..
            }
            | crate::Stmt::TypeAlias {
                exported: true,
                name,
                span,
                ..
            }) = declaration
            else {
                continue;
            };
            let origin = source.namespace.as_ref().unwrap_or(&source.path);
            if let Some(previous) = type_owners.get(name) {
                errors.push(ProjectError {
                    path: source.path.clone(),
                    error: CompileError {
                        message: format!(
                            "exported type `{name}` is already declared in `{previous}`"
                        ),
                        span: Some(*span),
                    },
                });
            } else {
                budget
                    .declaration(declaration)
                    .and_then(|_| {
                        budget.charge(
                            2,
                            visibility::map_growth::<String, String>(type_owners.len())?
                                .saturating_mul(2)
                                .saturating_add(
                                    name.len().saturating_add(origin.len()).saturating_mul(2),
                                ),
                        )
                    })
                    .map_err(|error| {
                        vec![ProjectError {
                            path: source.path.clone(),
                            error,
                        }]
                    })?;
                type_owners.insert(name.clone(), origin.clone());
                Arc::make_mut(&mut interface.nominal_origins).insert(name.clone(), origin.clone());
                Arc::make_mut(&mut interface.types)
                    .insert(name.clone(), Arc::new(declaration.clone()));
            }
        }
    }
    let mut function_owners = BTreeMap::new();
    let mut function_index = visibility::FunctionIndex::default();
    for (index, (source, program)) in sources.iter().zip(&parsed).enumerate() {
        let scoped_natives = natives.for_source(&source.path);
        match crate::hir::collect_project_exports(
            program,
            &scoped_natives,
            &mut interface,
            &mut budget,
        ) {
            Ok(symbols) => {
                for &symbol in &symbols {
                    budget
                        .charge(
                            1,
                            visibility::map_growth::<SymbolId, usize>(function_owners.len())
                                .map_err(|error| {
                                    vec![ProjectError {
                                        path: source.path.clone(),
                                        error,
                                    }]
                                })?,
                        )
                        .map_err(|error| {
                            vec![ProjectError {
                                path: source.path.clone(),
                                error,
                            }]
                        })?;
                    function_owners.insert(symbol, index);
                }
                function_index
                    .insert(index, source.namespace.is_none(), symbols, &mut budget)
                    .map_err(|error| {
                        vec![ProjectError {
                            path: source.path.clone(),
                            error,
                        }]
                    })?;
            }
            Err(declarations) => {
                errors.extend(declarations.into_iter().map(|error| ProjectError {
                    path: source.path.clone(),
                    error: CompileError {
                        message: error.message,
                        span: Some(error.span),
                    },
                }))
            }
        }
        budget.symbols(&interface.symbols).map_err(|error| {
            vec![ProjectError {
                path: source.path.clone(),
                error,
            }]
        })?;
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    budget
        .charge(
            1,
            2 * std::mem::size_of::<usize>() + std::mem::size_of::<BTreeMap<SymbolId, usize>>(),
        )
        .map_err(|error| {
            vec![ProjectError {
                path: String::new(),
                error,
            }]
        })?;
    Ok(PreparedProject {
        sources,
        parsed,
        paths,
        module_ids,
        exports,
        dependencies,
        visible,
        interface,
        type_owners,
        function_owners: Arc::new(function_owners),
        function_index,
        budget,
    })
}

fn compile_project_impl(
    sources: Vec<ScriptSource>,
    natives: &BuiltinManifest,
    pass: Option<&mut dyn crate::hir::HirPass>,
    policy: Option<&ProjectLinkPolicy>,
) -> Result<CompiledProject, Vec<ProjectError>> {
    compile_project_incremental_impl(sources, natives, pass, policy, None).map(|(proj, _)| proj)
}

fn compile_project_incremental_impl(
    sources: Vec<ScriptSource>,
    natives: &BuiltinManifest,
    mut pass: Option<&mut dyn crate::hir::HirPass>,
    policy: Option<&ProjectLinkPolicy>,
    mut cache: Option<&mut IncrementalProjectCache>,
) -> Result<(CompiledProject, IncrementalCompileReport), Vec<ProjectError>> {
    let mut report = IncrementalCompileReport::default();
    let PreparedProject {
        sources,
        parsed,
        paths,
        module_ids,
        mut exports,
        dependencies,
        mut visible,
        mut interface,
        type_owners,
        function_owners,
        function_index,
        mut budget,
    } = prepare_project(&sources, natives)?;
    interface.require_text_ids = policy.is_some_and(|policy| policy.require_text_ids);
    let mut text_ids = BTreeMap::new();
    let mut errors = Vec::new();
    let namespace_bytes = sources
        .len()
        .checked_mul(std::mem::size_of::<Option<String>>())
        .and_then(|bytes| {
            sources.iter().try_fold(bytes, |bytes, source| {
                bytes.checked_add(source.namespace.as_ref().map_or(0, String::len))
            })
        })
        .ok_or_else(|| {
            vec![ProjectError {
                path: String::new(),
                error: CompileError {
                    message: "project metadata byte budget exceeded".into(),
                    span: None,
                },
            }]
        })?;
    budget
        .charge(sources.len(), namespace_bytes)
        .map_err(|error| {
            vec![ProjectError {
                path: String::new(),
                error,
            }]
        })?;
    let namespaces = sources
        .iter()
        .map(|source| source.namespace.clone())
        .collect::<Vec<_>>();
    let mut require_library_init = sources
        .iter()
        .map(|source| source.explicit_namespace)
        .collect::<Vec<_>>();
    for (owner, deps) in dependencies.iter().enumerate() {
        for &dep in deps {
            if dep != owner {
                require_library_init[dep] = true;
            }
        }
    }
    let embedded_preludes: std::collections::BTreeSet<usize> = sources
        .iter()
        .enumerate()
        .filter(|(_, source)| source.path.starts_with("embedded://") && source.namespace.is_some())
        .map(|(index, _)| index)
        .collect();
    let effect_dependencies: Vec<Vec<usize>> = dependencies
        .iter()
        .map(|deps| {
            deps.iter()
                .copied()
                .filter(|dep| !embedded_preludes.contains(dep))
                .collect()
        })
        .collect();
    let (neutral, effect_errors) = crate::module_effects::analyze_with_init_requirements(
        &parsed,
        &namespaces,
        &effect_dependencies,
        &require_library_init,
        natives,
    );
    errors.extend(
        effect_errors
            .into_iter()
            .map(|(index, error)| ProjectError {
                path: sources[index].path.clone(),
                error,
            }),
    );
    let orders = initialization_orders(&dependencies, &parsed, &sources, &mut errors);
    if !errors.is_empty() {
        return Err(errors);
    }
    let module_bytes = sources
        .len()
        .checked_mul(
            std::mem::size_of::<Option<(Option<String>, crate::Bytecode)>>()
                + std::mem::size_of::<usize>()
                + std::mem::size_of::<bool>(),
        )
        .ok_or_else(|| {
            vec![ProjectError {
                path: String::new(),
                error: CompileError {
                    message: "project metadata byte budget exceeded".into(),
                    span: None,
                },
            }]
        })?;
    budget
        .charge(sources.len(), module_bytes)
        .map_err(|error| {
            vec![ProjectError {
                path: String::new(),
                error,
            }]
        })?;
    let mut compile_order = Vec::with_capacity(sources.len());
    let mut seen = vec![false; sources.len()];
    for order in &orders {
        for &index in order {
            budget.charge(1, 0).map_err(|error| {
                vec![ProjectError {
                    path: String::new(),
                    error,
                }]
            })?;
            if !seen[index] {
                seen[index] = true;
                compile_order.push(index);
            }
        }
    }
    for (index, seen) in seen.iter_mut().enumerate() {
        budget.charge(1, 0).map_err(|error| {
            vec![ProjectError {
                path: String::new(),
                error,
            }]
        })?;
        if !*seen {
            *seen = true;
            compile_order.push(index);
        }
    }
    let mut modules = vec![None; sources.len()];
    let (transitive_deps, in_mutual_cycle) = compute_transitive_deps_and_cycles(&dependencies);
    let declared_interface_fps: Vec<[u8; 32]> = if cache.is_some() {
        (0..sources.len())
            .map(|idx| {
                compute_declared_module_call_interface_fp(
                    idx,
                    &sources[idx],
                    &parsed[idx],
                    &exports[idx],
                    &function_owners,
                    &interface,
                )
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut inferred_exports_fps = vec![[0u8; 32]; sources.len()];

    for index in compile_order {
        let source = &sources[index];
        let program = &parsed[index];
        let (scoped, scoped_bytes) = interface
            .for_module(
                index,
                &dependencies[index],
                &function_index,
                std::mem::take(&mut exports[index]),
                std::mem::take(&mut visible[index]),
                &mut budget,
            )
            .map_err(|error| {
                vec![ProjectError {
                    path: source.path.clone(),
                    error,
                }]
            })?;
        // Type bodies can refer to private transitive identities, but authored access
        // has already been checked by lexical namespace resolution.
        let mut hash = blake3::Hasher::new();
        hash.update(source.namespace.as_ref().unwrap_or(&source.path).as_bytes());
        hash.update(&[0]);
        hash.update(source.source.as_bytes());
        let source_hash = u64::from_le_bytes(
            hash.finalize().as_bytes()[..8]
                .try_into()
                .expect("hash has eight bytes"),
        );
        let scoped_natives = natives.for_source(&source.path);

        let maybe_cache_key = if cache.is_some() && pass.is_none() && !in_mutual_cycle[index] {
            let dep_fps: Vec<(String, [u8; 32])> = transitive_deps[index]
                .iter()
                .map(|&dep_idx| {
                    let mut h = blake3::Hasher::new();
                    h.update(&declared_interface_fps[dep_idx]);
                    h.update(&inferred_exports_fps[dep_idx]);
                    (sources[dep_idx].path.clone(), *h.finalize().as_bytes())
                })
                .collect();
            Some(ModuleCompileCacheKey {
                namespace: source.namespace.clone(),
                source_hash,
                natives_hash: scoped_natives.hash(),
                natives_call_interface_hash: scoped_natives.call_interface_hash(),
                require_text_ids: interface.require_text_ids,
                dependency_fingerprints: dep_fps,
            })
        } else {
            None
        };

        if let (Some(cache_ref), Some(expected_key)) = (cache.as_deref(), maybe_cache_key.as_ref())
            && let Some(cached) = cache_ref
                .entries
                .get(&source.path)
                .filter(|e| &e.key == expected_key)
                .cloned()
        {
            drop(scoped);
            budget.release_bytes(scoped_bytes);

            let mut text_id_conflicts = Vec::new();
            for (tid, tsrc, tspan) in &cached.module_text_ids {
                let (owner, existing_src) = text_ids
                    .entry(tid.clone())
                    .or_insert_with(|| (source.path.clone(), tsrc.clone()));
                if existing_src != tsrc {
                    text_id_conflicts.push(ProjectError {
                        path: source.path.clone(),
                        error: CompileError {
                            message: format!(
                                "text id `{tid}` already marks different text in `{owner}`; an id may only repeat the same literal"
                            ),
                            span: *tspan,
                        },
                    });
                }
            }
            if !text_id_conflicts.is_empty() {
                errors.extend(text_id_conflicts);
                continue;
            }

            if !cached.inferred_globals.is_empty() || !cached.inferred_functions.is_empty() {
                let mut interner = crate::SymbolInterner::from_manifest(interface.symbols.clone())
                    .map_err(|error| {
                        vec![ProjectError {
                            path: source.path.clone(),
                            error: CompileError {
                                message: format!("invalid symbol manifest: {error}"),
                                span: None,
                            },
                        }]
                    })?;
                let mut remapped_globals = Vec::with_capacity(cached.inferred_globals.len());
                for (gname, gty, gmut) in &cached.inferred_globals {
                    let rty =
                        remap_script_type_symbols(gty, &cached.artifact_symbols, &mut interner);
                    remapped_globals.push((gname.clone(), Arc::new((rty, *gmut))));
                }
                let mut remapped_fns = Vec::with_capacity(cached.inferred_functions.len());
                for (fname, fsig) in &cached.inferred_functions {
                    let sym = interner.intern(fname.as_str());
                    let rsig = remap_function_signature_symbols(
                        fsig,
                        &cached.artifact_symbols,
                        &mut interner,
                    );
                    remapped_fns.push((sym, Arc::new(rsig)));
                }
                let updated_symbols = interner.manifest();
                budget.symbols(&updated_symbols).map_err(|error| {
                    vec![ProjectError {
                        path: source.path.clone(),
                        error,
                    }]
                })?;
                interface.symbols = updated_symbols;
                for (name, value) in remapped_globals {
                    interface
                        .insert_global(name, value, &mut budget)
                        .map_err(|error| {
                            vec![ProjectError {
                                path: source.path.clone(),
                                error,
                            }]
                        })?;
                }
                for (symbol, signature) in remapped_fns {
                    Arc::make_mut(&mut interface.functions).insert(symbol, signature);
                }
            }

            let mut bytecode = cached.bytecode;
            bytecode.symbols.discard_lookup_cache();
            budget.retain_symbols(&bytecode.symbols).map_err(|error| {
                vec![ProjectError {
                    path: source.path.clone(),
                    error,
                }]
            })?;
            budget
                .charge(
                    1,
                    source
                        .path
                        .len()
                        .saturating_add(source.source.len())
                        .saturating_add(source.namespace.as_ref().map_or(0, String::len)),
                )
                .map_err(|error| {
                    vec![ProjectError {
                        path: source.path.clone(),
                        error,
                    }]
                })?;
            Arc::make_mut(&mut bytecode.debug).source = Some(crate::debug::DebugSource {
                path: source.path.clone(),
                text: source.source.to_owned(),
            });
            inferred_exports_fps[index] = cached.inferred_exports_fp;
            modules[index] = Some((source.namespace.clone(), bytecode));
            report.cached_modules.push(source.path.clone());
            continue;
        }

        let (compiled, globals, functions, symbols, module_text_ids, temporary_bytes) = {
            let mut inferred = InferredExports {
                inner: pass.as_deref_mut(),
                globals: Vec::new(),
                functions: Vec::new(),
                symbols: None,
                module_text_ids: Vec::new(),
                existing: &scoped,
                owners: &function_owners,
                module: index,
                budget: &mut budget,
                temporary_bytes: 0,
                path: &source.path,
                text_ids: &mut text_ids,
            };
            if let Some(pass) = inferred.inner.as_deref_mut() {
                pass.begin_module(&source.path);
            }
            let compiled = crate::vm::compile_with_hir_pass(
                program,
                source_hash,
                &scoped_natives,
                &scoped,
                &mut inferred,
            );
            (
                compiled,
                inferred.globals,
                inferred.functions,
                inferred.symbols,
                inferred.module_text_ids,
                inferred.temporary_bytes,
            )
        };
        drop(scoped);
        budget.release_bytes(scoped_bytes);
        match compiled {
            Ok(mut bytecode) => {
                // Inference is published only after this dependency has checked.
                if let Some(symbols) = symbols {
                    budget.symbols(&symbols).map_err(|error| {
                        vec![ProjectError {
                            path: source.path.clone(),
                            error,
                        }]
                    })?;
                    interface.symbols = symbols;
                }
                let own_inferred_fp = if maybe_cache_key.is_some() {
                    hash_inferred_module_exports(&globals, &functions, &interface.symbols)
                } else {
                    [0u8; 32]
                };
                inferred_exports_fps[index] = own_inferred_fp;

                let cached_inferred_globals: Vec<(Arc<str>, crate::ScriptType, bool)> =
                    if maybe_cache_key.is_some() {
                        globals
                            .iter()
                            .map(|(n, v)| (n.clone(), v.0.clone(), v.1))
                            .collect()
                    } else {
                        Vec::new()
                    };
                let cached_inferred_fns: Vec<(String, FunctionSignature)> =
                    if maybe_cache_key.is_some() {
                        functions
                            .iter()
                            .filter_map(|(sym, sig)| {
                                interface
                                    .symbols
                                    .resolve(*sym)
                                    .map(|s| (s.to_owned(), (**sig).clone()))
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };

                for (name, value) in globals {
                    interface
                        .insert_global(name, value, &mut budget)
                        .map_err(|error| {
                            vec![ProjectError {
                                path: source.path.clone(),
                                error,
                            }]
                        })?;
                }
                for (symbol, signature) in functions {
                    Arc::make_mut(&mut interface.functions).insert(symbol, signature);
                }
                bytecode.symbols.discard_lookup_cache();
                if let Some(cache_mut) = cache.as_deref_mut() {
                    *cache_mut
                        .compile_counts
                        .entry(source.path.clone())
                        .or_insert(0) += 1;
                    if let Some(cache_key) = maybe_cache_key {
                        cache_mut.entries.insert(
                            source.path.clone(),
                            CachedModuleArtifact {
                                key: cache_key,
                                inferred_exports_fp: own_inferred_fp,
                                artifact_symbols: interface.symbols.clone(),
                                inferred_globals: cached_inferred_globals,
                                inferred_functions: cached_inferred_fns,
                                module_text_ids,
                                bytecode: bytecode.clone(),
                            },
                        );
                    }
                }
                report.compiled_modules.push(source.path.clone());
                budget.retain_symbols(&bytecode.symbols).map_err(|error| {
                    vec![ProjectError {
                        path: source.path.clone(),
                        error,
                    }]
                })?;
                budget
                    .charge(
                        1,
                        source
                            .path
                            .len()
                            .saturating_add(source.source.len())
                            .saturating_add(source.namespace.as_ref().map_or(0, String::len)),
                    )
                    .map_err(|error| {
                        vec![ProjectError {
                            path: source.path.clone(),
                            error,
                        }]
                    })?;
                Arc::make_mut(&mut bytecode.debug).source = Some(crate::debug::DebugSource {
                    path: source.path.clone(),
                    text: source.source.to_owned(),
                });
                modules[index] = Some((source.namespace.clone(), bytecode));
            }
            Err(compilation) => {
                drop(globals);
                drop(functions);
                drop(symbols);
                errors.extend(compilation.into_iter().map(|error| ProjectError {
                    path: source.path.clone(),
                    error,
                }));
            }
        }
        budget.release_bytes(temporary_bytes);
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut link_policy = crate::LinkPolicy::default();
    if let Some(policy) = policy {
        for (path, capabilities) in &policy.grants {
            let Some(module) = paths.get(path) else {
                errors.push(ProjectError {
                    path: path.clone(),
                    error: CompileError {
                        message: "capability grant refers to a missing module".into(),
                        span: None,
                    },
                });
                continue;
            };
            for capability in capabilities {
                link_policy.grant(*module, capability.clone());
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut program = crate::link_named_modules_with_policy(
        modules.into_iter().map(Option::unwrap).collect(),
        natives,
        &link_policy,
    )
    .map_err(|link_errors| {
        link_errors
            .into_iter()
            .map(|error| ProjectError {
                path: sources[error.module.0 as usize].path.clone(),
                error: CompileError {
                    message: error.message,
                    span: None,
                },
            })
            .collect::<Vec<_>>()
    })?;
    for (index, module) in std::sync::Arc::make_mut(&mut program.modules)
        .iter_mut()
        .enumerate()
    {
        module.initialization_order = orders[index]
            .iter()
            .map(|index| ModuleId(*index as u32))
            .collect::<Vec<_>>()
            .into();
        module.neutral = neutral[index];
    }
    let base = origins::shared_base(type_owners, &sources, &parsed, natives, &mut budget).map_err(
        |error| {
            vec![ProjectError {
                path: String::new(),
                error,
            }]
        },
    )?;
    let mut type_origins = BTreeMap::new();
    for (source, parsed) in sources.iter().zip(&parsed) {
        let origins = TypeOrigins::for_module(base.clone(), source, parsed, &mut budget).map_err(
            |error| {
                vec![ProjectError {
                    path: source.path.clone(),
                    error,
                }]
            },
        )?;
        budget
            .charge(
                1,
                visibility::map_growth::<ModuleId, TypeOrigins>(type_origins.len()).map_err(
                    |error| {
                        vec![ProjectError {
                            path: source.path.clone(),
                            error,
                        }]
                    },
                )?,
            )
            .map_err(|error| {
                vec![ProjectError {
                    path: source.path.clone(),
                    error,
                }]
            })?;
        type_origins.insert(paths[&source.path], origins);
    }
    Ok((
        CompiledProject {
            paths,
            modules: module_ids,
            program,
            type_origins,
        },
        report,
    ))
}

fn compute_transitive_deps_and_cycles(dependencies: &[Vec<usize>]) -> (Vec<Vec<usize>>, Vec<bool>) {
    let n = dependencies.len();
    let mut reach = Vec::with_capacity(n);
    for start in 0..n {
        let mut seen = std::collections::BTreeSet::new();
        let mut stack = dependencies[start].clone();
        while let Some(cur) = stack.pop() {
            if seen.insert(cur) {
                stack.extend(dependencies[cur].iter().copied());
            }
        }
        reach.push(seen);
    }
    let mut transitive = Vec::with_capacity(n);
    let mut in_cycle = vec![false; n];
    for idx in 0..n {
        if reach[idx].contains(&idx)
            || reach[idx]
                .iter()
                .any(|&other| other != idx && reach[other].contains(&idx))
        {
            in_cycle[idx] = true;
        }
        transitive.push(
            reach[idx]
                .iter()
                .copied()
                .filter(|&d| d != idx)
                .collect(),
        );
    }
    (transitive, in_cycle)
}

fn compute_declared_module_call_interface_fp(
    module_idx: usize,
    source: &ResolvedSource<'_>,
    program: &Program,
    own_exports: &std::collections::BTreeSet<Arc<str>>,
    function_owners: &BTreeMap<SymbolId, usize>,
    interface: &ProjectInterface,
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"hiraku/interface-fp/v2\0");
    hasher.update(b"mod_ns:");
    if let Some(ns) = &source.namespace {
        hasher.update(ns.as_bytes());
    }
    hasher.update(&[0]);

    // 1. Exported functions owned by `module_idx` (signatures, call_specs with labels & `= const`
    //    defaults, `@:mustUse`, statement hooks, receiver flags, and type parameters — excluding
    //    non-semantic UI `@:range` / `@:tooltip` metadata and function bodies!).
    let mut named_fns: Vec<(&str, SymbolId)> = function_owners
        .iter()
        .filter(|&(_, &owner)| owner == module_idx)
        .filter_map(|(&sym, _)| interface.symbols.resolve(sym).map(|n| (n, sym)))
        .collect();
    named_fns.sort_by(|a, b| a.0.cmp(b.0));
    for (fname, sym) in named_fns {
        hasher.update(b"fn:");
        hasher.update(fname.as_bytes());
        hasher.update(&[
            u8::from(interface.receiver_functions.contains(&sym)),
            u8::from(interface.must_use_functions.contains(&sym)),
            u8::from(interface.statement_hooks.contains(&sym)),
        ]);
        if let Some(tp) = interface.type_parameters.get(&sym) {
            for &tpid in tp.iter() {
                if let Some(tp_name) = interface.symbols.resolve(tpid) {
                    hasher.update(tp_name.as_bytes());
                    hasher.update(&[0]);
                }
            }
        }
        if let Some(sig) = interface.functions.get(&sym) {
            hash_canonical_function_signature(sig, &interface.symbols, &mut hasher);
        }
        if let Some(cs) = interface.call_specs.get(&sym)
            && let Ok(fp) = crate::fingerprint::fingerprint(cs.as_ref())
        {
            hasher.update(fp.0.as_bytes());
        }
    }

    // 2. Exported / module-scoped types & nominal struct construction specs (including `= const`
    //    struct field defaults while ignoring authoring-only `@:range` / `@:tooltip` attributes!).
    let ns_prefix = source.namespace.as_deref();
    for stmt in &program.statements {
        match stmt {
            crate::Stmt::Struct {
                exported,
                name,
                type_parameters,
                ty,
                ..
            } => {
                hasher.update(b"struct:");
                hasher.update(&[u8::from(*exported)]);
                hasher.update(name.as_bytes());
                for tp in type_parameters {
                    hasher.update(tp.as_bytes());
                    hasher.update(&[0]);
                }
                hash_type_expr_without_authoring_attrs(ty, &mut hasher);
                let qualified = ns_prefix
                    .map(|ns| format!("{ns}.{name}"))
                    .unwrap_or_else(|| name.clone());
                for key in [qualified.as_str(), name.as_str()] {
                    if let Some(sc) = interface.struct_constructions.get(key)
                        && let Ok(fp) = crate::fingerprint::fingerprint(sc.as_ref())
                    {
                        hasher.update(key.as_bytes());
                        hasher.update(fp.0.as_bytes());
                    }
                }
            }
            crate::Stmt::Enum {
                exported,
                name,
                type_parameters,
                variants,
                ..
            } => {
                hasher.update(b"enum:");
                hasher.update(&[u8::from(*exported)]);
                hasher.update(name.as_bytes());
                for tp in type_parameters {
                    hasher.update(tp.as_bytes());
                    hasher.update(&[0]);
                }
                for v in variants {
                    hasher.update(v.name.as_bytes());
                    hasher.update(&[0]);
                    for f in &v.fields {
                        hash_type_expr_without_authoring_attrs(f, &mut hasher);
                    }
                }
            }
            crate::Stmt::TypeAlias {
                exported,
                name,
                type_parameters,
                ty,
                ..
            } => {
                hasher.update(b"alias:");
                hasher.update(&[u8::from(*exported)]);
                hasher.update(name.as_bytes());
                for tp in type_parameters {
                    hasher.update(tp.as_bytes());
                    hasher.update(&[0]);
                }
                hash_type_expr_without_authoring_attrs(ty, &mut hasher);
            }
            crate::Stmt::Protocol {
                auto,
                name,
                type_parameters,
                associated_types,
                methods,
                ..
            } => {
                hasher.update(b"proto:");
                hasher.update(&[u8::from(*auto)]);
                hasher.update(name.as_bytes());
                for tp in type_parameters {
                    hasher.update(tp.as_bytes());
                }
                for at in associated_types {
                    hasher.update(at.as_bytes());
                }
                for m in methods {
                    if let crate::Stmt::Function {
                        name: mname,
                        parameters,
                        return_type,
                        ..
                    } = m
                    {
                        hasher.update(mname.as_bytes());
                        for p in parameters {
                            hasher.update(p.name.as_bytes());
                            if let Some(pty) = &p.ty {
                                hash_type_expr_without_authoring_attrs(pty, &mut hasher);
                            }
                        }
                        if let Some(rty) = return_type {
                            hash_type_expr_without_authoring_attrs(rty, &mut hasher);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // 3. Pre-declared exported globals in `own_exports`.
    for canonical_name in own_exports {
        hasher.update(b"glob:");
        hasher.update(canonical_name.as_bytes());
        hasher.update(&[0]);
        if let Some(g) = interface.globals.get(canonical_name.as_ref()) {
            hasher.update(&[u8::from(g.1)]);
            hash_canonical_script_type(&g.0, &interface.symbols, &mut hasher);
        }
    }

    *hasher.finalize().as_bytes()
}

fn hash_type_expr_without_authoring_attrs(ty: &crate::TypeExpr, hasher: &mut blake3::Hasher) {
    use crate::TypeExprKind::*;
    match &ty.kind {
        Unit => {
            hasher.update(b"()");
        }
        Named(n) => {
            hasher.update(b"N:");
            hasher.update(n.as_bytes());
        }
        Member { object, name } => {
            hasher.update(b"Mem:");
            hash_type_expr_without_authoring_attrs(object, hasher);
            hasher.update(b".");
            hasher.update(name.as_bytes());
        }
        Qualified { owner, protocol } => {
            hasher.update(b"Q<");
            hash_type_expr_without_authoring_attrs(owner, hasher);
            hasher.update(b" as ");
            hash_type_expr_without_authoring_attrs(protocol, hasher);
            hasher.update(b">");
        }
        Applied { name, arguments } => {
            hasher.update(b"A:");
            hasher.update(name.as_bytes());
            for a in arguments {
                hash_type_expr_without_authoring_attrs(a, hasher);
            }
        }
        Nullable(inner) => {
            hasher.update(b"?");
            hash_type_expr_without_authoring_attrs(inner, hasher);
        }
        Tuple(items) => {
            hasher.update(b"T(");
            for item in items {
                hash_type_expr_without_authoring_attrs(item, hasher);
            }
            hasher.update(b")");
        }
        List(inner) => {
            hasher.update(b"[");
            hash_type_expr_without_authoring_attrs(inner, hasher);
            hasher.update(b"]");
        }
        Record(fields) => {
            hasher.update(b"R{");
            for f in fields {
                // Intentionally ignore `f.attributes` (`@:range`, `@:tooltip`, etc.); field defaults
                // are hashed via `StructConstructionSpec`.
                hasher.update(f.name.as_bytes());
                hasher.update(b":");
                hash_type_expr_without_authoring_attrs(&f.ty, hasher);
                hasher.update(b";");
            }
            hasher.update(b"}");
        }
        Function {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            hasher.update(b"Fn(");
            hasher.update(&(contexts.len() as u64).to_le_bytes());
            hasher.update(b":");
            for c in contexts {
                hash_type_expr_without_authoring_attrs(c, hasher);
                hasher.update(b",");
            }
            hasher.update(b"|rx=");
            if let Some(rx) = receiver {
                hasher.update(b"1:");
                hash_type_expr_without_authoring_attrs(rx, hasher);
            } else {
                hasher.update(b"0");
            }
            hasher.update(b"|p=");
            hasher.update(&(parameters.len() as u64).to_le_bytes());
            hasher.update(b":");
            for p in parameters {
                hash_type_expr_without_authoring_attrs(p, hasher);
                hasher.update(b",");
            }
            hasher.update(b")->");
            hash_type_expr_without_authoring_attrs(result, hasher);
            hasher.update(b")");
        }
        Union(arms) => {
            hasher.update(b"U(");
            for arm in arms {
                hash_type_expr_without_authoring_attrs(arm, hasher);
            }
            hasher.update(b")");
        }
    }
}

fn hash_inferred_module_exports(
    globals: &[(Arc<str>, Arc<(crate::ScriptType, bool)>)],
    functions: &[(SymbolId, Arc<FunctionSignature>)],
    symbols: &SymbolManifest,
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"hiraku/inferred-exports-fp/v2\0");
    for (gname, gval) in globals {
        hasher.update(b"ig:");
        hasher.update(gname.as_bytes());
        hasher.update(&[u8::from(gval.1)]);
        hash_canonical_script_type(&gval.0, symbols, &mut hasher);
    }
    for (fsym, fsig) in functions {
        hasher.update(b"if:");
        if let Some(fname) = symbols.resolve(*fsym) {
            hasher.update(fname.as_bytes());
        }
        hash_canonical_function_signature(fsig, symbols, &mut hasher);
    }
    *hasher.finalize().as_bytes()
}

fn hash_canonical_function_signature(
    sig: &FunctionSignature,
    symbols: &SymbolManifest,
    hasher: &mut blake3::Hasher,
) {
    if let Some(rx) = &sig.receiver {
        hasher.update(b"rx:");
        hash_canonical_script_type(rx, symbols, hasher);
    }
    hasher.update(&(sig.parameters.len() as u32).to_le_bytes());
    for p in &sig.parameters {
        hash_canonical_script_type(p, symbols, hasher);
    }
    if let Some(v) = &sig.variadic {
        hasher.update(b"var:");
        hash_canonical_script_type(v, symbols, hasher);
    }
    hasher.update(b"ret:");
    hash_canonical_script_type(&sig.result, symbols, hasher);
    for (param_sym, proto) in &sig.auto_bounds {
        if let Some(pname) = symbols.resolve(*param_sym) {
            hasher.update(pname.as_bytes());
        }
        hasher.update(proto.as_bytes());
    }
}

fn hash_canonical_script_type(
    ty: &crate::ScriptType,
    symbols: &SymbolManifest,
    hasher: &mut blake3::Hasher,
) {
    use crate::ScriptType::*;
    match ty {
        Never => {
            hasher.update(b"Never");
        }
        Any => {
            hasher.update(b"Any");
        }
        Unit => {
            hasher.update(b"Unit");
        }
        Ellipsis => {
            hasher.update(b"...");
        }
        Bool => {
            hasher.update(b"Bool");
        }
        Int => {
            hasher.update(b"Int");
        }
        UInt => {
            hasher.update(b"UInt");
        }
        Float => {
            hasher.update(b"Float");
        }
        Duration => {
            hasher.update(b"Duration");
        }
        String => {
            hasher.update(b"String");
        }
        TextTemplate => {
            hasher.update(b"TextTemplate");
        }
        Symbol => {
            hasher.update(b"Symbol");
        }
        Selector => {
            hasher.update(b"Selector");
        }
        Module => {
            hasher.update(b"Module");
        }
        Function => {
            hasher.update(b"Function");
        }
        Task => {
            hasher.update(b"Task");
        }
        Tuple => {
            hasher.update(b"Tuple");
        }
        TypeParameter(sym) => {
            hasher.update(b"TP:");
            if let Some(s) = symbols.resolve(*sym) {
                hasher.update(s.as_bytes());
            }
        }
        Named(sym) => {
            hasher.update(b"Nm:");
            if let Some(s) = symbols.resolve(*sym) {
                hasher.update(s.as_bytes());
            }
        }
        Callable {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            hasher.update(b"Call(");
            hasher.update(&(contexts.len() as u64).to_le_bytes());
            hasher.update(b":");
            for c in contexts {
                hash_canonical_script_type(c, symbols, hasher);
                hasher.update(b",");
            }
            hasher.update(b"|rx=");
            if let Some(rx) = receiver {
                hasher.update(b"1:");
                hash_canonical_script_type(rx, symbols, hasher);
            } else {
                hasher.update(b"0");
            }
            hasher.update(b"|p=");
            hasher.update(&(parameters.len() as u64).to_le_bytes());
            hasher.update(b":");
            for p in parameters {
                hash_canonical_script_type(p, symbols, hasher);
                hasher.update(b",");
            }
            hasher.update(b")->");
            hash_canonical_script_type(result, symbols, hasher);
            hasher.update(b")");
        }
        TupleOf(items) => {
            hasher.update(b"Tup(");
            for i in items {
                hash_canonical_script_type(i, symbols, hasher);
            }
            hasher.update(b")");
        }
        Enum {
            name,
            arguments,
            variants,
        } => {
            hasher.update(b"En:");
            if let Some(s) = symbols.resolve(*name) {
                hasher.update(s.as_bytes());
            }
            for a in arguments {
                hash_canonical_script_type(a, symbols, hasher);
            }
            for (vname, vfields) in variants {
                hasher.update(vname.as_bytes());
                for vf in vfields {
                    hash_canonical_script_type(vf, symbols, hasher);
                }
            }
        }
        Struct {
            name,
            arguments,
            fields,
            field_order,
        } => {
            hasher.update(b"St:");
            if let Some(s) = symbols.resolve(*name) {
                hasher.update(s.as_bytes());
            }
            for a in arguments {
                hash_canonical_script_type(a, symbols, hasher);
            }
            for fo in field_order {
                hasher.update(fo.as_bytes());
            }
            for (fname, fty) in fields {
                hasher.update(fname.as_bytes());
                hash_canonical_script_type(fty, symbols, hasher);
            }
        }
        Union(arms) => {
            hasher.update(b"Un(");
            for a in arms {
                hash_canonical_script_type(a, symbols, hasher);
            }
            hasher.update(b")");
        }
        Optional(inner) => {
            hasher.update(b"Opt(");
            hash_canonical_script_type(inner, symbols, hasher);
            hasher.update(b")");
        }
        List(inner) => {
            hasher.update(b"List(");
            hash_canonical_script_type(inner, symbols, hasher);
            hasher.update(b")");
        }
        Record(fields) | PartialRecord(fields) => {
            hasher.update(if matches!(ty, PartialRecord(_)) {
                b"PRec("
            } else {
                b"Rec("
            });
            for (k, v) in fields {
                hasher.update(k.as_bytes());
                hash_canonical_script_type(v, symbols, hasher);
            }
            hasher.update(b")");
        }
        Map(k, v) => {
            hasher.update(b"Map(");
            hash_canonical_script_type(k, symbols, hasher);
            hash_canonical_script_type(v, symbols, hasher);
            hasher.update(b")");
        }
    }
}

fn remap_function_signature_symbols(
    sig: &FunctionSignature,
    from: &SymbolManifest,
    to: &mut crate::SymbolInterner,
) -> FunctionSignature {
    FunctionSignature {
        receiver: sig
            .receiver
            .as_ref()
            .map(|r| remap_script_type_symbols(r, from, to)),
        parameters: sig
            .parameters
            .iter()
            .map(|p| remap_script_type_symbols(p, from, to))
            .collect(),
        variadic: sig
            .variadic
            .as_ref()
            .map(|v| remap_script_type_symbols(v, from, to)),
        result: remap_script_type_symbols(&sig.result, from, to),
        auto_bounds: sig
            .auto_bounds
            .iter()
            .map(|(sym, proto)| {
                let mapped = from.resolve(*sym).map_or(*sym, |s| to.intern(s));
                (mapped, proto.clone())
            })
            .collect(),
    }
}

fn remap_script_type_symbols(
    ty: &crate::ScriptType,
    from: &SymbolManifest,
    to: &mut crate::SymbolInterner,
) -> crate::ScriptType {
    use crate::ScriptType::*;
    let map_sym = |sym: SymbolId, to: &mut crate::SymbolInterner| -> SymbolId {
        from.resolve(sym).map_or(sym, |s| to.intern(s))
    };
    match ty {
        TypeParameter(sym) => TypeParameter(map_sym(*sym, to)),
        Named(sym) => Named(map_sym(*sym, to)),
        Callable {
            contexts,
            receiver,
            parameters,
            result,
        } => Callable {
            contexts: contexts
                .iter()
                .map(|c| remap_script_type_symbols(c, from, to))
                .collect(),
            receiver: receiver
                .as_deref()
                .map(|r| Box::new(remap_script_type_symbols(r, from, to))),
            parameters: parameters
                .iter()
                .map(|p| remap_script_type_symbols(p, from, to))
                .collect(),
            result: Box::new(remap_script_type_symbols(result, from, to)),
        },
        TupleOf(items) => TupleOf(
            items
                .iter()
                .map(|i| remap_script_type_symbols(i, from, to))
                .collect(),
        ),
        Enum {
            name,
            arguments,
            variants,
        } => Enum {
            name: map_sym(*name, to),
            arguments: arguments
                .iter()
                .map(|a| remap_script_type_symbols(a, from, to))
                .collect(),
            variants: variants
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        v.iter()
                            .map(|f| remap_script_type_symbols(f, from, to))
                            .collect(),
                    )
                })
                .collect(),
        },
        Struct {
            name,
            arguments,
            fields,
            field_order,
        } => Struct {
            name: map_sym(*name, to),
            arguments: arguments
                .iter()
                .map(|a| remap_script_type_symbols(a, from, to))
                .collect(),
            fields: fields
                .iter()
                .map(|(k, v)| (k.clone(), remap_script_type_symbols(v, from, to)))
                .collect(),
            field_order: field_order.clone(),
        },
        Union(arms) => Union(
            arms.iter()
                .map(|a| remap_script_type_symbols(a, from, to))
                .collect(),
        ),
        Optional(inner) => Optional(Box::new(remap_script_type_symbols(inner, from, to))),
        List(inner) => List(Box::new(remap_script_type_symbols(inner, from, to))),
        Record(fields) => Record(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), remap_script_type_symbols(v, from, to)))
                .collect(),
        ),
        PartialRecord(fields) => PartialRecord(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), remap_script_type_symbols(v, from, to)))
                .collect(),
        ),
        Map(k, v) => Map(
            Box::new(remap_script_type_symbols(k, from, to)),
            Box::new(remap_script_type_symbols(v, from, to)),
        ),
        other => other.clone(),
    }
}

struct InferredExports<'borrow, 'object> {
    inner: Option<&'borrow mut (dyn crate::hir::HirPass + 'object)>,
    globals: Vec<(Arc<str>, Arc<(crate::ScriptType, bool)>)>,
    functions: Vec<(SymbolId, Arc<FunctionSignature>)>,
    symbols: Option<SymbolManifest>,
    module_text_ids: Vec<(String, String, Option<crate::Span>)>,
    existing: &'borrow ProjectInterface,
    owners: &'borrow BTreeMap<SymbolId, usize>,
    module: usize,
    budget: &'borrow mut Budget,
    temporary_bytes: usize,
    path: &'borrow str,
    /// Project-wide text id owner and text; a module checks its own duplicates while lowering.
    text_ids: &'borrow mut BTreeMap<String, (String, String)>,
}

impl crate::hir::HirPass for InferredExports<'_, '_> {
    fn run<'hir>(
        &mut self,
        arena: &'hir crate::hir::HirArena,
        program: &mut crate::hir::HirProgram<'hir>,
        manifest: &BuiltinManifest,
    ) -> Result<(), Vec<CompileError>> {
        let mut duplicates = Vec::new();
        for text in &program.texts {
            let Some(id) = text.id.as_ref() else {
                continue;
            };
            let err_span = text.id_span.or(Some(text.span));
            self.module_text_ids
                .push((id.clone(), text.source.clone(), err_span));
            let (owner, source) = self
                .text_ids
                .entry(id.clone())
                .or_insert_with(|| (self.path.to_owned(), text.source.clone()));
            if *source != text.source {
                duplicates.push(CompileError {
                    message: format!(
                        "text id `{id}` already marks different text in `{owner}`; an id may only repeat the same literal"
                    ),
                    span: err_span,
                });
            }
        }
        if !duplicates.is_empty() {
            return Err(duplicates);
        }
        if let Some(pass) = self.inner.as_deref_mut() {
            pass.run(arena, program, manifest)?;
        }
        for global in program.globals {
            if let (Some(name), Some(ty)) = (
                program.symbols.resolve(global.name),
                program.types.get(global.ty),
            ) && let Some(canonical) = self.existing.own_exports().get(name)
            {
                self.budget.charge(1, 0).map_err(|error| vec![error])?;
                if let Some(previous) = self.existing.globals.get(name) {
                    let admission = crate::hir::admit_script_type(ty).map_err(|error| {
                        vec![CompileError {
                            message: error.to_string(),
                            span: None,
                        }]
                    })?;
                    self.budget
                        .charge(admission.nodes, 0)
                        .map_err(|error| vec![error])?;
                    if previous.0 == *ty && previous.1 == global.mutable {
                        continue;
                    }
                }
                self.budget.global(name, ty).map_err(|error| vec![error])?;
                reserve_export(self.budget, &mut self.globals, &mut self.temporary_bytes)?;
                self.globals
                    .push((canonical.clone(), Arc::new((ty.clone(), global.mutable))));
            }
        }
        for function in program.functions {
            if function.exported && self.owners.get(&function.name) == Some(&self.module) {
                let result = program.types.get(function.result).expect("HIR result type");
                self.budget.charge(1, 0).map_err(|error| vec![error])?;
                if let Some(previous) = self.existing.functions.get(&function.name) {
                    let mut unchanged = previous.receiver.is_none()
                        && previous.variadic.is_none()
                        && previous.parameters.len() == function.parameters.len();
                    if unchanged {
                        for (expected, local) in previous.parameters.iter().zip(function.parameters)
                        {
                            let actual = program
                                .types
                                .get(program.locals[local.0 as usize].ty)
                                .expect("HIR local type");
                            let admission =
                                crate::hir::admit_script_type(actual).map_err(|error| {
                                    vec![CompileError {
                                        message: error.to_string(),
                                        span: None,
                                    }]
                                })?;
                            self.budget
                                .charge(admission.nodes, 0)
                                .map_err(|error| vec![error])?;
                            if expected != actual {
                                unchanged = false;
                                break;
                            }
                        }
                    }
                    if unchanged {
                        let admission = crate::hir::admit_script_type(result).map_err(|error| {
                            vec![CompileError {
                                message: error.to_string(),
                                span: None,
                            }]
                        })?;
                        self.budget
                            .charge(admission.nodes, 0)
                            .map_err(|error| vec![error])?;
                        if previous.result == *result {
                            continue;
                        }
                    }
                }
                self.budget
                    .signature_types(
                        function
                            .parameters
                            .iter()
                            .map(|local| {
                                program
                                    .types
                                    .get(program.locals[local.0 as usize].ty)
                                    .expect("HIR local type")
                            })
                            .chain(std::iter::once(result)),
                        1,
                    )
                    .map_err(|error| vec![error])?;
                reserve_export(self.budget, &mut self.functions, &mut self.temporary_bytes)?;
                self.functions.push((
                    function.name,
                    Arc::new(FunctionSignature {
                        receiver: None,
                        parameters: function
                            .parameters
                            .iter()
                            .map(|local| {
                                program
                                    .types
                                    .get(program.locals[local.0 as usize].ty)
                                    .expect("HIR local type")
                                    .clone()
                            })
                            .collect(),
                        variadic: None,
                        result: result.clone(),
                        auto_bounds: function
                            .auto_bounds
                            .iter()
                            .map(|(param, proto)| (*param, (*proto).to_owned()))
                            .collect(),
                    }),
                ));
            }
        }
        self.symbols = Some(program.symbols.clone());
        Ok(())
    }
}

fn reserve_export<T>(
    budget: &mut Budget,
    values: &mut Vec<T>,
    temporary_bytes: &mut usize,
) -> Result<(), Vec<CompileError>> {
    if values.len() < values.capacity() {
        return Ok(());
    }
    let capacity = if values.capacity() == 0 {
        4
    } else {
        values.capacity().checked_mul(2).ok_or_else(|| {
            vec![CompileError {
                message: "project metadata byte budget exceeded".into(),
                span: None,
            }]
        })?
    };
    let additional = capacity - values.capacity();
    let bytes = additional
        .checked_mul(std::mem::size_of::<T>())
        .ok_or_else(|| {
            vec![CompileError {
                message: "project metadata byte budget exceeded".into(),
                span: None,
            }]
        })?;
    budget
        .charge(values.len().saturating_add(1), bytes)
        .map_err(|error| vec![error])?;
    values.try_reserve_exact(additional).map_err(|_| {
        vec![CompileError {
            message: "project metadata allocation failed".into(),
            span: None,
        }]
    })?;
    *temporary_bytes += bytes;
    Ok(())
}

fn initialization_orders(
    dependencies: &[Vec<usize>],
    programs: &[Program],
    sources: &[ResolvedSource<'_>],
    errors: &mut Vec<ProjectError>,
) -> Vec<Vec<usize>> {
    let mut work = 0usize;
    let mut reach = Vec::with_capacity(sources.len());
    for index in 0..sources.len() {
        let mut seen = std::collections::BTreeSet::new();
        let mut pending = vec![index];
        while let Some(member) = pending.pop() {
            work += 1;
            if work > crate::limits::MAX_TYPE_WORK {
                errors.push(ProjectError {
                    path: sources[index].path.clone(),
                    error: CompileError {
                        message: "module dependency work budget exceeded".into(),
                        span: None,
                    },
                });
                return Vec::new();
            }
            if seen.insert(member) {
                pending.extend(dependencies[member].iter().copied());
            }
        }
        reach.push(seen);
    }
    let mut components = Vec::<Vec<usize>>::new();
    let mut owners = vec![usize::MAX; sources.len()];
    for index in 0..sources.len() {
        if owners[index] != usize::MAX {
            continue;
        }
        let component = reach[index]
            .iter()
            .copied()
            .filter(|other| reach[*other].contains(&index))
            .collect::<Vec<_>>();
        for &member in &component {
            owners[member] = components.len();
        }
        if component.len() > 1 || dependencies[index].contains(&index) {
            for &member in &component {
                if programs[member].statements.iter().any(|statement| {
                    matches!(
                        statement,
                        crate::Stmt::Global { value: Some(_), .. }
                            | crate::Stmt::Let { .. }
                            | crate::Stmt::LetTuple { .. }
                            | crate::Stmt::Assign { .. }
                            | crate::Stmt::Expr(_)
                            | crate::Stmt::While { .. }
                            | crate::Stmt::WhileLet { .. }
                            | crate::Stmt::Return { .. }
                    )
                }) {
                    errors.push(ProjectError { path: sources[member].path.clone(), error: CompileError { message: "module import cycle requires initialization; only declaration-only cycles are allowed".into(), span: None }});
                }
            }
        }
        components.push(component);
    }
    let mut orders = Vec::with_capacity(sources.len());
    for index in 0..sources.len() {
        let mut result = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut pending = vec![(owners[index], false)];
        while let Some((component, finish)) = pending.pop() {
            work += 1;
            if work > crate::limits::MAX_TYPE_WORK {
                errors.push(ProjectError {
                    path: sources[index].path.clone(),
                    error: CompileError {
                        message: "module dependency work budget exceeded".into(),
                        span: None,
                    },
                });
                return Vec::new();
            }
            if finish {
                result.extend(
                    components[component]
                        .iter()
                        .copied()
                        .filter(|index| sources[*index].namespace.is_some()),
                );
            } else if seen.insert(component) {
                pending.push((component, true));
                for &member in components[component].iter().rev() {
                    pending.extend(
                        dependencies[member]
                            .iter()
                            .rev()
                            .map(|&dependency| (owners[dependency], false)),
                    );
                }
            }
        }
        orders.push(result);
    }
    orders
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod text_tests;
