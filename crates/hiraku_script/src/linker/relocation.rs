use super::*;

/// A shared heap has one nominal coordinate system, not one per call frame.
/// Prepare executable images once while retaining the original source images
/// for recompilation, linking and their independent fingerprints.
pub(super) fn relocate_execution_symbols(
    modules: &mut [LinkedModule],
    natives: &BuiltinManifest,
) -> Result<(), Vec<LinkError>> {
    relocate_execution_symbols_inner(modules, natives, true)
}

pub(super) fn relocate_execution_symbols_preserving_fingerprints(
    modules: &mut [LinkedModule],
    natives: &BuiltinManifest,
) -> Result<(), Vec<LinkError>> {
    relocate_execution_symbols_inner(modules, natives, false)
}

fn relocate_execution_symbols_inner(
    modules: &mut [LinkedModule],
    natives: &BuiltinManifest,
    recompute_fingerprints: bool,
) -> Result<(), Vec<LinkError>> {
    fn nominal_ids(ty: &crate::ScriptType, ids: &mut BTreeSet<SymbolId>) {
        use crate::ScriptType as T;
        match ty {
            T::Struct {
                name,
                arguments,
                fields,
                ..
            } => {
                ids.insert(*name);
                for ty in arguments.iter().chain(fields.values()) {
                    nominal_ids(ty, ids);
                }
            }
            T::Enum {
                name,
                arguments,
                variants,
            } => {
                ids.insert(*name);
                for ty in arguments.iter().chain(variants.values().flatten()) {
                    nominal_ids(ty, ids);
                }
            }
            T::Callable {
                contexts,
                receiver,
                parameters,
                result,
            } => {
                for ty in contexts {
                    nominal_ids(ty, ids);
                }
                if let Some(receiver) = receiver {
                    nominal_ids(receiver, ids);
                }
                for ty in parameters {
                    nominal_ids(ty, ids);
                }
                nominal_ids(result, ids);
            }
            T::Record(fields) | T::PartialRecord(fields) => {
                for ty in fields.values() {
                    nominal_ids(ty, ids);
                }
            }
            T::TupleOf(types) | T::Union(types) => {
                for ty in types {
                    nominal_ids(ty, ids);
                }
            }
            T::Optional(ty) | T::List(ty) => nominal_ids(ty, ids),
            T::Map(key, value) => {
                nominal_ids(key, ids);
                nominal_ids(value, ids);
            }
            _ => {}
        }
    }
    let mut symbols = crate::SymbolInterner::from_manifest(natives.symbols().clone())
        .expect("native symbols are unique");
    struct OrdinarySymbols {
        ids: Vec<SymbolId>,
        identity: bool,
    }
    let mut shared = BTreeMap::<usize, Arc<OrdinarySymbols>>::new();
    let ordinary = modules
        .iter()
        .map(|module| {
            shared
                .entry(module.bytecode.symbols.names_storage_id())
                .or_insert_with(|| {
                    let ids: Vec<_> = module
                        .bytecode
                        .symbols
                        .symbols()
                        .iter()
                        .map(|name| symbols.intern_shared(name))
                        .collect();
                    let identity = ids
                        .iter()
                        .enumerate()
                        .all(|(id, mapped)| mapped.0 as usize == id);
                    Arc::new(OrdinarySymbols { ids, identity })
                })
                .clone()
        })
        .collect::<Vec<_>>();
    // Private owners are allocated by (module, declaration), never by an
    // accidental collision with a native/global spelling in the shared table.
    let mut owners = (0..natives.symbols().symbols().len())
        .map(|id| SymbolId(id as u32))
        .collect::<BTreeSet<_>>();
    for (index, module) in modules.iter().enumerate() {
        for id in &module.bytecode.global_types {
            if let Some(id) = ordinary[index].ids.get(id.0 as usize) {
                owners.insert(*id);
            }
        }
    }
    let mut nominals = Vec::with_capacity(modules.len());
    for (index, module) in modules.iter().enumerate() {
        let code = &module.bytecode;
        let mut ids = code.global_types.iter().copied().collect::<BTreeSet<_>>();
        for signature in code
            .functions
            .iter()
            .map(|function| &function.signature)
            .chain(code.regions.iter().map(|region| &region.signature))
        {
            for ty in signature
                .receiver
                .iter()
                .chain(&signature.parameters)
                .chain(signature.variadic.iter())
                .chain(std::iter::once(&signature.result))
            {
                nominal_ids(ty, &mut ids);
            }
        }
        for ty in code.callable_signatures.values() {
            nominal_ids(ty, &mut ids);
        }
        for instruction in code
            .instructions
            .iter()
            .chain(
                code.functions
                    .iter()
                    .flat_map(|function| &function.instructions),
            )
            .chain(code.regions.iter().flat_map(|region| &region.instructions))
        {
            match instruction {
                // Optional's existing VM ABI uses a non-nominal tag test.
                Instruction::IsVariant { type_name, .. }
                    if code.symbols.resolve(*type_name) == Some("Optional") => {}
                Instruction::MakeVariant { type_name, .. }
                | Instruction::IsVariant { type_name, .. } => {
                    ids.insert(*type_name);
                }
                Instruction::MakeMap(map) => {
                    if let Some(name) = map.type_name {
                        ids.insert(name);
                    }
                }
                Instruction::Cast(cast) => nominal_ids(&cast.target, &mut ids),
                Instruction::AutoOp(op) => nominal_ids(&op.target, &mut ids),
                Instruction::Call(call) => {
                    for ty in call
                        .argument_types
                        .iter()
                        .map(|argument| &argument.ty)
                        .chain(call.type_bindings.values())
                    {
                        nominal_ids(ty, &mut ids);
                    }
                }
                _ => {}
            }
        }
        let mut mapping = Vec::new();
        let mut private = Vec::new();
        for id in ids {
            let Some(name) = code.symbols.resolve(id) else {
                return Err(vec![LinkError {
                    module: module.id,
                    symbol: Some(id),
                    message: "unknown nominal type symbol".into(),
                }]);
            };
            let native = natives.symbols().find(name).filter(|native| {
                natives.native_enum(name) == Some(*native)
                    || natives.foreign_nominal(*native).is_some()
            });
            let mapped = if let Some(native) = native {
                native
            } else {
                // Preserve portable global declaration names. Private owners
                // retain the module identity used by canonical_type.
                if code.global_types.contains(&id) {
                    ordinary[index].ids[id.0 as usize]
                } else {
                    let label = format!("{}::{name}", module.id.0);
                    let mut owner = symbols.intern(&label);
                    let mut suffix = 0;
                    while owners.contains(&owner) {
                        suffix += 1;
                        owner = symbols.intern(format!("{label}#{suffix}"));
                    }
                    owners.insert(owner);
                    private.push((id, owner));
                    owner
                }
            };
            if mapped != ordinary[index].ids[id.0 as usize] {
                mapping.push((id, mapped));
            }
        }
        nominals.push((mapping, private));
    }
    let symbols = symbols.manifest();
    let mut relocated = Vec::new();
    for (index, module) in modules.iter_mut().enumerate() {
        let ordinary = &ordinary[index];
        let (nominal, private) = &mut nominals[index];
        if !private.is_empty() {
            module.private_nominals = std::mem::take(private).into();
        }
        // Identity mapping proves the source is an equal prefix; only length
        // can change when later modules append names to the shared table.
        if nominal.is_empty()
            && ordinary.identity
            && ordinary.ids.len() == symbols.symbols().len()
            && module.bytecode.nominal_type_symbols.is_empty()
        {
            continue;
        }
        let mut invalid = None;
        let mut map = |id: SymbolId, owner: bool| {
            let mapped = if owner {
                nominal
                    .binary_search_by_key(&id, |(source, _)| *source)
                    .ok()
                    .map(|index| nominal[index].1)
            } else {
                None
            };
            mapped
                .or_else(|| ordinary.ids.get(id.0 as usize).copied())
                .unwrap_or_else(|| {
                    invalid = Some(id);
                    SymbolId(0)
                })
        };
        let code = Arc::make_mut(&mut module.execution_bytecode);
        relocate_bytecode_symbols(code, &symbols, &mut map);
        let calls = module
            .calls
            .iter()
            .map(|(symbol, target)| (map(*symbol, false), *target))
            .collect();
        if let Some(symbol) = invalid {
            return Err(vec![LinkError {
                module: module.id,
                symbol: Some(symbol),
                message: "unknown executable symbol".into(),
            }]);
        }
        module.execution_calls = Some(calls);
        relocated.push(index);
    }
    if !recompute_fingerprints {
        return Ok(());
    }
    let jobs = relocated
        .iter()
        .map(|&index| {
            let module = &modules[index];
            (
                &*module.execution_bytecode,
                module
                    .execution_calls
                    .as_ref()
                    .expect("relocated module has execution calls"),
                module.name.as_deref(),
            )
        })
        .collect::<Vec<_>>();
    let fingerprints = crate::fingerprint::linked_fingerprints(&jobs);
    for (index, fingerprint) in relocated.into_iter().zip(fingerprints) {
        let module = &mut modules[index];
        module.execution_fingerprint = fingerprint.map_err(|error| {
            vec![LinkError {
                module: module.id,
                symbol: None,
                message: format!("cannot fingerprint execution image: {error}"),
            }]
        })?;
    }
    Ok(())
}

fn relocate_bytecode_symbols(
    code: &mut Bytecode,
    symbols: &crate::SymbolManifest,
    map: &mut impl FnMut(SymbolId, bool) -> SymbolId,
) {
    fn signature(
        signature: &mut crate::FunctionSignature,
        map: &mut impl FnMut(SymbolId, bool) -> SymbolId,
    ) {
        for ty in signature
            .receiver
            .iter_mut()
            .chain(&mut signature.parameters)
            .chain(signature.variadic.iter_mut())
            .chain(std::iter::once(&mut signature.result))
        {
            *ty = crate::contract::map_type_symbols_with(ty, map);
        }
    }
    code.prepared_functions = Default::default();
    for name in code.globals.iter_mut().chain(&mut code.locals) {
        *name = map(*name, false);
    }
    for decl in &mut code.global_declarations {
        decl.name = map(decl.name, false);
        decl.ty = crate::contract::map_type_symbols_with(&decl.ty, map);
    }
    let base_symbol_len = code.symbols.symbols().len();
    let extra_nominal_symbols = std::mem::take(&mut code.nominal_type_symbols);
    let mut unresolved_nominal_symbols = Vec::new();
    let mut map_nominal = |id: SymbolId, owner: bool| {
        let idx = id.0 as usize;
        if idx < base_symbol_len {
            map(id, owner)
        } else if let Some(name) = extra_nominal_symbols.get(idx - base_symbol_len) {
            if let Some(found) = symbols.find(name) {
                found
            } else if let Some(pos) = unresolved_nominal_symbols.iter().position(|s| s == name) {
                SymbolId((symbols.symbols().len() + pos) as u32)
            } else {
                let pos = unresolved_nominal_symbols.len();
                unresolved_nominal_symbols.push(name.clone());
                SymbolId((symbols.symbols().len() + pos) as u32)
            }
        } else {
            map(id, owner)
        }
    };
    for ty in &mut code.nominal_types {
        *ty = crate::contract::map_type_symbols_with(ty, &mut map_nominal);
    }
    code.nominal_type_symbols = unresolved_nominal_symbols;
    for name in &mut code.global_types {
        *name = map(*name, true);
    }
    for function in &mut code.functions {
        function.name = map(function.name, false);
        signature(&mut function.signature, map);
    }
    for region in &mut code.regions {
        signature(&mut region.signature, map);
    }
    code.callable_signatures = std::mem::take(&mut code.callable_signatures)
        .into_iter()
        .map(|(sym, ty)| {
            (
                map(sym, false),
                crate::contract::map_type_symbols_with(&ty, map),
            )
        })
        .collect();
    for instruction in code
        .instructions
        .iter_mut()
        .chain(
            code.functions
                .iter_mut()
                .flat_map(|function| &mut function.instructions),
        )
        .chain(
            code.regions
                .iter_mut()
                .flat_map(|region| &mut region.instructions),
        )
    {
        match instruction {
            Instruction::Constant { value, .. } => match value {
                crate::vm::Constant::Symbol(id)
                | crate::vm::Constant::Selector(id)
                | crate::vm::Constant::Function(id) => {
                    *id = map(*id, false);
                }
                crate::vm::Constant::Int(_)
                | crate::vm::Constant::UInt(_)
                | crate::vm::Constant::Duration(_)
                | crate::vm::Constant::Uninitialized
                | crate::vm::Constant::Null
                | crate::vm::Constant::Ellipsis
                | crate::vm::Constant::Bool(_)
                | crate::vm::Constant::Number(_)
                | crate::vm::Constant::String(_)
                | crate::vm::Constant::Module(_)
                | crate::vm::Constant::Unit => {}
            },
            Instruction::GetMember { member: id, .. }
            | Instruction::SetMember { member: id, .. } => {
                *id = map(*id, false);
            }
            Instruction::Cast(cast) => {
                cast.target = crate::contract::map_type_symbols_with(&cast.target, map);
            }
            Instruction::AutoOp(op) => {
                op.target = crate::contract::map_type_symbols_with(&op.target, map);
            }
            Instruction::MakeVariant {
                type_name, variant, ..
            }
            | Instruction::IsVariant {
                type_name, variant, ..
            } => {
                *type_name = map(*type_name, true);
                *variant = map(*variant, false);
            }
            Instruction::MakeMap(map_instr) => {
                if let Some(name) = &mut map_instr.type_name {
                    *name = map(*name, true);
                }
                for name in &mut map_instr.names {
                    *name = map(*name, false);
                }
            }
            Instruction::Call(call) => {
                call.function = map(call.function, false);
                call.type_bindings = std::mem::take(&mut call.type_bindings)
                    .into_iter()
                    .map(|(name, ty)| {
                        (
                            map(name, false),
                            crate::contract::map_type_symbols_with(&ty, map),
                        )
                    })
                    .collect();
                for argument in &mut call.argument_types {
                    argument.ty = crate::contract::map_type_symbols_with(&argument.ty, map);
                }
                for label in call.labels.iter_mut().flatten() {
                    *label = map(*label, false);
                }
            }
            Instruction::CallValue(call) => {
                for label in call.labels.iter_mut().flatten() {
                    *label = map(*label, false);
                }
            }
            Instruction::InitializeParameters
            | Instruction::Panic { .. }
            | Instruction::Udf(_)
            | Instruction::Move { .. }
            | Instruction::MakeClosure { .. }
            | Instruction::LoadLocal { .. }
            | Instruction::StoreLocal { .. }
            | Instruction::LoadGlobal { .. }
            | Instruction::GlobalInitialized { .. }
            | Instruction::StoreGlobal { .. }
            | Instruction::UnaryMinus { .. }
            | Instruction::ToString { .. }
            | Instruction::FormatDebug { .. }
            | Instruction::StructuralEqual { .. }
            | Instruction::StringContains { .. }
            | Instruction::StringStartsWith { .. }
            | Instruction::StringEndsWith { .. }
            | Instruction::FormatValue(_)
            | Instruction::JoinStrings { .. }
            | Instruction::MakeTextTemplate(_)
            | Instruction::MakeOptional { .. }
            | Instruction::Binary { .. }
            | Instruction::MakeTuple { .. }
            | Instruction::MakeList { .. }
            | Instruction::VariantField { .. }
            | Instruction::TupleIndex { .. }
            | Instruction::AssertNonNull { .. }
            | Instruction::Statement { .. }
            | Instruction::Jump(_)
            | Instruction::Branch { .. }
            | Instruction::Return(_)
            | Instruction::Halt => {}
        }
    }
    code.symbols = symbols.clone();
}
