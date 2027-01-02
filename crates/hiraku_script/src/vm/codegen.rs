//! Bytecode generation from typed and register-allocated IR.
use super::BYTECODE_VERSION;
use super::Bytecode;
use super::BytecodeFunction;
use super::BytecodeRegion;
use super::CompileError;
use super::Constant;
use super::Instruction;
use super::PreparedFunctions;
use super::RegisterSlice;
use crate::HirArena;
use crate::MirConstant;
use crate::MirInstruction;
use crate::MirTerminator;
use crate::Program;
use crate::Register;
use crate::ResolvedFunction;
use crate::SymbolId;
use crate::allocate_registers;
use crate::lower_hir_to_mir;
use crate::lower_to_hir;
use crate::runtime::BuiltinManifest;
use crate::string_pool::StringPoolBuilder;
use std::collections::BTreeMap;

pub fn compile_with_manifest(
    program: &Program,
    source_hash: u64,
    manifest: &BuiltinManifest,
) -> Result<Bytecode, Vec<CompileError>> {
    compile_program(program, source_hash, manifest, None, None)
}

pub fn compile_with_project_interface(
    program: &Program,
    source_hash: u64,
    manifest: &BuiltinManifest,
    interface: &crate::project::ProjectInterface,
) -> Result<Bytecode, Vec<CompileError>> {
    compile_program(program, source_hash, manifest, Some(interface), None)
}

pub fn compile_with_hir_pass(
    program: &Program,
    source_hash: u64,
    manifest: &BuiltinManifest,
    interface: &crate::project::ProjectInterface,
    pass: &mut dyn crate::hir::HirPass,
) -> Result<Bytecode, Vec<CompileError>> {
    compile_program(program, source_hash, manifest, Some(interface), Some(pass))
}

fn compile_program(
    program: &Program,
    source_hash: u64,
    manifest: &BuiltinManifest,
    interface: Option<&crate::project::ProjectInterface>,
    pass: Option<&mut dyn crate::hir::HirPass>,
) -> Result<Bytecode, Vec<CompileError>> {
    let arena = HirArena::new();
    let mut hir = match interface {
        Some(interface) => {
            crate::hir::lower_with_project_interface(&arena, program, manifest, interface)
        }
        None => lower_to_hir(&arena, program, Some(manifest)),
    }
    .map_err(|errors| {
        errors
            .into_iter()
            .map(|error| CompileError {
                message: error.message,
                span: Some(error.span),
            })
            .collect::<Vec<_>>()
    })?;
    if let Some(pass) = pass {
        pass.run(&arena, &mut hir, manifest)?;
    }
    let mir = lower_hir_to_mir(&hir).map_err(|errors| {
        errors
            .into_iter()
            .map(|error| CompileError {
                message: error.message,
                span: Some(error.span),
            })
            .collect::<Vec<_>>()
    })?;
    let mut symbols =
        crate::SymbolInterner::from_manifest(hir.symbols.clone()).map_err(|error| {
            vec![CompileError {
                message: format!("invalid symbol manifest: {error}"),
                span: None,
            }]
        })?;
    let function_symbols = hir
        .functions
        .iter()
        .map(|function| function.name)
        .collect::<Vec<_>>();
    let mut regions = Vec::new();
    let mut strings = StringPoolBuilder::default();
    let mut debug = crate::debug::DebugInfo::default();
    let mut callable_signatures = BTreeMap::new();
    let (entry, entry_debug) = compile_register_code(
        &mir.entry,
        manifest,
        &function_symbols,
        &hir.external_callable_types,
        &mut callable_signatures,
        &mut symbols,
        &mut regions,
        &mut strings,
        &mut debug.regions,
    )?;
    debug.entry = entry_debug;
    let mut functions = Vec::with_capacity(mir.functions.len());
    for (mir_function, hir_function) in mir.functions.iter().zip(hir.functions) {
        let (code, mut code_debug) = compile_register_code(
            mir_function,
            manifest,
            &function_symbols,
            &hir.external_callable_types,
            &mut callable_signatures,
            &mut symbols,
            &mut regions,
            &mut strings,
            &mut debug.regions,
        )?;
        code_debug.track_caller = hir_function.track_caller;
        debug.functions.push(code_debug);
        functions.push(BytecodeFunction {
            name: hir_function.name,
            exported: hir_function.exported,
            signature: code.signature,
            context_count: hir_function.context_count,
            parameters: code.parameters,
            register_count: code.register_count,
            instructions: code.instructions,
        });
    }
    // Regions are emitted in postorder, so a parent's free variables include
    // its children's captures before subtracting its own bindings.
    let mut shared_locals = vec![false; hir.locals.len()];
    for index in 0..regions.len() {
        let region = &regions[index];
        let mut owned: std::collections::BTreeSet<_> = region.parameters.iter().copied().collect();
        let mut captures = std::collections::BTreeSet::new();
        for instruction in &region.instructions {
            match instruction {
                Instruction::StoreLocal {
                    local,
                    initialize: true,
                    ..
                } => {
                    owned.insert(*local);
                }
                Instruction::LoadLocal { local, .. }
                | Instruction::StoreLocal {
                    local,
                    initialize: false,
                    ..
                } => {
                    captures.insert(*local);
                }
                Instruction::MakeClosure { region, .. } => {
                    captures.extend(regions[*region as usize].captures.iter().copied());
                }
                _ => {}
            }
        }
        captures.retain(|local| !owned.contains(local));
        for local in &captures {
            shared_locals[*local as usize] = true;
        }
        regions[index].captures = captures.into_iter().collect();
    }
    let hir_base = hir.symbols.symbols().len();
    let final_symbols = symbols.manifest();
    let final_base = final_symbols.symbols().len();
    let mut nominal_type_symbols = Vec::new();
    let nominal_types = hir
        .nominal_types
        .iter()
        .map(|ty| {
            crate::contract::map_type_symbols(ty, &mut |id| {
                let idx = id.0 as usize;
                if idx < hir_base {
                    id
                } else if let Some(name) = hir.nominal_type_symbols.get(idx - hir_base) {
                    if let Some(existing) = final_symbols.find(name) {
                        existing
                    } else if let Some(pos) = nominal_type_symbols.iter().position(|s| s == name) {
                        SymbolId((final_base + pos) as u32)
                    } else {
                        let pos = nominal_type_symbols.len();
                        nominal_type_symbols.push(name.clone());
                        SymbolId((final_base + pos) as u32)
                    }
                } else {
                    id
                }
            })
        })
        .collect();
    Ok(Bytecode {
        debug: std::sync::Arc::new(debug),
        version: BYTECODE_VERSION,
        source_hash,
        builtin_manifest_hash: manifest.hash(),
        symbols: final_symbols,
        global_types: hir.global_types.clone(),
        strings: strings.finish(),
        globals: hir.globals.iter().map(|global| global.name).collect(),
        global_declarations: hir
            .globals
            .iter()
            .map(|global| super::GlobalDeclaration {
                name: global.name,
                ty: hir
                    .types
                    .get(global.ty)
                    .cloned()
                    .unwrap_or(crate::ScriptType::Any),
                mutable: global.mutable,
                declared: global.span.is_some(),
                embedding_owned: global.embedding_owned,
            })
            .collect(),
        nominal_types,
        nominal_type_symbols,
        global_layout: None,
        global_slots: Vec::new(),
        locals: hir.locals.iter().map(|local| local.name).collect(),
        local_count: hir.locals.len() as u32,
        shared_locals,
        register_count: entry.register_count,
        instructions: entry.instructions,
        functions,
        regions,
        callable_signatures,
        linked_callables: Default::default(),
        prepared_functions: PreparedFunctions::default(),
    })
}

fn compile_register_code(
    function: &crate::MirFunction,
    manifest: &BuiltinManifest,
    function_symbols: &[SymbolId],
    external_callable_types: &BTreeMap<SymbolId, crate::ScriptType>,
    callable_signatures: &mut BTreeMap<SymbolId, crate::ScriptType>,
    symbols: &mut crate::SymbolInterner,
    regions: &mut Vec<BytecodeRegion>,
    strings: &mut StringPoolBuilder,
    region_debug: &mut Vec<crate::debug::CodeDebugInfo>,
) -> Result<(BytecodeRegion, crate::debug::CodeDebugInfo), Vec<CompileError>> {
    let mut region_ids = Vec::with_capacity(function.regions.len());
    for region in &function.regions {
        let (compiled, debug) = compile_register_code(
            region,
            manifest,
            function_symbols,
            external_callable_types,
            callable_signatures,
            symbols,
            regions,
            strings,
            region_debug,
        )?;
        let id = regions.len() as u32;
        regions.push(compiled);
        region_debug.push(debug);
        region_ids.push(id);
    }
    let allocation = allocate_registers(function).map_err(|error| {
        vec![CompileError {
            message: format!("register allocation failed: {error:?}"),
            span: None,
        }]
    })?;
    let (instructions, register_count, debug) = emit_function(
        function,
        &allocation,
        manifest,
        function_symbols,
        external_callable_types,
        callable_signatures,
        &region_ids,
        symbols,
        strings,
    )?;
    Ok((
        BytecodeRegion {
            captures: Vec::new(),
            signature: function.signature.clone(),
            context_count: function.context_count,
            parameters: function
                .parameters
                .iter()
                .map(|parameter| parameter.0)
                .collect(),
            register_count,
            instructions,
        },
        debug,
    ))
}

fn emit_function(
    function: &crate::MirFunction,
    allocation: &crate::RegisterAllocation,
    manifest: &BuiltinManifest,
    function_symbols: &[SymbolId],
    external_callable_types: &BTreeMap<SymbolId, crate::ScriptType>,
    callable_signatures: &mut BTreeMap<SymbolId, crate::ScriptType>,
    region_ids: &[u32],
    symbols: &mut crate::SymbolInterner,
    strings: &mut StringPoolBuilder,
) -> Result<(Vec<Instruction>, u16, crate::debug::CodeDebugInfo), Vec<CompileError>> {
    let register = |virtual_register| {
        allocation
            .register_for(virtual_register)
            .expect("MIR virtual register was allocated")
    };
    let mut blocks = Vec::with_capacity(function.blocks.len());
    let mut max_window = 0usize;
    for block in &function.blocks {
        let mut emitted = Vec::new();
        let mut locations = BTreeMap::new();
        for instruction in &block.instructions {
            let scalar = match instruction {
                MirInstruction::Panic { message, .. } => Instruction::Panic {
                    message: register(*message),
                },
                MirInstruction::Udf(reason) => Instruction::Udf(strings.intern(reason.clone())),
                MirInstruction::MakeClosure { dst, region } => Instruction::MakeClosure {
                    dst: register(*dst),
                    region: *region_ids.get(*region as usize).ok_or_else(|| {
                        vec![CompileError {
                            message: format!("unknown closure region {region}"),
                            span: None,
                        }]
                    })?,
                },
                MirInstruction::Constant { dst, value } => {
                    let value = match value {
                        MirConstant::Function(ResolvedFunction::Builtin(builtin)) => {
                            let name = manifest.callable_name(*builtin).ok_or_else(|| {
                                vec![CompileError {
                                    message: format!(
                                        "native callable {builtin:?} has no public symbol"
                                    ),
                                    span: None,
                                }]
                            })?;
                            let sym = symbols.intern(name);
                            callable_signatures.entry(sym).or_insert_with(|| {
                                manifest.signature(*builtin).map_or(
                                    crate::ScriptType::Function,
                                    |sig| {
                                        if sig.variadic.is_some() {
                                            crate::ScriptType::Function
                                        } else {
                                            crate::ScriptType::Callable {
                                                contexts: Vec::new(),
                                                receiver: sig.receiver.clone().map(Box::new),
                                                parameters: sig.parameters.clone(),
                                                result: Box::new(sig.result.clone()),
                                            }
                                        }
                                    },
                                )
                            });
                            Constant::Function(sym)
                        }
                        MirConstant::Function(ResolvedFunction::User(function)) => {
                            Constant::Function(
                                *function_symbols.get(function.0 as usize).ok_or_else(|| {
                                    vec![CompileError {
                                        message: format!("unknown script function {function:?}"),
                                        span: None,
                                    }]
                                })?,
                            )
                        }
                        MirConstant::Function(ResolvedFunction::External(symbol)) => {
                            if let Some(ty) = external_callable_types.get(symbol) {
                                callable_signatures
                                    .entry(*symbol)
                                    .or_insert_with(|| ty.clone());
                            }
                            Constant::Function(*symbol)
                        }
                        MirConstant::Function(ResolvedFunction::Dynamic) => {
                            return Err(vec![CompileError {
                                message: "a dynamic function cannot be used as a constant".into(),
                                span: None,
                            }]);
                        }
                        value => constant(value.clone(), strings),
                    };
                    Instruction::Constant {
                        dst: register(*dst),
                        value,
                    }
                }
                MirInstruction::LoadLocal { dst, local } => Instruction::LoadLocal {
                    dst: register(*dst),
                    local: local.0,
                },
                MirInstruction::StoreLocal {
                    local,
                    src,
                    initialize,
                } => Instruction::StoreLocal {
                    local: local.0,
                    src: register(*src),
                    initialize: *initialize,
                },
                MirInstruction::LoadGlobal { dst, global } => Instruction::LoadGlobal {
                    dst: register(*dst),
                    global: global.0,
                },
                MirInstruction::GlobalInitialized { dst, global } => {
                    Instruction::GlobalInitialized {
                        dst: register(*dst),
                        global: global.0,
                    }
                }
                MirInstruction::StoreGlobal { global, src } => Instruction::StoreGlobal {
                    global: global.0,
                    src: register(*src),
                },
                MirInstruction::GetMember {
                    dst,
                    object,
                    member,
                    safe,
                    optional_field,
                } => Instruction::GetMember {
                    dst: register(*dst),
                    object: register(*object),
                    member: *member,
                    safe: *safe,
                    optional_field: *optional_field,
                },
                MirInstruction::SetMember {
                    dst,
                    object,
                    member,
                    value,
                } => Instruction::SetMember {
                    dst: register(*dst),
                    object: register(*object),
                    member: *member,
                    value: register(*value),
                },
                MirInstruction::UnaryMinus { dst, value } => Instruction::UnaryMinus {
                    dst: register(*dst),
                    value: register(*value),
                },
                MirInstruction::ToString { dst, value } => Instruction::ToString {
                    dst: register(*dst),
                    value: register(*value),
                },
                MirInstruction::FormatDebug { dst, value } => Instruction::FormatDebug {
                    dst: register(*dst),
                    value: register(*value),
                },
                MirInstruction::StructuralEqual { dst, left, right } => {
                    Instruction::StructuralEqual {
                        dst: register(*dst),
                        left: register(*left),
                        right: register(*right),
                    }
                }
                MirInstruction::StringContains { dst, left, right } => {
                    Instruction::StringContains {
                        dst: register(*dst),
                        left: register(*left),
                        right: register(*right),
                    }
                }
                MirInstruction::StringStartsWith { dst, left, right } => {
                    Instruction::StringStartsWith {
                        dst: register(*dst),
                        left: register(*left),
                        right: register(*right),
                    }
                }
                MirInstruction::StringEndsWith { dst, left, right } => {
                    Instruction::StringEndsWith {
                        dst: register(*dst),
                        left: register(*left),
                        right: register(*right),
                    }
                }
                MirInstruction::FormatValue { dst, value, spec } => {
                    Instruction::FormatValue(Box::new(super::FormatValueInstruction {
                        dst: register(*dst),
                        value: register(*value),
                        spec: *spec,
                    }))
                }
                MirInstruction::JoinStrings { dst, values } => {
                    let values = emit_register_window(
                        &mut emitted,
                        allocation.register_count,
                        values.iter().map(|value| register(*value)),
                    )?;
                    max_window = max_window.max(values.count as usize);
                    Instruction::JoinStrings {
                        dst: register(*dst),
                        values,
                    }
                }
                MirInstruction::MakeTextTemplate {
                    dst,
                    source,
                    id,
                    captures,
                } => {
                    let values = emit_register_window(
                        &mut emitted,
                        allocation.register_count,
                        captures.iter().map(|(_, value)| register(*value)),
                    )?;
                    max_window = max_window.max(captures.len());
                    Instruction::MakeTextTemplate(Box::new(super::TextTemplateInstruction {
                        dst: register(*dst),
                        source: strings.intern(source.clone()),
                        id: id.as_ref().map(|id| strings.intern(id.clone())),
                        paths: captures
                            .iter()
                            .map(|(path, _)| strings.intern(path.clone()))
                            .collect(),
                        values,
                    }))
                }
                MirInstruction::Cast {
                    dst,
                    value,
                    target,
                    mode,
                } => Instruction::Cast(Box::new(super::CastInstruction {
                    dst: register(*dst),
                    value: register(*value),
                    target: target.clone(),
                    mode: *mode,
                })),
                MirInstruction::AutoOp {
                    dst,
                    op,
                    value,
                    target,
                } => Instruction::AutoOp(Box::new(super::AutoOpInstruction {
                    dst: register(*dst),
                    op: *op,
                    value: value.map(&register),
                    target: target.clone(),
                })),
                MirInstruction::MakeOptional { dst, value } => Instruction::MakeOptional {
                    dst: register(*dst),
                    value: register(*value),
                },
                MirInstruction::Binary {
                    dst,
                    op,
                    left,
                    right,
                } => Instruction::Binary {
                    dst: register(*dst),
                    op: *op,
                    left: register(*left),
                    right: register(*right),
                },
                MirInstruction::MakeTuple { dst, values } => {
                    let slice = emit_register_window(
                        &mut emitted,
                        allocation.register_count,
                        values.iter().map(|value| register(*value)),
                    )?;
                    max_window = max_window.max(values.len());
                    Instruction::MakeTuple {
                        dst: register(*dst),
                        values: slice,
                    }
                }
                MirInstruction::MakeList { dst, values } => {
                    let slice = emit_register_window(
                        &mut emitted,
                        allocation.register_count,
                        values.iter().map(|value| register(*value)),
                    )?;
                    max_window = max_window.max(values.len());
                    Instruction::MakeList {
                        dst: register(*dst),
                        values: slice,
                    }
                }
                MirInstruction::Move { dst, src } => Instruction::Move {
                    dst: register(*dst),
                    src: register(*src),
                },
                MirInstruction::IsVariant {
                    dst,
                    value,
                    type_name,
                    variant,
                } => Instruction::IsVariant {
                    dst: register(*dst),
                    value: register(*value),
                    type_name: *type_name,
                    variant: *variant,
                },
                MirInstruction::VariantField { dst, value, index } => Instruction::VariantField {
                    dst: register(*dst),
                    value: register(*value),
                    index: *index,
                },
                MirInstruction::TupleIndex {
                    dst,
                    object,
                    index,
                    safe,
                } => Instruction::TupleIndex {
                    dst: register(*dst),
                    object: register(*object),
                    index: *index,
                    safe: *safe,
                },
                MirInstruction::MakeVariant {
                    dst,
                    type_name,
                    variant,
                    values,
                } => {
                    let slice = emit_register_window(
                        &mut emitted,
                        allocation.register_count,
                        values.iter().map(|value| register(*value)),
                    )?;
                    max_window = max_window.max(values.len());
                    Instruction::MakeVariant {
                        dst: register(*dst),
                        type_name: *type_name,
                        variant: *variant,
                        values: slice,
                    }
                }
                MirInstruction::MakeMap {
                    dst,
                    type_name,
                    fields,
                } => {
                    let slice = emit_register_window(
                        &mut emitted,
                        allocation.register_count,
                        fields.iter().map(|(_, value)| register(*value)),
                    )?;
                    max_window = max_window.max(fields.len());
                    Instruction::MakeMap(Box::new(super::MakeMapInstruction {
                        dst: register(*dst),
                        type_name: *type_name,
                        names: fields.iter().map(|(name, _)| *name).collect(),
                        values: slice,
                    }))
                }
                MirInstruction::Call {
                    type_bindings,
                    span: _,
                    dst,
                    function: ResolvedFunction::Builtin(builtin),
                    receiver,
                    dynamic_callee: None,
                    arguments,
                    argument_types,
                } => {
                    let name = manifest.callable_name(*builtin).ok_or_else(|| {
                        vec![CompileError {
                            message: format!("native callable {:?} has no public symbol", builtin),
                            span: None,
                        }]
                    })?;
                    let function = symbols.intern(name);
                    let slice = emit_register_window(
                        &mut emitted,
                        allocation.register_count,
                        arguments.iter().map(|(_, value)| register(*value)),
                    )?;
                    max_window = max_window.max(arguments.len());
                    Instruction::Call(Box::new(super::CallInstruction {
                        type_bindings: type_bindings.clone(),
                        dst: register(*dst),
                        function,
                        receiver: receiver.map(register),
                        argument_types: argument_types.clone().into_boxed_slice(),
                        labels: arguments.iter().map(|(label, _)| *label).collect(),
                        arguments: slice,
                    }))
                }
                MirInstruction::Call {
                    type_bindings,
                    span: _,
                    dst,
                    function: ResolvedFunction::External(function),
                    receiver,
                    dynamic_callee: None,
                    arguments,
                    argument_types,
                } => {
                    let slice = emit_register_window(
                        &mut emitted,
                        allocation.register_count,
                        arguments.iter().map(|(_, value)| register(*value)),
                    )?;
                    max_window = max_window.max(arguments.len());
                    Instruction::Call(Box::new(super::CallInstruction {
                        type_bindings: type_bindings.clone(),
                        dst: register(*dst),
                        function: *function,
                        receiver: receiver.map(register),
                        argument_types: argument_types.clone().into_boxed_slice(),
                        labels: arguments.iter().map(|(label, _)| *label).collect(),
                        arguments: slice,
                    }))
                }
                MirInstruction::Call {
                    type_bindings,
                    span: _,
                    dst,
                    function: ResolvedFunction::User(function),
                    receiver: None,
                    dynamic_callee: None,
                    arguments,
                    argument_types,
                } => {
                    let function = *function_symbols.get(function.0 as usize).ok_or_else(|| {
                        vec![CompileError {
                            message: format!("unknown script function {:?}", function),
                            span: None,
                        }]
                    })?;
                    let slice = emit_register_window(
                        &mut emitted,
                        allocation.register_count,
                        arguments.iter().map(|(_, value)| register(*value)),
                    )?;
                    max_window = max_window.max(arguments.len());
                    Instruction::Call(Box::new(super::CallInstruction {
                        type_bindings: type_bindings.clone(),
                        dst: register(*dst),
                        function,
                        receiver: None,
                        argument_types: argument_types.clone().into_boxed_slice(),
                        labels: arguments.iter().map(|(label, _)| *label).collect(),
                        arguments: slice,
                    }))
                }
                MirInstruction::Call {
                    span: _,
                    dst,
                    function: ResolvedFunction::Dynamic,
                    receiver: None,
                    dynamic_callee: Some(callee),
                    arguments,
                    ..
                } => {
                    let slice = emit_register_window(
                        &mut emitted,
                        allocation.register_count,
                        arguments.iter().map(|(_, value)| register(*value)),
                    )?;
                    max_window = max_window.max(arguments.len());
                    Instruction::CallValue(Box::new(super::CallValueInstruction {
                        dst: register(*dst),
                        callee: register(*callee),
                        labels: arguments.iter().map(|(label, _)| *label).collect(),
                        arguments: slice,
                    }))
                }
                MirInstruction::Call { .. } => {
                    return Err(vec![CompileError {
                        message: "dynamic and user calls are not implemented in register bytecode"
                            .into(),
                        span: None,
                    }]);
                }
                MirInstruction::AssertNonNull { dst, value, .. } => Instruction::AssertNonNull {
                    dst: register(*dst),
                    value: register(*value),
                },
                MirInstruction::Statement {
                    value,
                    string,
                    emit_value,
                    ..
                } => Instruction::Statement {
                    value: register(*value),
                    string: *string,
                    emit_value: *emit_value,
                },
            };
            if let MirInstruction::Panic { span, .. }
            | MirInstruction::AssertNonNull { span, .. }
            | MirInstruction::Call { span, .. }
            | MirInstruction::Statement { span, .. } = instruction
            {
                locations.insert(emitted.len(), *span);
            }
            emitted.push(scalar);
        }
        blocks.push((emitted, block.terminator.clone(), locations));
    }
    let mut starts = Vec::with_capacity(blocks.len());
    let mut offset = usize::from(!function.parameters.is_empty());
    for (instructions, _, _) in &blocks {
        starts.push(offset);
        offset += instructions.len() + 1;
    }
    let mut output = Vec::with_capacity(offset);
    if !function.parameters.is_empty() {
        output.push(Instruction::InitializeParameters);
    }
    let mut debug = crate::debug::CodeDebugInfo::default();
    for (mut instructions, terminator, locations) in blocks {
        debug.locations.extend(
            locations
                .into_iter()
                .map(|(pc, span)| (u32::try_from(output.len() + pc).expect("bytecode pc fits u32"), span)),
        );
        output.append(&mut instructions);
        output.push(match terminator {
            MirTerminator::Jump(target) => Instruction::Jump(starts[target.0 as usize]),
            MirTerminator::Branch {
                condition,
                then_block,
                else_block,
            } => Instruction::Branch {
                condition: register(condition),
                then_target: starts[then_block.0 as usize],
                else_target: starts[else_block.0 as usize],
            },
            MirTerminator::Return(value) => Instruction::Return(value.map(register)),
            MirTerminator::Halt => Instruction::Halt,
            MirTerminator::Unset => {
                return Err(vec![CompileError {
                    message: "MIR block has no terminator".into(),
                    span: None,
                }]);
            }
        });
    }
    debug.locations.shrink_to_fit();
    let register_count = usize::from(allocation.register_count)
        .checked_add(max_window)
        .and_then(|count| u16::try_from(count).ok())
        .ok_or_else(|| {
            vec![CompileError {
                message: "register frame exceeds u16 capacity".into(),
                span: None,
            }]
        })?;
    Ok((output, register_count, debug))
}

fn emit_register_window(
    output: &mut Vec<Instruction>,
    start: u16,
    values: impl IntoIterator<Item = Register>,
) -> Result<RegisterSlice, Vec<CompileError>> {
    let values = values.into_iter().collect::<Vec<_>>();
    for (offset, src) in values.iter().copied().enumerate() {
        let offset = u16::try_from(offset).map_err(|_| {
            vec![CompileError {
                message: "argument window exceeds u16 capacity".into(),
                span: None,
            }]
        })?;
        let dst = Register(start.checked_add(offset).ok_or_else(|| {
            vec![CompileError {
                message: "argument window exceeds u16 capacity".into(),
                span: None,
            }]
        })?);
        output.push(Instruction::Move { dst, src });
    }
    Ok(RegisterSlice {
        start: Register(start),
        count: values.len() as u32,
    })
}

fn constant(value: MirConstant, strings: &mut StringPoolBuilder) -> Constant {
    match value {
        MirConstant::Uninitialized => Constant::Uninitialized,
        MirConstant::Null => Constant::Null,
        MirConstant::Unit => Constant::Unit,
        MirConstant::Ellipsis => Constant::Ellipsis,
        MirConstant::Bool(value) => Constant::Bool(value),
        MirConstant::Number(value) => Constant::Number(value),
        MirConstant::Int(value) => Constant::Int(value),
        MirConstant::UInt(value) => Constant::UInt(value),
        MirConstant::Duration(value) => Constant::Duration(value),
        MirConstant::String(value) => Constant::String(strings.intern(value)),
        MirConstant::Module(value) => Constant::Module(strings.intern(value)),
        MirConstant::Symbol(value) => Constant::Symbol(value),
        MirConstant::Selector(value) => Constant::Selector(value),
        MirConstant::Function(_) => unreachable!("function constants require symbol resolution"),
    }
}
