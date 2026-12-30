//! Runtime linking for symbolic register bytecode calls.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::{
    SymbolId,
    runtime::{BuiltinId, BuiltinManifest},
    vm::{Bytecode, Instruction},
};

mod relocation;
use relocation::{
    relocate_execution_symbols, relocate_execution_symbols_preserving_fingerprints,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ModuleId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkedFunction {
    Native(BuiltinId),
    Script { module: ModuleId, function: u32 },
}

#[derive(Clone, Debug)]
pub struct LinkedModule {
    pub fingerprint: crate::ProgramFingerprint,
    pub id: ModuleId,
    pub bytecode: Arc<Bytecode>,
    execution_bytecode: Arc<Bytecode>,
    execution_calls: Option<BTreeMap<SymbolId, LinkedFunction>>,
    /// Local declaration symbol and its private execution symbol. Used to move
    /// retained values between independently linked entry images.
    pub(crate) private_nominals: Arc<[(SymbolId, SymbolId)]>,
    /// Includes execution coordinates, so snapshots cannot reinterpret heap IDs
    /// after the linked module set or its native symbol layout changes.
    pub execution_fingerprint: crate::ProgramFingerprint,
    /// Stable library identity; scripts have no module name.
    pub name: Option<String>,
    /// Dependency-first libraries, including this module for library entries.
    pub initialization_order: Arc<[ModuleId]>,
    pub neutral: bool,
    calls: BTreeMap<SymbolId, LinkedFunction>,
}

impl LinkedModule {
    pub fn execution_bytecode(&self) -> &Arc<Bytecode> {
        &self.execution_bytecode
    }

    pub fn resolve_execution(&self, symbol: SymbolId) -> Option<LinkedFunction> {
        self.execution_calls
            .as_ref()
            .unwrap_or(&self.calls)
            .get(&symbol)
            .copied()
    }

    pub fn snapshot_fingerprint(&self) -> crate::ProgramFingerprint {
        crate::ProgramFingerprint(format!(
            "{}:{}",
            self.fingerprint.0, self.execution_fingerprint.0
        ))
    }

    pub fn resolve(&self, symbol: SymbolId) -> Option<LinkedFunction> {
        self.calls.get(&symbol).copied()
    }

    pub fn calls(&self) -> &BTreeMap<SymbolId, LinkedFunction> {
        &self.calls
    }

    pub fn initialization_order(&self) -> &[ModuleId] {
        if self.initialization_order.is_empty() && self.name.is_some() {
            std::slice::from_ref(&self.id)
        } else {
            &self.initialization_order
        }
    }
}

pub type LinkedBytecode = LinkedModule;

#[derive(Clone, Debug)]
pub struct LinkedProgram {
    pub modules: Arc<[LinkedModule]>,
    /// Canonical session slots; module bytecode retains its original visibility.
    pub globals: Arc<crate::GlobalLayout>,
    /// Authenticated embedding metadata retained across runtime boundaries.
    /// This is never restored from a script snapshot.
    pub native_manifest: Arc<BuiltinManifest>,
}

/// Serializable representation of a [`LinkedModule`] for precompiled bytecode bundles.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SerializedLinkedModule {
    pub fingerprint: crate::ProgramFingerprint,
    pub id: ModuleId,
    pub bytecode: Bytecode,
    /// `None` when `execution_bytecode` is identical to `bytecode`.
    #[serde(default)]
    pub execution_bytecode: Option<Bytecode>,
    #[serde(default)]
    pub execution_calls: Option<Vec<(SymbolId, LinkedFunction)>>,
    #[serde(default)]
    pub private_nominals: Vec<(SymbolId, SymbolId)>,
    pub execution_fingerprint: crate::ProgramFingerprint,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub initialization_order: Vec<ModuleId>,
    pub neutral: bool,
    pub calls: Vec<(SymbolId, LinkedFunction)>,
}

/// Serializable representation of a [`LinkedProgram`] without host-owned [`BuiltinManifest`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SerializedLinkedProgram {
    pub modules: Vec<SerializedLinkedModule>,
    pub globals: crate::GlobalLayout,
}

fn strip_bytecode_source(mut code: Bytecode) -> Bytecode {
    if let Some(source) = &mut Arc::make_mut(&mut code.debug).source {
        source.text.clear();
    }
    code
}

impl LinkedProgram {
    /// Converts this linked program into a serializable representation.
    /// When `strip_source_text` is true, raw `.hks` source text is removed while
    /// preserving module paths and precomputed fingerprints.
    ///
    /// Derived execution images (`execution_bytecode`, `execution_calls`,
    /// `private_nominals`) and per-module copies of `global_layout` are omitted
    /// and deterministically reconstructed during [`Self::from_serializable`]
    /// while preserving exact precomputed fingerprints.
    pub fn to_serializable(&self, strip_source_text: bool) -> SerializedLinkedProgram {
        let modules = self
            .modules
            .iter()
            .map(|module| {
                let mut bytecode = if strip_source_text {
                    strip_bytecode_source((*module.bytecode).clone())
                } else {
                    (*module.bytecode).clone()
                };
                // Canonical layout is stored once at `SerializedLinkedProgram::globals`.
                bytecode.global_layout = None;
                SerializedLinkedModule {
                    fingerprint: module.fingerprint.clone(),
                    id: module.id,
                    bytecode,
                    execution_bytecode: None,
                    execution_calls: None,
                    private_nominals: Vec::new(),
                    execution_fingerprint: module.execution_fingerprint.clone(),
                    name: module.name.clone(),
                    initialization_order: module.initialization_order.to_vec(),
                    neutral: module.neutral,
                    calls: module.calls.iter().map(|(&k, &v)| (k, v)).collect(),
                }
            })
            .collect();
        SerializedLinkedProgram {
            modules,
            globals: (*self.globals).clone(),
        }
    }

    /// Hydrates a precompiled [`SerializedLinkedProgram`] against the host's live [`BuiltinManifest`].
    pub fn from_serializable(
        data: SerializedLinkedProgram,
        native_manifest: Arc<BuiltinManifest>,
    ) -> Result<Self, String> {
        let globals = Arc::new(data.globals);
        let mut modules = Vec::with_capacity(data.modules.len());
        let mut needs_relocation = false;
        for mut module in data.modules {
            if module.bytecode.version != crate::BYTECODE_VERSION {
                return Err(format!(
                    "bytecode version mismatch: archive has v{}, runtime expects v{}",
                    module.bytecode.version,
                    crate::BYTECODE_VERSION
                ));
            }
            if module.bytecode.global_layout.is_none() {
                module.bytecode.global_layout = Some(Arc::clone(&globals));
            }
            if let Some(exec) = &mut module.execution_bytecode {
                if exec.version != crate::BYTECODE_VERSION {
                    return Err(format!(
                        "execution bytecode version mismatch: archive has v{}, runtime expects v{}",
                        exec.version,
                        crate::BYTECODE_VERSION
                    ));
                }
                if exec.global_layout.is_none() {
                    exec.global_layout = Some(Arc::clone(&globals));
                }
            } else {
                needs_relocation = true;
            }
            let bytecode = Arc::new(module.bytecode);
            let execution_bytecode = match module.execution_bytecode {
                Some(exec) => Arc::new(exec),
                None => Arc::clone(&bytecode),
            };
            modules.push(LinkedModule {
                fingerprint: module.fingerprint,
                id: module.id,
                bytecode,
                execution_bytecode,
                execution_calls: module
                    .execution_calls
                    .map(|entries| entries.into_iter().collect()),
                private_nominals: module.private_nominals.into(),
                execution_fingerprint: module.execution_fingerprint,
                name: module.name,
                initialization_order: module.initialization_order.into(),
                neutral: module.neutral,
                calls: module.calls.into_iter().collect(),
            });
        }
        if needs_relocation {
            relocate_execution_symbols_preserving_fingerprints(&mut modules, &native_manifest)
                .map_err(|errors| {
                    errors
                        .into_iter()
                        .map(|err| err.message)
                        .collect::<Vec<_>>()
                        .join("; ")
                })?;
        }
        install_linked_callable_table(&mut modules);
        Ok(Self {
            modules: modules.into(),
            globals,
            native_manifest,
        })
    }
}

fn install_linked_callable_table(modules: &mut [LinkedModule]) {
    let entries = modules
        .iter()
        .map(|module| {
            let bc = module.execution_bytecode();
            let mut function_indices = BTreeMap::new();
            let mut functions = Vec::with_capacity(bc.functions.len());
            for (idx, func) in bc.functions.iter().enumerate() {
                function_indices.entry(func.name).or_insert(idx);
                functions.push(crate::vm::CallableResolver::function_callable_type(func));
            }
            let regions = bc
                .regions
                .iter()
                .map(crate::vm::CallableResolver::region_callable_type)
                .collect();
            let calls = module
                .execution_calls
                .as_ref()
                .unwrap_or(&module.calls)
                .clone();
            crate::vm::LinkedCallableModule {
                functions,
                function_indices,
                regions,
                callable_signatures: bc.callable_signatures.clone(),
                calls,
            }
        })
        .collect();
    let table = Arc::new(crate::vm::LinkedCallableTable { modules: entries });
    for module in modules {
        let same_exec = Arc::ptr_eq(&module.bytecode, &module.execution_bytecode);
        let mut exec = (*module.execution_bytecode).clone();
        exec.linked_callables = crate::vm::LinkedCallablesRef(Some(Arc::clone(&table)));
        let exec = Arc::new(exec);
        module.execution_bytecode = Arc::clone(&exec);
        if same_exec {
            module.bytecode = exec;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkError {
    pub module: ModuleId,
    pub symbol: Option<SymbolId>,
    pub message: String,
}

/// Host-owned grants. Deliberately not serializable: restore must re-authorize.
#[derive(Clone, Debug, Default)]
pub struct LinkPolicy {
    grants: BTreeMap<ModuleId, BTreeSet<String>>,
}
impl LinkPolicy {
    pub fn grant(&mut self, module: ModuleId, capability: impl Into<String>) {
        self.grants
            .entry(module)
            .or_default()
            .insert(capability.into());
    }
    pub fn allows(&self, module: ModuleId, capability: &str) -> bool {
        self.grants
            .get(&module)
            .is_some_and(|grants| grants.contains(capability))
    }
}

pub fn link_bytecode(
    bytecode: Bytecode,
    natives: &BuiltinManifest,
) -> Result<LinkedBytecode, Vec<LinkError>> {
    link_register_modules(vec![bytecode], natives).map(|program| program.modules[0].clone())
}

pub fn link_register_modules(
    modules: Vec<Bytecode>,
    natives: &BuiltinManifest,
) -> Result<LinkedProgram, Vec<LinkError>> {
    link_named_modules(
        modules.into_iter().map(|module| (None, module)).collect(),
        natives,
    )
}

/// Links modules whose exported functions live under explicit namespaces.
/// Local calls inside a provider remain unqualified, while consumers address
/// exports through names such as `ui.widgets.button`.
pub fn link_named_modules(
    modules: Vec<(Option<String>, Bytecode)>,
    natives: &BuiltinManifest,
) -> Result<LinkedProgram, Vec<LinkError>> {
    link_named_modules_with_policy(modules, natives, &LinkPolicy::default())
}

/// Authorization is checked against each function's defining module, not its caller.
pub fn link_named_modules_with_policy(
    modules: Vec<(Option<String>, Bytecode)>,
    natives: &BuiltinManifest,
    policy: &LinkPolicy,
) -> Result<LinkedProgram, Vec<LinkError>> {
    let globals = Arc::new(crate::GlobalLayout::from_names(modules.iter().flat_map(
        |(_, code)| {
            code.globals
                .iter()
                .filter_map(move |symbol| code.symbols.resolve(*symbol).map(str::to_owned))
        },
    )));
    let mut exports = BTreeMap::<String, LinkedFunction>::new();
    let manifests = modules
        .iter()
        .map(|(_, module)| module.symbols.clone())
        .collect::<Vec<_>>();
    let mut type_symbols = crate::SymbolInterner::default();
    let global_types = modules
        .iter()
        .map(|(_, module)| module.global_types.clone())
        .collect::<Vec<_>>();
    let signatures = modules
        .iter()
        .map(|(_, module)| {
            module
                .functions
                .iter()
                .map(|function| function.signature.clone())
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let mut errors = Vec::new();
    for (module_index, (namespace, module)) in modules.iter().enumerate() {
        let module_id = ModuleId(module_index as u32);
        for (function_index, function) in module.functions.iter().enumerate() {
            let local_name = module.symbols.resolve(function.name).unwrap_or("");
            let qualified = namespace
                .as_ref()
                .filter(|ns| {
                    !local_name
                        .strip_prefix(ns.as_str())
                        .is_some_and(|tail| tail.starts_with('.'))
                })
                .map(|ns| format!("{ns}.{local_name}"))
                .unwrap_or_else(|| local_name.to_string());
            if qualified == "intrinsics"
                || qualified.starts_with("intrinsics.")
                || local_name.starts_with("intrinsics.")
            {
                errors.push(LinkError {
                    module: module_id,
                    symbol: Some(function.name),
                    message: "the intrinsics namespace is reserved for host-provided functions"
                        .into(),
                });
            }
            if !function.exported {
                continue;
            }
            let Some(name) = module.symbols.resolve(function.name) else {
                errors.push(LinkError {
                    module: module_id,
                    symbol: Some(function.name),
                    message: "exported function has an unknown symbol".into(),
                });
                continue;
            };
            let target = LinkedFunction::Script {
                module: module_id,
                function: function_index as u32,
            };
            let export_name = namespace
                .as_ref()
                .filter(|namespace| {
                    !name
                        .strip_prefix(namespace.as_str())
                        .is_some_and(|tail| tail.starts_with('.'))
                })
                .map(|namespace| format!("{namespace}.{name}"))
                .unwrap_or_else(|| name.to_string());
            if exports.insert(export_name.clone(), target).is_some() {
                errors.push(LinkError {
                    module: module_id,
                    symbol: Some(function.name),
                    message: format!("global function `{export_name}` is exported more than once"),
                });
            }
        }
    }

    let mut linked_modules = Vec::with_capacity(modules.len());
    for (module_index, (namespace, mut bytecode)) in modules.into_iter().enumerate() {
        let module_id = ModuleId(module_index as u32);
        let local_functions = bytecode
            .functions
            .iter()
            .enumerate()
            .filter_map(|(index, function)| {
                bytecode.symbols.resolve(function.name).map(|name| {
                    (
                        name.to_string(),
                        LinkedFunction::Script {
                            module: module_id,
                            function: index as u32,
                        },
                    )
                })
            })
            .collect::<BTreeMap<_, _>>();
        let mut calls = BTreeMap::new();
        for instruction in bytecode
            .instructions
            .iter()
            .chain(
                bytecode
                    .functions
                    .iter()
                    .flat_map(|function| &function.instructions),
            )
            .chain(
                bytecode
                    .regions
                    .iter()
                    .flat_map(|region| &region.instructions),
            )
        {
            // A direct intrinsic reference could otherwise escape through a returned
            // function value. Standard modules must export script wrappers instead.
            if let Instruction::Constant {
                value: crate::vm::Constant::Function(symbol),
                ..
            } = instruction
            {
                if let Some(name) = bytecode.symbols.resolve(*symbol) {
                    if let Some(builtin) = natives.resolve_callable(name)
                    {
                        if natives.required_capability(builtin).is_some()
                            || natives.literal_argument(builtin).is_some()
                        {
                            errors.push(LinkError {module: module_id, symbol: Some(*symbol), message: format!("restricted intrinsic `{name}` cannot be used as a function value; export a script wrapper")});
                        }
                    }
                }
            }
            // Taking a function's address needs the same relocation as calling
            // it. Only direct calls carry call-site argument metadata.
            let (function, call_site) = match instruction {
                Instruction::Call(call) => (
                    &call.function,
                    Some((
                        &call.arguments,
                        &call.receiver,
                        &call.argument_types,
                        &call.type_bindings,
                    )),
                ),
                Instruction::Constant {
                    value: crate::vm::Constant::Function(function),
                    ..
                } => (function, None),
                _ => continue,
            };
            if call_site.is_some_and(|(arguments, receiver, argument_types, _)| {
                argument_types.len() != arguments.count as usize + usize::from(receiver.is_some())
            }) {
                errors.push(LinkError {
                    module: module_id,
                    symbol: Some(*function),
                    message: "call argument type metadata does not match its register window"
                        .into(),
                });
                continue;
            }
            let Some(name) = bytecode.symbols.resolve(*function) else {
                errors.push(LinkError {
                    module: module_id,
                    symbol: Some(*function),
                    message: format!("call references unknown symbol {:?}", function),
                });
                continue;
            };
            let target = local_functions
                .get(name)
                .or_else(|| exports.get(name))
                .copied()
                .or_else(|| natives.resolve_callable(name).map(LinkedFunction::Native));
            match target {
                Some(target) => {
                    if let LinkedFunction::Native(builtin) = target {
                        if let Some(capability) = natives.required_capability(builtin) {
                            if !policy.allows(module_id, capability) {
                                errors.push(LinkError {
                                    module: module_id,
                                    symbol: Some(*function),
                                    message: format!(
                                        "call to `{name}` requires capability `{capability}`"
                                    ),
                                });
                                continue;
                            }
                        }
                    }
                    if let LinkedFunction::Script {
                        module,
                        function: index,
                    } = target
                        && let Some((arguments, receiver, argument_types, call_type_bindings)) =
                            call_site
                    {
                        let signature = &signatures[module.0 as usize][index as usize];
                        let expected =
                            signature.parameters.len() + usize::from(signature.receiver.is_some());
                        let actual = arguments.count as usize + usize::from(receiver.is_some());
                        if expected != actual {
                            errors.push(LinkError {
                                module: module_id,
                                symbol: Some(*function),
                                message: format!(
                                    "function `{name}` expects {expected} arguments, got {actual}"
                                ),
                            });
                        }
                        let expected_types = signature.receiver.iter().chain(&signature.parameters);
                        let mut substitutions = BTreeMap::new();
                        for (index, (expected, actual)) in
                            expected_types.zip(argument_types).enumerate()
                        {
                            let expected = canonical_type(
                                expected,
                                &manifests[module.0 as usize],
                                module,
                                &mut type_symbols,
                                &global_types[module.0 as usize],
                            );
                            let numeric_literal = actual.numeric_literal;
                            let actual = canonical_type(
                                &actual.ty,
                                &bytecode.symbols,
                                module_id,
                                &mut type_symbols,
                                &bytecode.global_types,
                            );
                            if numeric_literal
                                && expected == crate::ScriptType::Float
                                && actual == crate::ScriptType::Int
                            {
                                continue;
                            }
                            if !parameter_accepts(&expected, &actual, &mut substitutions) {
                                errors.push(LinkError { module: module_id, symbol: Some(*function), message: format!("argument {} of `{name}` expects {expected:?}, got {actual:?}", index + 1) });
                            }
                        }
                        for (bound_param, bound_protocol) in &signature.auto_bounds {
                            let param_name = manifests[module.0 as usize]
                                .resolve(*bound_param)
                                .unwrap_or_default();
                            let canonical_param = type_symbols
                                .intern(format!("{}::{param_name}", module.0));
                            let resolved = substitutions.get(&canonical_param).cloned().or_else(|| {
                                call_type_bindings
                                    .iter()
                                    .find(|(id, _)| bytecode.symbols.resolve(**id) == Some(param_name))
                                    .map(|(_, ty)| {
                                        canonical_type(
                                            ty,
                                            &bytecode.symbols,
                                            module_id,
                                            &mut type_symbols,
                                            &bytecode.global_types,
                                        )
                                    })
                            });
                            if let Some(actual) = resolved
                                && !matches!(actual, crate::ScriptType::TypeParameter(_))
                                && let Err(reason) = crate::hir::satisfies_auto_protocol(
                                    &actual,
                                    bound_protocol,
                                    &[],
                                )
                            {
                                errors.push(LinkError {
                                    module: module_id,
                                    symbol: Some(*function),
                                    message: format!("call to `{name}` violates auto protocol `{bound_protocol}`: {reason}"),
                                });
                            }
                        }
                    }
                    calls.insert(*function, target);
                }
                None => errors.push(LinkError {
                    module: module_id,
                    symbol: Some(*function),
                    message: format!("function `{name}` has no script or native implementation"),
                }),
            }
        }
        // Re-linking linked bytecode resolves through its old canonical layout;
        // fresh bytecode operands are module-local. Preserve the original names.
        let slots: Vec<_> = bytecode
            .globals
            .iter()
            .map(|symbol| {
                bytecode
                    .symbols
                    .resolve(*symbol)
                    .and_then(|name| globals.slot(name))
            })
            .collect();
        let old_layout = bytecode.global_layout.take();
        for instruction in bytecode
            .instructions
            .iter_mut()
            .chain(
                bytecode
                    .functions
                    .iter_mut()
                    .flat_map(|function| &mut function.instructions),
            )
            .chain(
                bytecode
                    .regions
                    .iter_mut()
                    .flat_map(|region| &mut region.instructions),
            )
        {
            let (Instruction::LoadGlobal { global, .. }
            | Instruction::StoreGlobal { global, .. }
            | Instruction::GlobalInitialized { global, .. }) = instruction
            else {
                continue;
            };
            let slot = match &old_layout {
                Some(layout) => layout.name(*global).and_then(|name| globals.slot(name)),
                None => slots.get(*global as usize).copied().flatten(),
            };
            if let Some(slot) = slot {
                *global = slot;
            } else {
                errors.push(LinkError {
                    module: module_id,
                    symbol: None,
                    message: format!("invalid global slot {global}"),
                });
            }
        }
        if slots.iter().any(Option::is_none) {
            errors.push(LinkError {
                module: module_id,
                symbol: None,
                message: "global has an unknown symbol".into(),
            });
        }
        bytecode.global_slots = slots.into_iter().flatten().collect();
        bytecode.global_layout = Some(globals.clone());
        let bytecode = Arc::new(bytecode);
        linked_modules.push(LinkedModule {
            // Filled in below, once every module's executable image is final.
            fingerprint: crate::ProgramFingerprint(String::new()),
            execution_fingerprint: crate::ProgramFingerprint(String::new()),
            id: module_id,
            execution_bytecode: bytecode.clone(),
            execution_calls: None,
            private_nominals: Arc::default(),
            bytecode,
            name: namespace,
            initialization_order: Arc::from([]),
            neutral: false,
            calls,
        });
    }
    if errors.is_empty() {
        let jobs = linked_modules
            .iter()
            .map(|module| (&*module.bytecode, &module.calls, module.name.as_deref()))
            .collect::<Vec<_>>();
        let fingerprints = crate::fingerprint::linked_fingerprints(&jobs);
        for (module, fingerprint) in linked_modules.iter_mut().zip(fingerprints) {
            match fingerprint {
                Ok(fingerprint) => {
                    module.execution_fingerprint = fingerprint.clone();
                    module.fingerprint = fingerprint;
                }
                Err(error) => errors.push(LinkError {
                    module: module.id,
                    symbol: None,
                    message: format!("cannot fingerprint bytecode: {error}"),
                }),
            }
        }
    }
    if errors.is_empty() {
        relocate_execution_symbols(&mut linked_modules, natives)?;
        install_linked_callable_table(&mut linked_modules);
        Ok(LinkedProgram {
            modules: linked_modules.into(),
            globals,
            native_manifest: Arc::new(natives.clone()),
        })
    } else {
        Err(errors)
    }
}

/// Symbol IDs are local to a module. Compare types in a shared link-time
/// namespace; a script-defined nominal struct remains owned by its module.
fn canonical_type(
    ty: &crate::ScriptType,
    manifest: &crate::SymbolManifest,
    module: ModuleId,
    symbols: &mut crate::SymbolInterner,
    global_types: &[SymbolId],
) -> crate::ScriptType {
    let mut active_structs = BTreeMap::new();
    canonical_type_inner(ty, manifest, module, symbols, global_types, &mut active_structs)
}

fn canonical_type_inner(
    ty: &crate::ScriptType,
    manifest: &crate::SymbolManifest,
    module: ModuleId,
    symbols: &mut crate::SymbolInterner,
    global_types: &[SymbolId],
    active_structs: &mut BTreeMap<SymbolId, SymbolId>,
) -> crate::ScriptType {
    use crate::ScriptType as T;
    let name = |id| manifest.resolve(id).unwrap_or("<invalid type symbol>");
    match ty {
        T::Named(id) => T::Named(
            active_structs
                .get(id)
                .copied()
                .unwrap_or_else(|| symbols.intern(name(*id))),
        ),
        T::TypeParameter(id) => {
            T::TypeParameter(symbols.intern(format!("{}::{}", module.0, name(*id))))
        }
        T::Enum {
            name: id,
            arguments,
            variants,
        } => T::Enum {
            name: symbols.intern(if global_types.contains(id) {
                format!("global::{}", name(*id))
            } else {
                format!("{}::{}", module.0, name(*id))
            }),
            arguments: arguments
                .iter()
                .map(|ty| {
                    canonical_type_inner(ty, manifest, module, symbols, global_types, active_structs)
                })
                .collect(),
            variants: variants
                .iter()
                .map(|(n, fields)| {
                    (
                        n.clone(),
                        fields
                            .iter()
                            .map(|ty| {
                                canonical_type_inner(
                                    ty,
                                    manifest,
                                    module,
                                    symbols,
                                    global_types,
                                    active_structs,
                                )
                            })
                            .collect(),
                    )
                })
                .collect(),
        },
        T::Struct {
            name: id,
            arguments,
            fields,
            field_order,
        } => {
            let canonical_name = symbols.intern(if global_types.contains(id) {
                format!("global::{}", name(*id))
            } else {
                format!("{}::{}", module.0, name(*id))
            });
            let canonical_args = arguments
                .iter()
                .map(|ty| {
                    canonical_type_inner(ty, manifest, module, symbols, global_types, active_structs)
                })
                .collect();
            let prev = active_structs.insert(*id, canonical_name);
            let canonical_fields = fields
                .iter()
                .map(|(key, ty)| {
                    (
                        key.clone(),
                        canonical_type_inner(
                            ty,
                            manifest,
                            module,
                            symbols,
                            global_types,
                            active_structs,
                        ),
                    )
                })
                .collect();
            if let Some(prev) = prev {
                active_structs.insert(*id, prev);
            } else {
                active_structs.remove(id);
            }
            T::Struct {
                name: canonical_name,
                arguments: canonical_args,
                fields: canonical_fields,
                field_order: field_order.clone(),
            }
        }
        T::Callable {
            contexts,
            receiver,
            parameters,
            result,
        } => T::Callable {
            contexts: contexts
                .iter()
                .map(|ty| {
                    canonical_type_inner(ty, manifest, module, symbols, global_types, active_structs)
                })
                .collect(),
            receiver: receiver.as_deref().map(|ty| {
                Box::new(canonical_type_inner(
                    ty,
                    manifest,
                    module,
                    symbols,
                    global_types,
                    active_structs,
                ))
            }),
            parameters: parameters
                .iter()
                .map(|ty| {
                    canonical_type_inner(ty, manifest, module, symbols, global_types, active_structs)
                })
                .collect(),
            result: Box::new(canonical_type_inner(
                result,
                manifest,
                module,
                symbols,
                global_types,
                active_structs,
            )),
        },
        T::TupleOf(values) => T::TupleOf(
            values
                .iter()
                .map(|ty| {
                    canonical_type_inner(ty, manifest, module, symbols, global_types, active_structs)
                })
                .collect(),
        ),
        T::Union(values) => T::Union(
            values
                .iter()
                .map(|ty| {
                    canonical_type_inner(ty, manifest, module, symbols, global_types, active_structs)
                })
                .collect(),
        ),
        T::List(inner) => T::List(Box::new(canonical_type_inner(
            inner,
            manifest,
            module,
            symbols,
            global_types,
            active_structs,
        ))),
        T::Optional(inner) => T::Optional(Box::new(canonical_type_inner(
            inner,
            manifest,
            module,
            symbols,
            global_types,
            active_structs,
        ))),
        T::Map(key, value) => T::Map(
            Box::new(canonical_type_inner(
                key,
                manifest,
                module,
                symbols,
                global_types,
                active_structs,
            )),
            Box::new(canonical_type_inner(
                value,
                manifest,
                module,
                symbols,
                global_types,
                active_structs,
            )),
        ),
        T::Record(fields) => T::Record(
            fields
                .iter()
                .map(|(key, ty)| {
                    (
                        key.clone(),
                        canonical_type_inner(
                            ty,
                            manifest,
                            module,
                            symbols,
                            global_types,
                            active_structs,
                        ),
                    )
                })
                .collect(),
        ),
        T::PartialRecord(fields) => T::PartialRecord(
            fields
                .iter()
                .map(|(key, ty)| {
                    (
                        key.clone(),
                        canonical_type_inner(
                            ty,
                            manifest,
                            module,
                            symbols,
                            global_types,
                            active_structs,
                        ),
                    )
                })
                .collect(),
        ),
        ty => ty.clone(),
    }
}

fn parameter_accepts(
    expected: &crate::ScriptType,
    actual: &crate::ScriptType,
    substitutions: &mut BTreeMap<SymbolId, crate::ScriptType>,
) -> bool {
    use crate::ScriptType as T;
    // Erased values cannot be proven here; concrete mismatches can and must be
    // rejected before execution. Dynamic checks are a separate VM boundary.
    if actual == &T::Any {
        return true;
    }
    // Earlier arguments may have resolved T before a later argument uses it
    // inside a callable (including compiler-generated protocol witnesses),
    // nominal type or another nested signature. Use the same recursive type
    // substitution as HIR, then retain the normal assignability/variance rules.
    let Ok(resolved) = crate::hir::substitute_type(expected, substitutions) else {
        return false;
    };
    let expected = &resolved;
    match (expected, actual) {
        (T::TypeParameter(id), actual) => match substitutions.get(id) {
            Some(bound) => bound.accepts(actual),
            None => {
                substitutions.insert(*id, actual.clone());
                true
            }
        },
        (T::List(expected), T::List(actual))
        | (T::Optional(expected), T::Optional(actual)) => {
            parameter_accepts(expected, actual, substitutions)
        }
        (T::TupleOf(expected), T::TupleOf(actual)) => {
            expected.len() == actual.len()
                && expected
                    .iter()
                    .zip(actual)
                    .all(|(expected, actual)| parameter_accepts(expected, actual, substitutions))
        }
        (T::PartialRecord(expected), T::Record(actual) | T::PartialRecord(actual)) => {
            actual.iter().all(|(name, actual)| {
                expected
                    .get(name)
                    .is_some_and(|expected| parameter_accepts(expected, actual, substitutions))
            })
        }
        (
            T::Enum {
                name,
                arguments,
                variants,
            },
            T::Enum {
                name: actual_name,
                arguments: actuals,
                variants: actual_variants,
            },
        ) => {
            name == actual_name
                && arguments.len() == actuals.len()
                && arguments
                    .iter()
                    .zip(actuals)
                    .all(|(e, a)| parameter_accepts(e, a, substitutions))
                && variants.len() == actual_variants.len()
                && variants.iter().all(|(tag, fields)| {
                    actual_variants.get(tag).is_some_and(|actual| {
                        fields.len() == actual.len()
                            && fields
                                .iter()
                                .zip(actual)
                                .all(|(e, a)| parameter_accepts(e, a, substitutions))
                    })
                })
        }
        (
            T::Struct {
                name,
                arguments,
                fields,
                ..
            },
            T::Struct {
                name: actual_name,
                arguments: actuals,
                fields: actual_fields,
                ..
            },
        ) => {
            name == actual_name
                && arguments.len() == actuals.len()
                && arguments
                    .iter()
                    .zip(actuals)
                    .all(|(e, a)| parameter_accepts(e, a, substitutions))
                && fields.len() == actual_fields.len()
                && fields.iter().all(|(field_name, field_ty)| {
                    actual_fields
                        .get(field_name)
                        .is_some_and(|actual_ty| parameter_accepts(field_ty, actual_ty, substitutions))
                })
        }
        (
            T::Callable {
                contexts: expected_contexts,
                receiver: expected_receiver,
                parameters: expected_params,
                result: expected_result,
            },
            T::Callable {
                contexts: actual_contexts,
                receiver: actual_receiver,
                parameters: actual_params,
                result: actual_result,
            },
        ) => {
            let contexts_ok = expected_contexts.len() == actual_contexts.len()
                && expected_contexts.iter().zip(actual_contexts).all(|(e, a)| {
                    if e.has_type_parameters() && a != &T::Any {
                        parameter_accepts(e, a, substitutions)
                    } else {
                        a.accepts(e)
                    }
                });
            let receiver_ok = match (expected_receiver, actual_receiver) {
                (None, None) => true,
                (Some(expected), Some(actual)) => {
                    if let T::TypeParameter(id) = expected.as_ref()
                        && !substitutions.contains_key(id)
                    {
                        substitutions.insert(*id, actual.as_ref().clone());
                        true
                    } else if expected.has_type_parameters() && actual.as_ref() != &T::Any {
                        parameter_accepts(expected, actual, substitutions)
                    } else {
                        actual.accepts(expected)
                    }
                }
                _ => false,
            };
            contexts_ok
                && receiver_ok
                && expected_params.len() == actual_params.len()
                && expected_params.iter().zip(actual_params).all(|(e, a)| {
                    if let T::TypeParameter(id) = e && !substitutions.contains_key(id) {
                        substitutions.insert(*id, a.clone());
                        true
                    } else if e.has_type_parameters() && a != &T::Any {
                        parameter_accepts(e, a, substitutions)
                    } else {
                        a.accepts(e)
                    }
                })
                && if expected_result.has_type_parameters() && actual_result.as_ref() != &T::Any {
                    parameter_accepts(expected_result, actual_result, substitutions)
                } else {
                    expected_result.accepts(actual_result)
                }
        }
        (T::Map(ek, ev), T::Map(ak, av)) => {
            parameter_accepts(ek, ak, substitutions) && parameter_accepts(ev, av, substitutions)
        }
        _ => expected.accepts(actual),
    }
}

#[cfg(test)]
mod tests {
    use crate::{BuiltinManifest, compile_with_manifest, parse_program};

    use super::*;

    #[test]
    fn substituted_callable_signatures_preserve_variance_and_reject_mismatches() {
        use crate::ScriptType as T;
        let parameter = SymbolId(0);
        let expected = T::Callable {
            contexts: Vec::new(),
            receiver: None,
            parameters: vec![T::TypeParameter(parameter)],
            result: Box::new(T::List(Box::new(T::TypeParameter(parameter)))),
        };
        let callback = |parameters, result| T::Callable {
            contexts: Vec::new(),
            receiver: None,
            parameters,
            result: Box::new(result),
        };
        let mut substitutions = BTreeMap::new();
        assert!(parameter_accepts(
            &T::TypeParameter(parameter),
            &T::String,
            &mut substitutions
        ));
        for receiver in [T::String, T::Any, T::Optional(Box::new(T::String))] {
            assert!(parameter_accepts(
                &expected,
                &callback(vec![receiver], T::List(Box::new(T::String))),
                &mut substitutions
            ));
        }
        for actual in [
            callback(vec![T::Int], T::List(Box::new(T::String))),
            callback(vec![T::String], T::List(Box::new(T::Int))),
            callback(vec![T::String], T::Any),
            callback(vec![], T::List(Box::new(T::String))),
        ] {
            assert!(
                !parameter_accepts(&expected, &actual, &mut substitutions),
                "must reject {actual:?}"
            );
        }
        let optional = T::Callable {
            contexts: Vec::new(),
            receiver: None,
            parameters: vec![T::Optional(Box::new(T::TypeParameter(parameter)))],
            result: Box::new(T::Unit),
        };
        assert!(
            !parameter_accepts(
                &optional,
                &callback(vec![T::String], T::Unit),
                &mut substitutions
            ),
            "a non-null callback cannot accept a nullable argument"
        );
    }

    #[test]
    fn intrinsic_references_cannot_escape_even_from_authorized_modules() {
        let mut registry = crate::native::NativeRegistry::<()>::new();
        let id = registry
            .register_fn(
                "hostSay",
                crate::NativeEffect::Effect,
                |_: &mut (), _: String| Ok(()),
            )
            .expect("native");
        registry
            .require_capability(id, "dialogue.write")
            .expect("capability");
        let manifest = registry.manifest();
        let code = compile_with_manifest(
            &parse_program("let leaked = hostSay").expect("parse"),
            17,
            &manifest,
        )
        .expect("compile");
        let mut policy = LinkPolicy::default();
        policy.grant(ModuleId(0), "dialogue.write");
        let errors = link_named_modules_with_policy(vec![(None, code)], &manifest, &policy)
            .expect_err("reference must fail");
        assert!(errors.iter().any(|e| e.message.contains("function value")));
    }

    #[test]
    fn late_float_context_accepts_literals_but_not_int_bindings() {
        let natives = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
        let provider = compile("global fn scale(value: Float) -> Float { value }");
        let program = link_register_modules(
            vec![compile("scale(1)\nscale(-2)"), provider.clone()],
            &natives,
        )
        .expect("literal adopts provider signature");
        let mut vm = crate::LinkedVm::new(program, ModuleId(0)).expect("linked VM");
        while !matches!(
            vm.step().expect("late Float context executes"),
            Some(crate::LinkedVmEvent::Completed(_))
        ) {}
        let errors = link_register_modules(
            vec![compile("let count: Int = 1\nscale(count)"), provider],
            &natives,
        )
        .expect_err("typed Int is not a contextual literal");
        assert!(
            errors
                .iter()
                .any(|error| error.message.contains("expects Float, got Int"))
        );
    }

    fn compile(source: &str) -> Bytecode {
        // Untyped external declarations deliberately leave signature validation
        // to these linker-defense tests. Production compilation rejects names
        // which have no declaration at all.
        let manifest = BuiltinManifest::new([
            ("greet", BuiltinId(100)),
            ("score", BuiltinId(101)),
            ("scale", BuiltinId(102)),
            ("ui.widgets.button", BuiltinId(103)),
            ("missingFunction", BuiltinId(104)),
            ("label", BuiltinId(105)),
        ]);
        compile_with_manifest(
            &parse_program(source).expect("source parses"),
            17,
            &manifest,
        )
        .expect("source compiles")
    }

    #[test]
    fn global_functions_link_across_modules() {
        let provider = compile("global fn greet(name: String) { name }");
        let consumer = compile("greet(\"alice\")");
        let manifest = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
        let linked = link_register_modules(vec![provider, consumer], &manifest)
            .expect("global function must link");
        let consumer = &linked.modules[1];
        let symbol = consumer
            .bytecode
            .symbols
            .find("greet")
            .expect("consumer symbol exists");
        assert_eq!(
            consumer.resolve(symbol),
            Some(LinkedFunction::Script {
                module: ModuleId(0),
                function: 0,
            })
        );
    }

    #[test]
    fn module_references_resolve_namespaced_exports() {
        let manifest = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
        let project = crate::compile_project(
            vec![
                crate::ScriptSource {
                    path: "ui/widgets.hks".into(),
                    namespace: None,
                    source: "global fn button(label: String) { label }".into(),
                },
                crate::ScriptSource {
                    path: "entry.hks".into(),
                    namespace: None,
                    source: "let .{ button } = @ui.widgets\nbutton(\"Continue\")".into(),
                },
            ],
            &manifest,
        )
        .expect("project compiles with module destructuring");
        let widgets_id = project.modules["ui.widgets"];
        let entry_id = project.modules["entry"];
        let linked = &project.program;
        assert_eq!(linked.modules[widgets_id.0 as usize].name.as_deref(), Some("ui.widgets"));
        assert_eq!(
            linked.modules[widgets_id.0 as usize].initialization_order.as_ref(),
            &[widgets_id]
        );
        let consumer = &linked.modules[entry_id.0 as usize];
        let symbol = consumer
            .bytecode
            .symbols
            .find("ui.widgets.button")
            .expect("module reference normalizes the qualified symbol");
        assert_eq!(
            consumer.resolve(symbol),
            Some(LinkedFunction::Script {
                module: widgets_id,
                function: 0,
            })
        );
    }
}

#[cfg(test)]
mod native_enum_tests;

#[cfg(test)]
mod relocation_tests;
