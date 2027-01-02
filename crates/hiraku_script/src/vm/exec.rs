//! Register execution and host-facing VM operations.
use super::BYTECODE_VERSION;
use super::Bytecode;
use super::CallFrame;
use super::CodeLocation;
use super::Constant;
use super::Instruction;
use super::RegisterSlice;
use super::SymbolCall;
use super::Vm;
use super::VmError;
use super::VmEvent;
use super::VmStatus;
use super::cast_value_with_heap;
use super::default_value;
use super::deserialize_value_with_heap;
use super::serialize_value_with_heap;
use super::duration_error;
use super::get_member;
use super::set_member;
use crate::Register;
use crate::RegisterFrame;
use crate::Span;
use crate::StatementValue;
use crate::StringId;
use crate::SymbolId;
use crate::runtime::CallArgument;
use crate::runtime::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

impl Vm {
    pub fn new(bytecode: impl Into<Arc<Bytecode>>) -> Result<Self, VmError> {
        Self::with_strings(bytecode, Default::default())
    }

    /// Use a session-owned pool instead of the bounded process-wide default.
    pub fn with_strings(
        bytecode: impl Into<Arc<Bytecode>>,
        strings: crate::SharedStrings,
    ) -> Result<Self, VmError> {
        let bytecode = bytecode.into();
        if bytecode.version != BYTECODE_VERSION {
            return Err(VmError::UnsupportedBytecode(bytecode.version));
        }
        Self::admit_initial_frame(&bytecode, bytecode.register_count)?;
        bytecode.prepare_strings(&strings);
        Ok(Self {
            module: None,
            linked_modules: Default::default(),
            outer_frame_depth: 0,
            outer_frame_slots: 0,
            suspended_slots: 0,
            suspended_bytes: 0,
            outer_value_bytes: 0,
            type_bytes: 0,
            registers: RegisterFrame::with_len(bytecode.register_count as usize, strings.clone()),
            type_bindings: Default::default(),
            locals: RegisterFrame::with_len(bytecode.local_count as usize, strings.clone()),
            globals: crate::GlobalFrame::for_bytecode(&bytecode, strings.clone()),
            shared_globals: bytecode.global_layout.is_some(),
            bytecode,
            pc: 0,
            waiting_destination: None,
            status: VmStatus::Ready,
            location: CodeLocation::Entry,
            call_stack: Vec::new(),
            objects: crate::ObjectHeap::with_strings(strings),
        })
    }

    pub fn from_closure(
        bytecode: impl Into<Arc<Bytecode>>,
        closure: &Value,
    ) -> Result<Self, VmError> {
        let bytecode = bytecode.into();
        crate::objects::graph::admit(closure)?;
        bytecode.prepare_default_strings();
        let mut objects = crate::ObjectHeap::default();
        let closure = objects.import(closure.clone())?;
        let Value::Closure {
            region,
            captures,
            type_bindings,
            ..
        } = &closure
        else {
            return Err(VmError::TypeMismatch("expected Function"));
        };
        if bytecode.version != BYTECODE_VERSION {
            return Err(VmError::UnsupportedBytecode(bytecode.version));
        }
        let code = bytecode
            .regions
            .get(*region as usize)
            .ok_or(VmError::UnknownRegion(*region))?;
        if captures.len() != bytecode.local_count as usize {
            return Err(VmError::FrameShapeMismatch);
        }
        Self::admit_initial_frame(&bytecode, code.register_count)?;
        Ok(Self {
            module: None,
            linked_modules: Default::default(),
            outer_frame_depth: 0,
            outer_frame_slots: 0,
            suspended_slots: 0,
            suspended_bytes: 0,
            outer_value_bytes: 0,
            type_bytes: crate::objects::graph::admit_types(type_bindings.iter().map(|(_, ty)| ty))?.1,
            registers: RegisterFrame::new(code.register_count),
            locals: RegisterFrame::from_values(captures.clone(), Default::default())?,
            type_bindings: type_bindings.iter().cloned().collect(),
            globals: crate::GlobalFrame::for_bytecode(&bytecode, Default::default()),
            shared_globals: bytecode.global_layout.is_some(),
            bytecode,
            pc: 0,
            waiting_destination: None,
            status: VmStatus::Ready,
            location: CodeLocation::Region(*region),
            call_stack: Vec::new(),
            objects,
        })
    }

    /// Creates an independent VM invocation from a save-safe function value.
    pub fn from_callable(
        bytecode: impl Into<Arc<Bytecode>>,
        callable: &Value,
        mut arguments: Vec<Value>,
    ) -> Result<Self, VmError> {
        crate::objects::graph::admit_owned_values(&mut arguments)?;
        crate::objects::graph::admit(callable)?;
        let bytecode = bytecode.into();
        match callable {
            Value::Closure { region, .. } => {
                let metadata = bytecode
                    .regions
                    .get(*region as usize)
                    .ok_or(VmError::UnknownRegion(*region))?;
                if metadata.parameters.len() != arguments.len() {
                    return Err(VmError::FunctionArity {
                        expected: metadata.parameters.len(),
                        actual: arguments.len(),
                    });
                }
                let mut vm = Self::from_closure(bytecode, callable)?;
                for (index, value) in arguments.into_iter().enumerate() {
                    let local = vm.bytecode.regions[*region as usize].parameters[index];
                    let value = vm.objects.import(value)?;
                    vm.set_local(local, value)?;
                }
                Ok(vm)
            }
            Value::Function { symbol, .. } => {
                let index = bytecode
                    .function_index(*symbol)
                    .ok_or(VmError::UnknownSymbol(*symbol))?;
                Self::from_function(bytecode, index as u32, arguments)
            }
            _ => Err(VmError::TypeMismatch("expected Function")),
        }
    }

    pub fn from_function(
        bytecode: impl Into<Arc<Bytecode>>,
        function: u32,
        mut arguments: Vec<Value>,
    ) -> Result<Self, VmError> {
        crate::objects::graph::admit_owned_values(&mut arguments)?;
        let bytecode = bytecode.into();
        bytecode.prepare_default_strings();
        let metadata = bytecode
            .functions
            .get(function as usize)
            .ok_or(VmError::UnknownFunction(function))?;
        if bytecode.version != BYTECODE_VERSION {
            return Err(VmError::UnsupportedBytecode(bytecode.version));
        }
        if metadata.parameters.len() != arguments.len() {
            return Err(VmError::FunctionArity {
                expected: metadata.parameters.len(),
                actual: arguments.len(),
            });
        }
        let register_count = metadata.register_count;
        Self::admit_initial_frame(&bytecode, register_count)?;
        let mut vm = Self {
            module: None,
            linked_modules: Default::default(),
            outer_frame_depth: 0,
            outer_frame_slots: 0,
            suspended_slots: 0,
            suspended_bytes: 0,
            outer_value_bytes: 0,
            type_bytes: 0,
            type_bindings: Default::default(),
            registers: RegisterFrame::new(register_count),
            locals: RegisterFrame::with_len(bytecode.local_count as usize, Default::default()),
            globals: crate::GlobalFrame::for_bytecode(&bytecode, Default::default()),
            shared_globals: bytecode.global_layout.is_some(),
            bytecode,
            pc: 0,
            waiting_destination: None,
            status: VmStatus::Ready,
            location: CodeLocation::Function(function),
            call_stack: Vec::new(),
            objects: crate::ObjectHeap::default(),
        };
        for (index, value) in arguments.into_iter().enumerate() {
            let local = vm.bytecode.functions[function as usize].parameters[index];
            let value = vm.objects.import(value)?;
            vm.set_local(local, value)?;
        }
        Ok(vm)
    }

    /// Internal fast path for `LinkedVm` when `callable` and `arguments` have
    /// already been admitted and imported into the linked execution's shared `ObjectHeap`.
    pub(crate) fn from_imported_closure(
        bytecode: Arc<Bytecode>,
        region: u32,
        captures: Vec<Value>,
        type_bindings: Vec<(SymbolId, crate::ScriptType)>,
        arguments: Vec<Value>,
    ) -> Result<Self, VmError> {
        if bytecode.version != BYTECODE_VERSION {
            return Err(VmError::UnsupportedBytecode(bytecode.version));
        }
        bytecode.prepare_default_strings();
        let code = bytecode
            .regions
            .get(region as usize)
            .ok_or(VmError::UnknownRegion(region))?;
        if code.parameters.len() != arguments.len() {
            return Err(VmError::FunctionArity {
                expected: code.parameters.len(),
                actual: arguments.len(),
            });
        }
        if captures.len() != bytecode.local_count as usize {
            return Err(VmError::FrameShapeMismatch);
        }
        Self::admit_initial_frame(&bytecode, code.register_count)?;
        let type_bytes =
            crate::objects::graph::admit_types(type_bindings.iter().map(|(_, ty)| ty))?.1;
        let mut locals = RegisterFrame::from_admitted_values(captures, Default::default())?;
        for (index, value) in arguments.into_iter().enumerate() {
            let local = code.parameters[index];
            locals
                .set(local as usize, value)
                .map_err(|error| match error {
                    VmError::InvalidRegister(_) => VmError::InvalidLocal(local),
                    error => error,
                })?;
        }
        Ok(Self {
            module: None,
            linked_modules: Default::default(),
            outer_frame_depth: 0,
            outer_frame_slots: 0,
            suspended_slots: 0,
            suspended_bytes: 0,
            outer_value_bytes: 0,
            type_bytes,
            registers: RegisterFrame::new(code.register_count),
            locals,
            type_bindings: type_bindings.into_iter().collect(),
            globals: crate::GlobalFrame::for_bytecode(&bytecode, Default::default()),
            shared_globals: bytecode.global_layout.is_some(),
            bytecode,
            pc: 0,
            waiting_destination: None,
            status: VmStatus::Ready,
            location: CodeLocation::Region(region),
            call_stack: Vec::new(),
            objects: crate::ObjectHeap::default(),
        })
    }

    /// Internal fast path for `LinkedVm` when `arguments` have already been
    /// admitted and imported into the linked execution's shared `ObjectHeap`.
    pub(crate) fn from_imported_function(
        bytecode: Arc<Bytecode>,
        function: u32,
        arguments: Vec<Value>,
    ) -> Result<Self, VmError> {
        if bytecode.version != BYTECODE_VERSION {
            return Err(VmError::UnsupportedBytecode(bytecode.version));
        }
        bytecode.prepare_default_strings();
        let metadata = bytecode
            .functions
            .get(function as usize)
            .ok_or(VmError::UnknownFunction(function))?;
        if metadata.parameters.len() != arguments.len() {
            return Err(VmError::FunctionArity {
                expected: metadata.parameters.len(),
                actual: arguments.len(),
            });
        }
        let register_count = metadata.register_count;
        Self::admit_initial_frame(&bytecode, register_count)?;
        let mut locals = RegisterFrame::with_len(bytecode.local_count as usize, Default::default());
        for (index, value) in arguments.into_iter().enumerate() {
            let local = metadata.parameters[index];
            locals
                .set(local as usize, value)
                .map_err(|error| match error {
                    VmError::InvalidRegister(_) => VmError::InvalidLocal(local),
                    error => error,
                })?;
        }
        Ok(Self {
            module: None,
            linked_modules: Default::default(),
            outer_frame_depth: 0,
            outer_frame_slots: 0,
            suspended_slots: 0,
            suspended_bytes: 0,
            outer_value_bytes: 0,
            type_bytes: 0,
            type_bindings: Default::default(),
            registers: RegisterFrame::new(register_count),
            locals,
            globals: crate::GlobalFrame::for_bytecode(&bytecode, Default::default()),
            shared_globals: bytecode.global_layout.is_some(),
            bytecode,
            pc: 0,
            waiting_destination: None,
            status: VmStatus::Ready,
            location: CodeLocation::Function(function),
            call_stack: Vec::new(),
            objects: crate::ObjectHeap::default(),
        })
    }

    pub fn step(&mut self) -> Result<Option<VmEvent>, VmError> {
        self.step_with_budget(&mut 10_000)
    }

    /// The caller may share a budget across events and linked function calls.
    /// Exhaustion preserves the exact execution state and requires no `resume`.
    pub fn step_with_budget(&mut self, remaining: &mut u32) -> Result<Option<VmEvent>, VmError> {
        if self.status != VmStatus::Ready {
            return Ok(None);
        }
        if let Some(layout) = &self.bytecode.global_layout {
            if !self.globals.matches(layout) {
                return Err(VmError::FrameShapeMismatch);
            }
        }
        self.globals.freeze_read_only(&mut self.objects)?;
        let bytecode = Arc::clone(&self.bytecode);
        loop {
            if *remaining == 0 {
                return Ok(Some(VmEvent::BudgetExhausted));
            }
            // Validate after the embedding has installed the execution heap.
            // This also covers linked calls and restored function-entry frames.
            if self.pc == 0 {
                self.validate_function_arguments()?;
            }
            *remaining -= 1;
            let instruction = bytecode
                .instructions_at(self.location)
                .get(self.pc)
                .ok_or(VmError::InvalidProgramCounter(self.pc))?;
            // Check known script/closure entries before advancing the caller.
            match instruction {
                Instruction::Call(call) => {
                    self.slice_bytes(call.arguments)?;
                    if call.receiver.is_none() && let Some(index) = bytecode.function_index(call.function) { self.admit_call(bytecode.functions[index].register_count)?; }
                }
                Instruction::CallValue(call) => {
                    self.slice_bytes(call.arguments)?;
                    match self.read(call.callee)? {
                        Value::Closure { module, region, .. } if module.is_none() || module == self.module => {
                            let code = bytecode.regions.get(region as usize).ok_or(VmError::UnknownRegion(region))?;
                            self.admit_call(code.register_count)?;
                        }
                        Value::Function { module, symbol } if module.is_none() || module == self.module => {
                            if let Some(index) = bytecode.function_index(symbol) { self.admit_call(bytecode.functions[index].register_count)?; }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
            self.pc += 1;
            match *instruction {
                Instruction::InitializeParameters => {
                    let parameters = match self.location {
                        CodeLocation::Function(index) => {
                            bytecode.functions[index as usize].parameters.as_slice()
                        }
                        CodeLocation::Region(index) => {
                            bytecode.regions[index as usize].parameters.as_slice()
                        }
                        CodeLocation::Entry => &[],
                    };
                    for &local in parameters {
                        if bytecode.shared_locals[local as usize] {
                            let value = self
                                .locals
                                .get(local as usize)
                                .ok_or(VmError::InvalidLocal(local))?;
                            self.write_local(local, value, true)?;
                        }
                    }
                }
                Instruction::Panic { message } => {
                    let Value::String(message) = self.read(message)? else {
                        return Err(VmError::UndefinedInstruction(
                            "panic expects a String".into(),
                        ));
                    };
                    return Err(self.panic_error(message.clone()));
                }
                Instruction::Udf(reason) => {
                    return Err(VmError::UndefinedInstruction(
                        self.string(reason)?.to_owned(),
                    ));
                }
                Instruction::Constant { dst, value } => {
                    if self.registers.uses_default_strings() {
                        let interned = match value {
                            Constant::String(id) => bytecode
                                .default_string_spur(id)
                                .map(|spur| (crate::value_heap::STRING, spur, bytecode.strings.get(id).map_or(0, str::len))),
                            Constant::Module(id) => bytecode
                                .default_string_spur(id)
                                .map(|spur| (crate::value_heap::MODULE, spur, bytecode.strings.get(id).map_or(0, str::len))),
                            Constant::Symbol(symbol) => bytecode
                                .default_symbol_spur(symbol)
                                .map(|spur| (crate::value_heap::SYMBOL, spur, bytecode.symbols.resolve(symbol).map_or(0, str::len))),
                            Constant::Selector(symbol) => bytecode
                                .default_symbol_spur(symbol)
                                .map(|spur| (crate::value_heap::SELECTOR, spur, bytecode.symbols.resolve(symbol).map_or(0, str::len))),
                            _ => None,
                        };
                        if let Some((tag, spur, len)) = interned {
                            let new_bytes = len.saturating_add(crate::objects::graph::STRING_OVERHEAD);
                            let old_bytes = self.registers.bytes_at(dst.0 as usize).unwrap_or(0);
                            self.admit_byte_update(old_bytes, new_bytes)?;
                            self.registers.write_interned(dst, tag, spur, new_bytes)?;
                            continue;
                        }
                    }
                    let value = self.constant_value(value)?;
                    self.write(dst, value)?;
                }
                Instruction::Move { dst, src } => {
                    self.admit_byte_update(self.registers.bytes_at(dst.0 as usize).unwrap_or(0), self.registers.bytes_at(src.0 as usize).ok_or(VmError::InvalidRegister(src))?)?;
                    self.registers
                        .copy(dst, src)
                        ?;
                }
                Instruction::MakeClosure { dst, region } => {
                    let code = self
                        .bytecode
                        .regions
                        .get(region as usize)
                        .ok_or(VmError::UnknownRegion(region))?;
                    let capture_bytes = code.captures.iter().try_fold(self.type_bytes, |bytes, local| Ok::<_, VmError>(bytes.saturating_add(self.locals.bytes_at(*local as usize).ok_or(VmError::InvalidLocal(*local))?)))?;
                    self.admit_byte_update(self.registers.bytes_at(dst.0 as usize).unwrap_or(0), capture_bytes)?;
                    let type_bindings = self
                        .type_bindings
                        .iter()
                        .map(|(name, ty)| (*name, ty.clone()))
                        .collect();
                    self.registers.make_closure(
                        dst,
                        &self.locals,
                        &code.captures,
                        self.bytecode.local_count as usize,
                        self.module,
                        region,
                        type_bindings,
                        self.type_bytes,
                    )?;
                }
                Instruction::LoadLocal { dst, local } => {
                    if self.bytecode.shared_locals[local as usize] {
                        let value = self.local(local)?;
                        if value == Value::Uninitialized {
                            return Err(VmError::UninitializedLocal(local));
                        }
                        self.write(dst, value)?;
                        continue;
                    }
                    if !self
                        .locals
                        .is_initialized(local as usize)
                        .ok_or(VmError::InvalidLocal(local))?
                    {
                        return Err(VmError::UninitializedLocal(local));
                    }
                    self.admit_byte_update(self.registers.bytes_at(dst.0 as usize).unwrap_or(0), self.locals.bytes_at(local as usize).ok_or(VmError::InvalidLocal(local))?)?;
                    self.registers
                        .copy_from(dst.0 as usize, &self.locals, local as usize)
                        .map_err(|error| match error {
                    crate::register::SlotCopyError::Heap(error) => error,
                            crate::register::SlotCopyError::Source => VmError::InvalidLocal(local),
                            crate::register::SlotCopyError::Destination => {
                                VmError::InvalidRegister(dst)
                            }
                        })?;
                }
                Instruction::StoreLocal {
                    local,
                    src,
                    initialize,
                } => {
                    if self.bytecode.shared_locals[local as usize] {
                        self.write_local(local, self.read(src)?, initialize)?;
                        continue;
                    }
                    self.admit_byte_update(self.locals.bytes_at(local as usize).unwrap_or(0), self.registers.bytes_at(src.0 as usize).ok_or(VmError::InvalidRegister(src))?)?;
                    self.locals
                        .copy_from(local as usize, &self.registers, src.0 as usize)
                        .map_err(|error| match error {
                    crate::register::SlotCopyError::Heap(error) => error,
                            crate::register::SlotCopyError::Source => VmError::InvalidRegister(src),
                            crate::register::SlotCopyError::Destination => {
                                VmError::InvalidLocal(local)
                            }
                        })?;
                }
                Instruction::LoadGlobal { dst, global } => {
                    if self.globals.is_read_only(global) {
                        self.objects.freeze(&self.global_slot(global)?)?;
                    }
                    if !self
                        .globals
                        .slots
                        .is_initialized(global as usize)
                        .ok_or(VmError::InvalidGlobal(global))?
                    {
                        return Err(VmError::UninitializedGlobal(global));
                    }
                    self.admit_byte_update(self.registers.bytes_at(dst.0 as usize).unwrap_or(0), self.globals.slots.bytes_at(global as usize).ok_or(VmError::InvalidGlobal(global))?)?;
                    self.registers
                        .copy_from(dst.0 as usize, &self.globals.slots, global as usize)
                        .map_err(|error| match error {
                    crate::register::SlotCopyError::Heap(error) => error,
                            crate::register::SlotCopyError::Source => {
                                VmError::InvalidGlobal(global)
                            }
                            crate::register::SlotCopyError::Destination => {
                                VmError::InvalidRegister(dst)
                            }
                        })?;
                }
                Instruction::StoreGlobal { global, src } => {
                    if self.globals.is_read_only(global) {
                        return Err(VmError::ReadOnlyValue);
                    }
                    self.admit_byte_update(self.globals.slots.bytes_at(global as usize).unwrap_or(0), self.registers.bytes_at(src.0 as usize).ok_or(VmError::InvalidRegister(src))?)?;
                    self.globals
                        .slots
                        .copy_from(global as usize, &self.registers, src.0 as usize)
                        .map_err(|error| match error {
                    crate::register::SlotCopyError::Heap(error) => error,
                            crate::register::SlotCopyError::Source => VmError::InvalidRegister(src),
                            crate::register::SlotCopyError::Destination => {
                                VmError::InvalidGlobal(global)
                            }
                        })?;
                    self.globals.changed();
                }
                Instruction::GlobalInitialized { dst, global } => {
                    let initialized = self
                        .globals
                        .slots
                        .is_initialized(global as usize)
                        .ok_or(VmError::InvalidGlobal(global))?;
                    self.write(dst, Value::Bool(initialized))?;
                }
                Instruction::GetMember {
                    dst,
                    object,
                    member,
                    safe,
                    optional_field,
                } => {
                    let name = bytecode
                        .symbols
                        .resolve(member)
                        .ok_or(VmError::UnknownSymbol(member))?;
                    let object = self.read(object)?;
                    if let Value::Object(id) = object {
                        let bytes = self.objects.optional_member_bytes(id, name)?.unwrap_or(0);
                        self.admit_byte_update(self.registers.bytes_at(dst.0 as usize).unwrap_or(0), bytes)?;
                    }
                    let value = get_member(
                        &object,
                        name,
                        safe,
                        optional_field,
                        &self.objects,
                    )?;
                    self.write(dst, value)?;
                }
                Instruction::TupleIndex {
                    dst,
                    object,
                    index,
                    safe,
                } => {
                    let source = self.read(object)?;
                    let value = match source {
                        Value::Null if safe => Value::Optional(None),
                        Value::Optional(None) if safe => Value::Optional(None),
                        Value::Optional(Some(inner)) if safe => {
                            let Value::Tuple(fields) = inner.as_ref() else {
                                return Err(VmError::TypeMismatch("expected tuple value"));
                            };
                            let item = fields
                                .get(index as usize)
                                .ok_or(VmError::TypeMismatch("tuple index out of bounds"))?
                                .clone();
                            Value::Optional(Some(Box::new(item)))
                        }
                        Value::Tuple(fields) => {
                            let item = fields
                                .get(index as usize)
                                .ok_or(VmError::TypeMismatch("tuple index out of bounds"))?
                                .clone();
                            if safe {
                                Value::Optional(Some(Box::new(item)))
                            } else {
                                item
                            }
                        }
                        _ => return Err(VmError::TypeMismatch("expected tuple value")),
                    };
                    self.write(dst, value)?;
                }
                Instruction::SetMember {
                    dst,
                    object,
                    member,
                    value,
                } => {
                    let name = bytecode
                        .symbols
                        .resolve(member)
                        .ok_or(VmError::UnknownSymbol(member))?;
                    let mut object = self.read(object)?;
                    let new_bytes = self.registers.bytes_at(value.0 as usize).ok_or(VmError::InvalidRegister(value))?;
                    if let Value::Object(id) = object {
                        let old_bytes = self.objects.optional_member_bytes(id, name)?.ok_or_else(|| VmError::UnknownMember(name.to_owned()))?;
                        self.admit_byte_update(old_bytes, new_bytes)?;
                        self.objects.set_member(id, name, self.read(value)?)?;
                    } else {
                        set_member(&mut object, name, self.read(value)?)?;
                    }
                    self.write(dst, object)?;
                }
                Instruction::UnaryMinus { dst, value } => {
                    let value = match self.read(value)? {
                        Value::Int(value) => {
                            Value::Int(value.checked_neg().ok_or(VmError::IntegerOverflow)?)
                        }
                        Value::Number(value) => Value::Number(-value),
                        Value::Duration(value) => {
                            Value::Duration(value.checked_neg().map_err(duration_error)?)
                        }
                        _ => {
                            return Err(VmError::TypeMismatch(
                                "unary minus expects Int, Float or Duration",
                            ));
                        }
                    };
                    self.write(dst, value)?;
                }
                Instruction::FormatValue(ref format) => {
                    let super::FormatValueInstruction { dst, value, spec } = *format.as_ref();
                    let source = self.read(value)?;
                    let source = match source {
                        Value::Object(id) => self.objects.get(id)?,
                        Value::Optional(Some(inner)) => *inner,
                        other => other,
                    };
                    use crate::format_spec::FormatOperand;
                    let operand = match &source {
                        Value::Int(number) => FormatOperand::Int(*number),
                        Value::UInt(number) => FormatOperand::UInt(*number),
                        Value::Number(number) => FormatOperand::Float(*number),
                        Value::String(text) => FormatOperand::Text(text),
                        _ => {
                            return Err(VmError::TypeMismatch(
                                "format specifier expects Int, UInt, Float or String",
                            ));
                        }
                    };
                    let text = crate::format_spec::apply(&spec, operand)
                        .map_err(VmError::TypeMismatch)?;
                    self.admit_byte_update(
                        self.registers.bytes_at(dst.0 as usize).unwrap_or(0),
                        text.len(),
                    )?;
                    self.write(dst, Value::String(text))?;
                }
                Instruction::ToString { dst, value } => {
                    if self.registers.string(value).is_ok() {
                        self.admit_byte_update(self.registers.bytes_at(dst.0 as usize).unwrap_or(0), self.registers.bytes_at(value.0 as usize).ok_or(VmError::InvalidRegister(value))?)?;
                        self.registers
                            .copy(dst, value)
                            ?;
                        continue;
                    }
                    let text = match self.read(value)? {
                        Value::Number(number) => number.to_string(),
                        Value::Int(number) => number.to_string(),
                        Value::UInt(number) => number.to_string(),
                        Value::Duration(value) => value.to_string(),
                        Value::Bool(value) => value.to_string(),
                        Value::String(value) => value,
                        Value::Module(value) => format!("@{value}"),
                        _ => {
                            return Err(VmError::TypeMismatch(
                                "toString expects a primitive value",
                            ));
                        }
                    };
                    self.write(dst, Value::String(text))?;
                }
                Instruction::FormatDebug { dst, value } => {
                    let value = self.read(value)?;
                    let text = self.format_debug_value(&value)?;
                    self.admit_byte_update(
                        self.registers.bytes_at(dst.0 as usize).unwrap_or(0),
                        text.len(),
                    )?;
                    self.write(dst, Value::String(text))?;
                }
                Instruction::StructuralEqual { dst, left, right } => {
                    let left = self.read(left)?;
                    let right = self.read(right)?;
                    let equal = self.structural_equal_values(&left, &right)?;
                    self.write(dst, Value::Bool(equal))?;
                }
                Instruction::StringContains { dst, left, right } => {
                    let haystack = self.registers.string(left).map_err(|err| match err {
                        VmError::TypeMismatch(_) => {
                            VmError::TypeMismatch("string contains expects String")
                        }
                        other => other,
                    })?;
                    let needle = self.registers.string(right).map_err(|err| match err {
                        VmError::TypeMismatch(_) => {
                            VmError::TypeMismatch("string contains expects String")
                        }
                        other => other,
                    })?;
                    let matched = haystack.contains(needle);
                    self.write(dst, Value::Bool(matched))?;
                }
                Instruction::StringStartsWith { dst, left, right } => {
                    let haystack = self.registers.string(left).map_err(|err| match err {
                        VmError::TypeMismatch(_) => {
                            VmError::TypeMismatch("string startsWith expects String")
                        }
                        other => other,
                    })?;
                    let prefix = self.registers.string(right).map_err(|err| match err {
                        VmError::TypeMismatch(_) => {
                            VmError::TypeMismatch("string startsWith expects String")
                        }
                        other => other,
                    })?;
                    let matched = haystack.starts_with(prefix);
                    self.write(dst, Value::Bool(matched))?;
                }
                Instruction::StringEndsWith { dst, left, right } => {
                    let haystack = self.registers.string(left).map_err(|err| match err {
                        VmError::TypeMismatch(_) => {
                            VmError::TypeMismatch("string endsWith expects String")
                        }
                        other => other,
                    })?;
                    let suffix = self.registers.string(right).map_err(|err| match err {
                        VmError::TypeMismatch(_) => {
                            VmError::TypeMismatch("string endsWith expects String")
                        }
                        other => other,
                    })?;
                    let matched = haystack.ends_with(suffix);
                    self.write(dst, Value::Bool(matched))?;
                }
                Instruction::JoinStrings { dst, values } => {
                    let mut length = 0usize;
                    for register in Self::slice_registers(values) {
                        length = length.checked_add(self.registers.string(register?)?.len()).filter(|length| *length <= crate::limits::MAX_VALUE_BYTES).ok_or_else(crate::objects::graph::budget_error)?;
                    }
                    self.admit_byte_update(self.registers.bytes_at(dst.0 as usize).unwrap_or(0), length)?;
                    let mut joined = String::new();
                    joined.try_reserve_exact(length).map_err(|_| crate::objects::graph::budget_error())?;
                    for register in Self::slice_registers(values) {
                        joined.push_str(self.registers.string(register?)?);
                    }
                    self.write(dst, Value::String(joined))?;
                }
                Instruction::MakeTextTemplate(ref template) => {
                    let super::TextTemplateInstruction { dst, source, id, ref paths, values } = *template.as_ref();
                    let bytes = paths.iter().try_fold(
                        self.slice_bytes(values)?
                            .saturating_add(self.string(source)?.len())
                            .saturating_add(id.map_or(Ok(0), |id| self.string(id).map(str::len))?),
                        |bytes, path| Ok::<_, VmError>(bytes.saturating_add(self.string(*path)?.len())),
                    )?;
                    self.admit_byte_update(self.registers.bytes_at(dst.0 as usize).unwrap_or(0), bytes)?;
                    let values = self.read_slice(values)?;
                    let captures = paths
                        .iter()
                        .zip(values)
                        .map(|(&path, value)| Ok((self.string(path)?.to_owned(), value)))
                        .collect::<Result<BTreeMap<_, _>, VmError>>()?;
                    let template = crate::runtime::TemplateValue {
                        source: self.string(source)?.to_owned(),
                        id: id.map(|id| self.string(id).map(str::to_owned)).transpose()?,
                        captures: Arc::new(captures),
                    };
                    self.write(dst, Value::TextTemplate(template))?;
                }
                Instruction::Cast(ref cast) => {
                    let super::CastInstruction { dst, value, ref target, mode } = *cast.as_ref();
                    let target = crate::hir::substitute_type(&target, &self.type_bindings)?;
                    if mode.is_type_test() {
                        let resolver = self.callable_resolver();
                        let (slot, heap) = self.registers.slot_and_heap(value)?;
                        let mut matched = crate::value_heap::slot_matches_type(
                            slot,
                            heap,
                            &target,
                            &self.objects,
                            &resolver,
                        )?;
                        if mode == crate::CastMode::IsNot {
                            matched = !matched;
                        }
                        self.write(dst, Value::Bool(matched))?;
                        continue;
                    }
                    let source = self.read(value)?;
                    let value = {
                        let resolver = self.callable_resolver();
                        cast_value_with_heap(&source, &target, &self.objects, &resolver)
                    };
                    let value = match (mode, value) {
                        (crate::CastMode::Optional, Ok(value)) => {
                            Value::Optional(Some(Box::new(value)))
                        }
                        (_, Ok(value)) => value,
                        (_, Err(error @ (VmError::ResourceLimit(_) | VmError::InvalidObject(_) | VmError::CyclicHostValue))) => return Err(error),
                        (crate::CastMode::Optional, Err(_)) => Value::Optional(None),
                        (_, Err(error)) => return Err(error),
                    };
                    self.write(dst, value)?;
                }
                Instruction::AutoOp(ref auto_op) => {
                    let super::AutoOpInstruction {
                        dst,
                        op,
                        value,
                        ref target,
                    } = *auto_op.as_ref();
                    let target = crate::hir::substitute_type(target, &self.type_bindings)?;
                    let result = match op {
                        crate::AutoOp::Default => default_value(&target)?,
                        crate::AutoOp::Deserialize => {
                            let reg = value.ok_or(VmError::TypeMismatch(
                                "deserialize instruction missing source register",
                            ))?;
                            let source = self.read(reg)?;
                            deserialize_value_with_heap(&source, &target, &self.objects)?
                        }
                        crate::AutoOp::Serialize => {
                            let reg = value.ok_or(VmError::TypeMismatch(
                                "serialize instruction missing source register",
                            ))?;
                            let source = self.read(reg)?;
                            serialize_value_with_heap(&source, &target, &self.objects)?
                        }
                    };
                    self.write(dst, result)?;
                }
                Instruction::MakeOptional { dst, value } => {
                    let value = self.read(value)?;
                    self.write(dst, Value::Optional(Some(Box::new(value))))?;
                }
                Instruction::Binary {
                    dst,
                    op,
                    left,
                    right,
                } => {
                    if op == crate::BinaryOp::Add && let (Ok(left), Ok(right)) = (self.registers.string(left), self.registers.string(right)) {
                        let bytes = left.len().checked_add(right.len()).filter(|bytes| *bytes <= crate::limits::MAX_VALUE_BYTES).ok_or_else(crate::objects::graph::budget_error)?;
                        self.admit_byte_update(self.registers.bytes_at(dst.0 as usize).unwrap_or(0), bytes)?;
                    }
                    self.registers.binary(dst, op, left, right)?;
                }
                Instruction::MakeTuple { dst, values } => {
                    let values = self.read_slice(values)?;
                    self.write(dst, Value::Tuple(values))?;
                }
                Instruction::MakeList { dst, values } => {
                    let values = self.read_slice(values)?;
                    self.write(dst, Value::List(values))?;
                }
                Instruction::IsVariant {
                    dst,
                    value,
                    type_name,
                    variant,
                } => {
                    let tag = self.symbol(variant)?;
                    let matches = match self.read(value)? {
                        Value::Optional(payload) if self.symbol(type_name)? == "Optional" => {
                            if payload.is_some() {
                                tag == "some"
                            } else {
                                tag == "none"
                            }
                        }
                        Value::Null if self.symbol(type_name)? == "Optional" => tag == "none",
                        Value::Typed { type_id, value } => {
                            type_id == type_name
                                && matches!(value.as_ref(), Value::Tuple(fields) if matches!(fields.first(), Some(Value::Symbol(name)) if name == tag))
                        }
                        _ => false,
                    };
                    self.write(dst, Value::Bool(matches))?;
                }
                Instruction::VariantField { dst, value, index } => {
                    if let Value::Optional(Some(payload)) = self.read(value)? {
                        if index != 0 {
                            return Err(VmError::TypeMismatch("invalid enum payload index"));
                        }
                        let field = payload.as_ref().clone();
                        self.write(dst, field)?;
                        continue;
                    }
                    let Value::Typed { value, .. } = self.read(value)? else {
                        return Err(VmError::TypeMismatch("expected enum value"));
                    };
                    let Value::Tuple(fields) = value.as_ref() else {
                        return Err(VmError::TypeMismatch("expected enum payload"));
                    };
                    let field = fields
                        .get(index as usize + 1)
                        .ok_or(VmError::TypeMismatch("invalid enum payload index"))?
                        .clone();
                    self.write(dst, field)?;
                }
                Instruction::MakeVariant {
                    dst,
                    type_name,
                    variant,
                    values,
                } => {
                    let mut payload = vec![Value::Symbol(self.symbol(variant)?.to_string())];
                    payload.extend(self.read_slice(values)?);
                    self.write(
                        dst,
                        Value::Typed {
                            type_id: type_name,
                            value: Box::new(Value::Tuple(payload)),
                        },
                    )?;
                }
                Instruction::MakeMap(ref map) => {
                    let super::MakeMapInstruction { dst, type_name, ref names, values } = *map.as_ref();
                    let bytes = names.iter().try_fold(self.slice_bytes(values)?, |bytes, name| Ok::<_, VmError>(bytes.saturating_add(self.symbol(*name)?.len())))?;
                    self.admit_byte_update(self.registers.bytes_at(dst.0 as usize).unwrap_or(0), bytes)?;
                    let values = self.read_slice(values)?;
                    let fields = names
                        .iter()
                        .zip(values)
                        .map(|(&name, value)| Ok((self.symbol(name)?.to_string(), value)))
                        .collect::<Result<crate::IndexMap<_, _>, VmError>>()?;
                    let value = Value::Map(fields);
                    let value = match type_name {
                        Some(type_id) => Value::Typed {
                            type_id,
                            value: Box::new(value),
                        },
                        None => value,
                    };
                    let value = self.objects.allocate(value)?;
                    self.write(dst, value)?;
                }
                Instruction::Call(ref call) => {
                    let super::CallInstruction {
                        ref type_bindings,
                        dst,
                        function,
                        receiver,
                        ref labels,
                        arguments,
                        ref argument_types,
                    } = *call.as_ref();
                    let mut type_work = 0usize;
                    let mut type_bytes = 0usize;
                    let type_bindings = type_bindings
                        .iter()
                        .map(|(&name, ty)| {
                            let ty = crate::hir::substitute_type(ty, &self.type_bindings)?;
                            let admitted = crate::hir::admit_script_type(&ty)?;
                            type_work = type_work.saturating_add(admitted.work);
                            type_bytes = type_bytes.saturating_add(admitted.bytes);
                            if type_work > crate::limits::MAX_TYPE_WORK || type_bytes > crate::limits::MAX_VALUE_BYTES { return Err(VmError::ResourceLimit("type metadata budget exceeded")); }
                            Ok((name, ty))
                        })
                        .collect::<Result<BTreeMap<_, _>, VmError>>()?;
                    let receiver = receiver.map(|receiver| self.read(receiver)).transpose()?;
                    if receiver.is_none()
                        && let Some(function_index) = bytecode.function_index(function)
                    {
                        if let Err(error) = self.call_script(function_index, dst, arguments, Some(type_bindings)) { self.pc -= 1; return Err(error); }
                        continue;
                    }
                    let arguments = self.call_arguments(arguments, labels)?;
                    self.status = VmStatus::WaitingForHost;
                    self.waiting_destination = Some(dst);
                    return Ok(Some(VmEvent::Call(SymbolCall {
                        argument_types: argument_types.to_vec(),
                        type_bindings,
                        function,
                        receiver,
                        arguments,
                    })));
                }
                Instruction::CallValue(ref call) => {
                    let super::CallValueInstruction { dst, callee, ref labels, arguments } = *call.as_ref();
                    let callee = self.read(callee)?;
                    let external = matches!(&callee, Value::Function { module: Some(owner), .. } | Value::Closure { module: Some(owner), .. } if Some(*owner) != self.module);
                    if external {
                        let arguments = self.call_arguments(arguments, labels)?;
                        self.status = VmStatus::WaitingForHost;
                        self.waiting_destination = Some(dst);
                        return Ok(Some(VmEvent::Invoke {
                            callable: callee,
                            arguments,
                        }));
                    }
                    match callee {
                        Value::Function {
                            module: _,
                            symbol: function,
                        } => {
                            if let Some(function_index) = bytecode.function_index(function) {
                                if let Err(error) = self.call_script(function_index, dst, arguments, None) { self.pc -= 1; return Err(error); }
                                continue;
                            }
                            let arguments = self.call_arguments(arguments, labels)?;
                            self.status = VmStatus::WaitingForHost;
                            self.waiting_destination = Some(dst);
                            return Ok(Some(VmEvent::Call(SymbolCall {
                                argument_types: Vec::new(),
                                type_bindings: Default::default(),
                                function,
                                receiver: None,
                                arguments,
                            })));
                        }
                        Value::Closure {
                            region,
                            captures,
                            type_bindings,
                            ..
                        } => {
                            if let Err(error) = self.call_closure(region, captures, arguments, dst, type_bindings.into_iter().collect()) { self.pc -= 1; return Err(error); }
                            continue;
                        }
                        _ => return Err(VmError::TypeMismatch("callee expects Function")),
                    }
                }
                Instruction::AssertNonNull { dst, value } => {
                    let value = self.read(value)?;
                    match value {
                        Value::Optional(Some(value)) => self.write(dst, *value)?,
                        Value::Optional(None) | Value::Null => {
                            return Err(self.panic_error(
                                "non-null assertion failed: expected a value, got null",
                            ));
                        }
                        value => self.write(dst, value)?,
                    }
                }
                Instruction::Statement {
                    value,
                    string,
                    emit_value,
                } => {
                    let value = self.read(value)?;
                    let statement = match (string, emit_value, value) {
                        (true, _, Value::TextTemplate(value)) => StatementValue::TextTemplate(value),
                        (true, _, Value::String(value)) => StatementValue::String(value),
                        (_, true, Value::Unit) | (_, false, _) => StatementValue::Commit,
                        (_, true, value) => StatementValue::Value(value),
                    };
                    return Ok(Some(VmEvent::Statement(statement)));
                }
                Instruction::Jump(target) => self.pc = target,
                Instruction::Branch {
                    condition,
                    then_target,
                    else_target,
                } => {
                    let Value::Bool(condition) = self.read(condition)? else {
                        return Err(VmError::TypeMismatch("branch expects Bool"));
                    };
                    self.pc = if condition { then_target } else { else_target };
                }
                Instruction::Return(value) => {
                    let value = value
                        .map(|register| self.read(register))
                        .transpose()?
                        .unwrap_or(Value::Unit);
                    if self.call_stack.is_empty() {
                        self.status = VmStatus::Completed;
                        return Ok(Some(VmEvent::Completed(value)));
                    }
                    self.return_from_script(value)?;
                }
                Instruction::Halt => {
                    self.status = VmStatus::Completed;
                    return Ok(Some(VmEvent::Completed(Value::Unit)));
                }
            }
        }
    }

    pub fn resume(&mut self, value: Value) -> Result<(), VmError> {
        if self.status != VmStatus::WaitingForHost {
            crate::objects::graph::discard(value);
            return Err(VmError::NotWaitingForHost);
        }
        let Some(destination) = self.waiting_destination else {
            crate::objects::graph::discard(value);
            return Err(VmError::NotWaitingForHost);
        };
        let value = self.objects.import(value)?;
        self.write(destination, value)?;
        self.waiting_destination = None;
        self.status = VmStatus::Ready;
        Ok(())
    }

    pub(crate) fn rewind_pending_call(&mut self) {
        if self.status == VmStatus::WaitingForHost {
            self.status = VmStatus::Ready;
            self.waiting_destination = None;
            self.pc = self.pc.saturating_sub(1);
        }
    }

    pub fn status(&self) -> VmStatus {
        self.status
    }

    /// Assign the bytecode's linked identity before execution. This controls
    /// callable ownership, not capability grants or access to native intrinsics.
    pub fn set_module(&mut self, module: crate::ModuleId) {
        self.module = Some(module.0);
    }

    pub(crate) fn set_linked_modules(&mut self, modules: Arc<[crate::LinkedModule]>) {
        self.linked_modules = super::LinkedModulesRef(Some(modules));
    }

    fn callable_resolver(&self) -> super::CallableResolver<'_> {
        super::CallableResolver::new(
            self.module,
            &self.bytecode,
            self.linked_modules.0.as_deref(),
        )
    }

    pub fn bytecode(&self) -> &Bytecode {
        &self.bytecode
    }

    pub fn objects(&self) -> &crate::ObjectHeap {
        &self.objects
    }

    /// Freeze objects supplied to a fresh invocation (parameters and captures).
    /// Call before stepping when an embedding exposes borrowed, read-only inputs.
    pub fn freeze_invocation_inputs(&mut self) -> Result<(), VmError> {
        for value in self.locals.values() {
            self.objects.freeze(&value)?;
        }
        Ok(())
    }

    /// Number of active and suspended script frames owned by this VM.
    pub fn frame_depth(&self) -> usize { self.call_stack.len() + 1 }

    pub fn frame_slots(&self) -> usize {
        self.suspended_slots.saturating_add(self.registers.len())
            .saturating_add(self.locals.len()).saturating_add(self.globals.slots.len())
    }

    pub fn value_bytes(&self) -> usize {
        self.objects.value_bytes().saturating_add(self.globals.value_bytes())
            .saturating_add(self.registers.value_bytes()).saturating_add(self.locals.value_bytes())
            .saturating_add(self.type_bytes).saturating_add(self.suspended_bytes)
    }

    fn admit_byte_update(&self, old_bytes: usize, new_bytes: usize) -> Result<(), VmError> {
        if self.outer_value_bytes.saturating_add(self.value_bytes()).saturating_sub(old_bytes).saturating_add(new_bytes) > crate::limits::MAX_VALUE_BYTES {
            return Err(VmError::ResourceLimit("execution payload byte budget exhausted"));
        }
        Ok(())
    }

    fn admit_owned_update(&self, old_bytes: usize, value: Value) -> Result<Value, VmError> {
        let admission = crate::objects::graph::admit_work(&value).and_then(|work| self.admit_byte_update(old_bytes, work.bytes));
        if let Err(error) = admission { crate::objects::graph::discard(value); return Err(error); }
        Ok(value)
    }

    /// Validate aggregate execution state before allocating or publishing frames.
    pub fn admit_frame_usage(frames: usize, slots: usize, bytes: usize) -> Result<(), VmError> {
        if frames > crate::limits::MAX_CALL_FRAMES || slots > crate::limits::MAX_GRAPH_VALUES || bytes > crate::limits::MAX_VALUE_BYTES {
            return Err(VmError::ResourceLimit("execution frame budget exhausted"));
        }
        Ok(())
    }

    /// Admit all aggregate budgets before changing any execution limit.
    pub fn set_outer_frame_budget(&mut self, depth: usize, slots: usize, bytes: usize) -> Result<(), VmError> {
        Self::admit_frame_usage(depth.saturating_add(self.frame_depth()), slots.saturating_add(self.frame_slots()), bytes.saturating_add(self.value_bytes()))?;
        self.outer_frame_depth = depth;
        self.outer_frame_slots = slots;
        self.outer_value_bytes = bytes;
        Ok(())
    }

    fn admit_initial_frame(bytecode: &Bytecode, registers: u16) -> Result<(), VmError> {
        let globals = if bytecode.global_layout.is_some() { 0 } else { bytecode.globals.len() };
        if (registers as usize).saturating_add(bytecode.local_count as usize).saturating_add(globals) > crate::limits::MAX_GRAPH_VALUES {
            return Err(VmError::ResourceLimit("execution slot budget exhausted"));
        }
        Ok(())
    }

    fn admit_call(&self, registers: u16) -> Result<(), VmError> {
        if self.outer_frame_depth.saturating_add(self.frame_depth()) >= crate::limits::MAX_CALL_FRAMES
            || self.outer_frame_slots.saturating_add(self.frame_slots())
                .saturating_add(registers as usize).saturating_add(self.bytecode.local_count as usize) > crate::limits::MAX_GRAPH_VALUES
        { return Err(VmError::ResourceLimit("execution frame budget exhausted")); }
        Ok(())
    }

    /// Compact roots borrowed in place, including session and closure cells.
    pub fn visit_object_roots(&self, visit: &mut (impl FnMut(crate::ObjectId) + ?Sized)) {
        self.registers.visit_objects(visit);
        self.locals.visit_objects(visit);
        self.globals.slots.visit_objects(visit);
        for frame in &self.call_stack {
            frame.registers.visit_objects(visit);
            frame.locals.visit_objects(visit);
        }
    }

    /// Roots for a collector owned by an embedding that shares this VM's heap.
    pub fn object_roots(&self) -> impl Iterator<Item = Value> + '_ {
        self.registers
            .values()
            .chain(self.locals.values())
            .chain(self.globals.values())
            .chain(
                self.call_stack
                    .iter()
                    .flat_map(|frame| frame.registers.values().chain(frame.locals.values())),
            )
    }

    /// Collect this VM's private heap. Host-retained values must be included.
    /// For shared heaps, enumerate every execution with `object_roots` instead.
    pub fn collect_objects(&mut self, host_roots: &[Value]) -> Result<usize, VmError> {
        let Self { registers, locals, globals, call_stack, objects, .. } = self;
        objects.collect_with_roots(|visit| {
            registers.visit_objects(visit);
            locals.visit_objects(visit);
            globals.slots.visit_objects(visit);
            for frame in call_stack {
                frame.registers.visit_objects(visit);
                frame.locals.visit_objects(visit);
            }
            for root in host_roots {
                crate::objects::graph::admit(root)?;
                crate::value_heap::visit_value_objects(root, visit);
            }
            Ok(())
        })
    }

    /// An embedding that schedules multiple VMs owns one heap and lends it to
    /// the currently executing VM. This transfer never blocks a worker thread.
    pub fn swap_objects(&mut self, objects: &mut crate::ObjectHeap) {
        std::mem::swap(&mut self.objects, objects);
    }

    /// Lend the session frame together with `swap_objects`, and swap both back
    /// even when stepping fails. Linked constructors allocate no global slots.
    pub fn swap_globals(&mut self, globals: &mut crate::GlobalFrame) {
        std::mem::swap(&mut self.globals, globals);
    }

    /// Install private globals for directly running linked bytecode without a
    /// linked executor. For shared execution use `swap_globals` instead.
    pub fn initialize_linked_globals(&mut self) -> Result<(), VmError> {
        let layout = self
            .bytecode
            .global_layout
            .clone()
            .ok_or(VmError::FrameShapeMismatch)?;
        if self.outer_frame_slots.saturating_add(self.frame_slots()).saturating_sub(self.globals.slots.len()).saturating_add(layout.len()) > crate::limits::MAX_GRAPH_VALUES {
            return Err(VmError::ResourceLimit("execution slot budget exhausted"));
        }
        self.globals = crate::GlobalFrame::new(layout);
        self.shared_globals = false;
        Ok(())
    }

    pub fn export_value(&self, value: &Value) -> Result<Value, VmError> {
        self.objects.export(value)
    }

    pub fn global(&self, name: &str) -> Option<Value> {
        self.bytecode
            .globals
            .iter()
            .position(|symbol| self.bytecode.symbols.resolve(*symbol) == Some(name))
            .and_then(|index| self.globals.slots.get(self.bytecode.global_slot(index)))
    }

    pub fn globals(&self) -> Vec<Value> {
        (0..self.bytecode.globals.len())
            .map(|index| {
                self.globals
                    .slots
                    .get(self.bytecode.global_slot(index))
                    .unwrap_or(Value::Uninitialized)
            })
            .collect()
    }

    pub fn set_read_only_globals(&mut self, names: std::collections::BTreeSet<String>) {
        self.globals.set_read_only_globals(names);
    }

    pub fn set_type_bindings(&mut self, bindings: BTreeMap<SymbolId, crate::ScriptType>) -> Result<(), VmError> {
        let admitted = crate::objects::graph::admit_types(bindings.values());
        let admission = admitted.and_then(|(_, bytes)| self.admit_byte_update(self.type_bytes, bytes).map(|()| bytes));
        let bytes = match admission { Ok(bytes) => bytes, Err(error) => {
            for ty in bindings.into_values() { crate::hir::discard_script_type(ty); }
            return Err(error);
        } };
        self.type_bindings = bindings;
        self.type_bytes = bytes;
        Ok(())
    }

    pub fn set_global_values(&mut self, mut values: Vec<Value>) -> Result<(), VmError> {
        crate::objects::graph::admit_owned_values(&mut values)?;
        if values.len() != self.bytecode.globals.len() {
            return Err(VmError::FrameShapeMismatch);
        }
        let mut objects = self.objects.clone();
        let mut globals = self.globals.clone();
        for (index, value) in values.into_iter().enumerate() {
            let slot = self.bytecode.global_slot(index);
            let value = objects.import(value)?;
            globals.slots.set(slot, value).map_err(|error| match error { VmError::InvalidRegister(_) => VmError::InvalidGlobal(slot as u32), error => error })?;
        }
        globals.changed();
        globals.freeze_read_only(&mut objects)?;
        self.admit_byte_update(self.objects.value_bytes().saturating_add(self.globals.value_bytes()), objects.value_bytes().saturating_add(globals.value_bytes()))?;
        self.objects = objects;
        self.globals = globals;
        Ok(())
    }

    fn constant_value(&mut self, value: Constant) -> Result<Value, VmError> {
        Ok(match value {
            Constant::Uninitialized => Value::Uninitialized,
            Constant::Null => Value::Optional(None),
            Constant::Unit => Value::Unit,
            Constant::Ellipsis => Value::Ellipsis,
            Constant::Bool(value) => Value::Bool(value),
            Constant::Number(value) => Value::Number(value),
            Constant::Int(value) => Value::Int(value),
            Constant::UInt(value) => Value::UInt(value),
            Constant::Duration(value) => Value::Duration(value),
            Constant::String(id) => Value::String(self.string(id)?.to_owned()),
            Constant::Module(id) => Value::Module(self.string(id)?.to_owned()),
            Constant::Symbol(symbol) => Value::Symbol(self.symbol(symbol)?.to_string()),
            Constant::Selector(symbol) => Value::Selector(self.symbol(symbol)?.to_string()),
            Constant::Function(symbol) => Value::Function {
                module: self.module,
                symbol,
            },
        })
    }

    fn string(&self, id: StringId) -> Result<&str, VmError> {
        self.bytecode
            .strings
            .get(id)
            .ok_or(VmError::UnknownString(id))
    }

    fn symbol(&self, symbol: SymbolId) -> Result<&str, VmError> {
        self.bytecode
            .symbols
            .resolve(symbol)
            .ok_or(VmError::UnknownSymbol(symbol))
    }

    fn structural_equal_values(&self, left: &Value, right: &Value) -> Result<bool, VmError> {
        use std::collections::BTreeSet;
        let mut stack: Vec<(Value, Value, usize)> = vec![(left.clone(), right.clone(), 0)];
        let mut visited: BTreeSet<(crate::ObjectId, crate::ObjectId)> = BTreeSet::new();
        let mut remaining = crate::limits::MAX_TYPE_WORK;
        while let Some((mut a, mut b, depth)) = stack.pop() {
            if depth > crate::limits::MAX_VALUE_DEPTH || remaining == 0 {
                return Err(crate::objects::graph::budget_error());
            }
            remaining -= 1;

            let mut obj_a = None;
            let mut seen_a = BTreeSet::new();
            while let Value::Object(id) = a {
                if !seen_a.insert(id) {
                    return Err(VmError::CyclicHostValue);
                }
                obj_a = Some(id);
                a = self.objects.get(id)?;
            }
            let mut obj_b = None;
            let mut seen_b = BTreeSet::new();
            while let Value::Object(id) = b {
                if !seen_b.insert(id) {
                    return Err(VmError::CyclicHostValue);
                }
                obj_b = Some(id);
                b = self.objects.get(id)?;
            }
            if let (Some(ia), Some(ib)) = (obj_a, obj_b) {
                if ia == ib || !visited.insert((ia, ib)) {
                    continue;
                }
            }

            match (a, b) {
                (Value::Unit, Value::Unit) | (Value::Ellipsis, Value::Ellipsis) => {}
                (Value::Null | Value::Optional(None), Value::Null | Value::Optional(None)) => {}
                (Value::Optional(Some(va)), Value::Optional(Some(vb))) => {
                    stack.push((*va, *vb, depth + 1));
                }
                (Value::Bool(va), Value::Bool(vb)) => {
                    if va != vb {
                        return Ok(false);
                    }
                }
                (Value::Int(va), Value::Int(vb)) => {
                    if va != vb {
                        return Ok(false);
                    }
                }
                (Value::UInt(va), Value::UInt(vb)) => {
                    if va != vb {
                        return Ok(false);
                    }
                }
                (Value::Number(va), Value::Number(vb)) => {
                    if va != vb {
                        return Ok(false);
                    }
                }
                (Value::Duration(va), Value::Duration(vb)) => {
                    if va != vb {
                        return Ok(false);
                    }
                }
                (Value::String(va), Value::String(vb)) => {
                    if va != vb {
                        return Ok(false);
                    }
                }
                (Value::TextTemplate(va), Value::TextTemplate(vb)) => {
                    if va != vb {
                        return Ok(false);
                    }
                }
                (Value::Symbol(va), Value::Symbol(vb)) => {
                    if va != vb {
                        return Ok(false);
                    }
                }
                (Value::Selector(va), Value::Selector(vb)) => {
                    if va != vb {
                        return Ok(false);
                    }
                }
                (Value::Module(va), Value::Module(vb)) => {
                    if va != vb {
                        return Ok(false);
                    }
                }
                (Value::Handle { type_id: ta, id: ia }, Value::Handle { type_id: tb, id: ib }) => {
                    if ta != tb || ia != ib {
                        return Ok(false);
                    }
                }
                (Value::Task(va), Value::Task(vb)) => {
                    if va != vb {
                        return Ok(false);
                    }
                }
                (
                    Value::Function {
                        module: ma,
                        symbol: sa,
                    },
                    Value::Function {
                        module: mb,
                        symbol: sb,
                    },
                ) => {
                    if ma != mb || sa != sb {
                        return Ok(false);
                    }
                }
                (
                    Value::Closure {
                        module: ma,
                        region: ra,
                        type_bindings: ta,
                        captures: ca,
                        ..
                    },
                    Value::Closure {
                        module: mb,
                        region: rb,
                        type_bindings: tb,
                        captures: cb,
                        ..
                    },
                ) => {
                    if ma != mb || ra != rb || ta != tb || ca.len() != cb.len() {
                        return Ok(false);
                    }
                    for (va, vb) in ca.into_iter().zip(cb) {
                        stack.push((va, vb, depth + 1));
                    }
                }
                (Value::Tuple(va), Value::Tuple(vb)) | (Value::List(va), Value::List(vb)) => {
                    if va.len() != vb.len() {
                        return Ok(false);
                    }
                    for (ea, eb) in va.into_iter().zip(vb) {
                        stack.push((ea, eb, depth + 1));
                    }
                }
                (Value::Map(ma), Value::Map(mb)) => {
                    if ma.len() != mb.len() {
                        return Ok(false);
                    }
                    for (k, va) in ma {
                        let Some(vb) = mb.get(&k) else {
                            return Ok(false);
                        };
                        stack.push((va, vb.clone(), depth + 1));
                    }
                }
                (
                    Value::Typed {
                        type_id: ta,
                        value: va,
                    },
                    Value::Typed {
                        type_id: tb,
                        value: vb,
                    },
                ) => {
                    let same_type = ta == tb
                        || (self.bytecode.symbols.resolve(ta).is_some()
                            && self.bytecode.symbols.resolve(ta)
                                == self.bytecode.symbols.resolve(tb));
                    if !same_type {
                        return Ok(false);
                    }
                    stack.push((*va, *vb, depth + 1));
                }
                _ => return Ok(false),
            }
        }
        Ok(true)
    }

    fn format_debug_value(&self, value: &Value) -> Result<String, VmError> {
        use std::collections::BTreeSet;
        let mut out = String::new();
        let mut visiting = BTreeSet::new();
        self.format_debug_inner(value, 0, &mut visiting, &mut out)?;
        Ok(out)
    }

    fn format_debug_inner(
        &self,
        value: &Value,
        depth: usize,
        visiting: &mut std::collections::BTreeSet<crate::ObjectId>,
        out: &mut String,
    ) -> Result<(), VmError> {
        if out.len() > crate::limits::MAX_VALUE_BYTES {
            return Err(crate::objects::graph::budget_error());
        }
        if depth > crate::limits::MAX_VALUE_DEPTH {
            out.push_str("<...>");
            return Ok(());
        }
        match value {
            Value::Object(id) => {
                if !visiting.insert(*id) {
                    out.push_str("<cycle>");
                    return Ok(());
                }
                let inner = self.objects.get(*id)?;
                let res = self.format_debug_inner(&inner, depth + 1, visiting, out);
                visiting.remove(id);
                res
            }
            Value::Unit => {
                out.push_str("()");
                Ok(())
            }
            Value::Null | Value::Optional(None) => {
                out.push_str("null");
                Ok(())
            }
            Value::Optional(Some(inner)) => {
                out.push_str(".some(");
                self.format_debug_inner(inner, depth + 1, visiting, out)?;
                out.push(')');
                Ok(())
            }
            Value::Uninitialized => {
                out.push_str("<uninitialized>");
                Ok(())
            }
            Value::Ellipsis => {
                out.push_str("...");
                Ok(())
            }
            Value::Bool(v) => {
                out.push_str(if *v { "true" } else { "false" });
                Ok(())
            }
            Value::Int(v) => {
                use std::fmt::Write;
                let _ = write!(out, "{v}");
                Ok(())
            }
            Value::UInt(v) => {
                use std::fmt::Write;
                let _ = write!(out, "{v}u");
                Ok(())
            }
            Value::Number(v) => {
                use std::fmt::Write;
                if v.is_finite() && v.fract() == 0.0 {
                    let _ = write!(out, "{v:.1}");
                } else {
                    let _ = write!(out, "{v}");
                }
                Ok(())
            }
            Value::Duration(d) => {
                use std::fmt::Write;
                let _ = write!(out, "{d}");
                Ok(())
            }
            Value::String(s) => {
                use std::fmt::Write;
                let _ = write!(out, "{s:?}");
                Ok(())
            }
            Value::TextTemplate(t) => {
                use std::fmt::Write;
                let _ = write!(out, "template({:?})", t.source);
                Ok(())
            }
            Value::Symbol(s) => {
                out.push('.');
                out.push_str(s);
                Ok(())
            }
            Value::Selector(s) => {
                out.push_str(s);
                Ok(())
            }
            Value::Module(m) => {
                out.push('@');
                out.push_str(m);
                Ok(())
            }
            Value::Function { symbol, .. } => {
                let name = self
                    .bytecode
                    .symbols
                    .resolve(*symbol)
                    .unwrap_or("<unknown>");
                out.push_str("<fn ");
                out.push_str(name);
                out.push('>');
                Ok(())
            }
            Value::Closure { region, .. } => {
                use std::fmt::Write;
                let _ = write!(out, "<closure#{region}>");
                Ok(())
            }
            Value::Handle { type_id, id } => {
                use std::fmt::Write;
                let _ = write!(out, "<handle {type_id}:{id}>");
                Ok(())
            }
            Value::Task(id) => {
                use std::fmt::Write;
                let _ = write!(out, "<task {id}>");
                Ok(())
            }
            Value::Tuple(items) => {
                out.push('(');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push_str(", ");
                    }
                    self.format_debug_inner(item, depth + 1, visiting, out)?;
                }
                if items.len() == 1 {
                    out.push(',');
                }
                out.push(')');
                Ok(())
            }
            Value::List(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push_str(", ");
                    }
                    self.format_debug_inner(item, depth + 1, visiting, out)?;
                }
                out.push(']');
                Ok(())
            }
            Value::Map(entries) => {
                if entries.is_empty() {
                    out.push_str("{}");
                    return Ok(());
                }
                out.push_str("{ ");
                for (index, (k, v)) in entries.iter().enumerate() {
                    if index > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(k);
                    out.push_str(": ");
                    self.format_debug_inner(v, depth + 1, visiting, out)?;
                }
                out.push_str(" }");
                Ok(())
            }
            Value::Typed { type_id, value } => {
                let name = self
                    .bytecode
                    .symbols
                    .resolve(*type_id)
                    .unwrap_or("<type>");
                let mut inner = value.as_ref().clone();
                let mut obj_ids = Vec::new();
                while let Value::Object(id) = inner {
                    if !visiting.insert(id) {
                        for oid in obj_ids {
                            visiting.remove(&oid);
                        }
                        out.push_str(name);
                        out.push_str("(<cycle>)");
                        return Ok(());
                    }
                    obj_ids.push(id);
                    inner = self.objects.get(id)?;
                }
                let res = match &inner {
                    Value::Map(entries) => {
                        out.push_str(name);
                        if entries.is_empty() {
                            out.push_str(" {}");
                            Ok(())
                        } else {
                            out.push_str(" { ");
                            for (index, (k, v)) in entries.iter().enumerate() {
                                if index > 0 {
                                    out.push_str(", ");
                                }
                                out.push_str(k);
                                out.push_str(": ");
                                self.format_debug_inner(v, depth + 1, visiting, out)?;
                            }
                            out.push_str(" }");
                            Ok(())
                        }
                    }
                    Value::Tuple(fields)
                        if matches!(fields.first(), Some(Value::Symbol(_))) =>
                    {
                        let Some(Value::Symbol(tag)) = fields.first() else {
                            unreachable!()
                        };
                        out.push_str(name);
                        out.push('.');
                        out.push_str(tag);
                        if fields.len() > 1 {
                            out.push('(');
                            for (index, field) in fields[1..].iter().enumerate() {
                                if index > 0 {
                                    out.push_str(", ");
                                }
                                self.format_debug_inner(field, depth + 1, visiting, out)?;
                            }
                            out.push(')');
                        }
                        Ok(())
                    }
                    other => {
                        out.push_str(name);
                        out.push('(');
                        self.format_debug_inner(other, depth + 1, visiting, out)?;
                        out.push(')');
                        Ok(())
                    }
                };
                for oid in obj_ids {
                    visiting.remove(&oid);
                }
                res
            }
        }
    }

    fn panic_error(&self, message: impl Into<String>) -> VmError {
        let frames = self.stack_trace();
        VmError::Panic {
            message: message.into(),
            span: frames
                .first()
                .and_then(|frame| frame.span)
                .unwrap_or(Span { start: 0, end: 0 }),
            frames,
        }
    }

    pub fn stack_trace(&self) -> Vec<crate::debug::StackTraceFrame> {
        let source = self.bytecode.debug.source.clone().map(Arc::new);
        std::iter::once((self.location, self.pc))
            .chain(
                self.call_stack
                    .iter()
                    .rev()
                    .map(|frame| (frame.location, frame.pc)),
            )
            .filter_map(|(location, return_pc)| {
                let function = match location {
                    CodeLocation::Entry => "entry".to_string(),
                    CodeLocation::Region(index) => format!("closure#{index}"),
                    CodeLocation::Function(index) => {
                        let function = &self.bytecode.functions[index as usize];
                        if self
                            .bytecode
                            .debug
                            .functions
                            .get(index as usize)
                            .is_some_and(|info| info.track_caller)
                        {
                            return None;
                        }
                        self.bytecode
                            .symbols
                            .resolve(function.name)
                            .unwrap_or("<unknown>")
                            .replace("::", ".")
                    }
                };
                let pc = return_pc.saturating_sub(1);
                Some(crate::debug::StackTraceFrame {
                    function,
                    pc,
                    span: self.bytecode.debug.span(location, pc),
                    source: source.clone(),
                })
            })
            .collect()
    }

    /// 1-based ordinal of the current call or narration statement site in this module's bytecode.
    pub fn current_site_ordinal(&self) -> u32 {
        self.bytecode
            .site_ordinal(self.location, self.pc.saturating_sub(1))
    }

    /// Borrow source positions without cloning registers, heap, or source text.
    /// Includes suspended callers so hosts can inspect their continuations.
    pub fn source_positions(&self) -> impl Iterator<Item = (&str, crate::Span)> {
        std::iter::once((self.location, self.pc))
            .chain(
                self.call_stack
                    .iter()
                    .rev()
                    .map(|frame| (frame.location, frame.pc)),
            )
            .filter_map(|(location, pc)| {
                let source = self.bytecode.debug.source.as_ref()?;
                let info = match location {
                    CodeLocation::Entry => &self.bytecode.debug.entry,
                    CodeLocation::Function(index) => {
                        self.bytecode.debug.functions.get(index as usize)?
                    }
                    CodeLocation::Region(index) => {
                        self.bytecode.debug.regions.get(index as usize)?
                    }
                };
                let span = info.span_at_or_before(pc.saturating_sub(1))?;
                Some((source.path.as_str(), span))
            })
    }

    /// Validate the current invocation against its compiled signature. Embeddings
    /// must install the invocation's object heap before calling this method.
    pub fn validate_function_arguments(&self) -> Result<(), VmError> {
        let (parameters, signature) = match self.location {
            CodeLocation::Entry => return Ok(()),
            CodeLocation::Function(index) => {
                let function = &self.bytecode.functions[index as usize];
                (&function.parameters, &function.signature)
            }
            CodeLocation::Region(index) => {
                let region = &self.bytecode.regions[index as usize];
                (&region.parameters, &region.signature)
            }
        };
        if parameters.is_empty() {
            return Ok(());
        }
        let resolver = self.callable_resolver();
        let types = signature.receiver.iter().chain(&signature.parameters);
        for (index, (local, ty)) in parameters.iter().zip(types).enumerate() {
            let ty = if self.type_bindings.is_empty() {
                std::borrow::Cow::Borrowed(ty)
            } else {
                std::borrow::Cow::Owned(crate::hir::substitute_type(ty, &self.type_bindings)?)
            };
            let (slot, heap) = self
                .locals
                .slot_and_heap_at(*local as usize)
                .ok_or(VmError::InvalidLocal(*local))?;
            if !crate::value_heap::slot_matches_argument(
                slot,
                heap,
                &ty,
                &self.objects,
                &resolver,
            )? {
                return Err(VmError::ArgumentTypeMismatch {
                    argument: index + 1,
                    expected: format!("{ty:?}"),
                });
            }
        }
        Ok(())
    }

    fn call_script(
        &mut self,
        function_index: usize,
        destination: Register,
        arguments: RegisterSlice,
        next_bindings: Option<BTreeMap<SymbolId, crate::ScriptType>>,
    ) -> Result<(), VmError> {
        let bytecode = Arc::clone(&self.bytecode);
        let function = bytecode
            .functions
            .get(function_index)
            .ok_or(VmError::UnknownFunction(function_index as u32))?;
        if function.parameters.len() != arguments.count as usize {
            return Err(VmError::FunctionArity {
                expected: function.parameters.len(),
                actual: arguments.count as usize,
            });
        }
        let next_type_bytes = match &next_bindings { Some(bindings) => crate::objects::graph::admit_types(bindings.values())?.1, None => self.type_bytes };
        self.admit_byte_update(0, self.slice_bytes(arguments)?.saturating_add(next_type_bytes))?;
        let mut locals =
            RegisterFrame::with_len(bytecode.local_count as usize, self.registers.strings());
        for (&local, register) in function
            .parameters
            .iter()
            .zip(Self::slice_registers(arguments))
        {
            let register = register?;
            locals
                .copy_from(local as usize, &self.registers, register.0 as usize)
                .map_err(|error| match error {
                    crate::register::SlotCopyError::Heap(error) => error,
                    crate::register::SlotCopyError::Source => VmError::InvalidRegister(register),
                    crate::register::SlotCopyError::Destination => VmError::InvalidLocal(local),
                })?;
        }
        let strings = self.registers.strings();
        self.suspended_slots += self.registers.len() + self.locals.len();
        self.suspended_bytes += self.registers.value_bytes() + self.locals.value_bytes() + self.type_bytes;
        let previous_bindings = match next_bindings { Some(bindings) => std::mem::replace(&mut self.type_bindings, bindings), None => self.type_bindings.clone() };
        self.call_stack.push(CallFrame {
            type_bindings: previous_bindings,
            type_bytes: self.type_bytes,
            location: self.location,
            pc: self.pc,
            registers: std::mem::replace(
                &mut self.registers,
                RegisterFrame::with_len(function.register_count as usize, strings.clone()),
            ),
            locals: std::mem::replace(&mut self.locals, locals),
            destination,
        });
        self.type_bytes = next_type_bytes;
        self.location = CodeLocation::Function(function_index as u32);
        self.pc = 0;
        Ok(())
    }

    fn call_closure(
        &mut self,
        region: u32,
        captures: Vec<Value>,
        arguments: RegisterSlice,
        destination: Register,
        next_bindings: BTreeMap<SymbolId, crate::ScriptType>,
    ) -> Result<(), VmError> {
        let bytecode = Arc::clone(&self.bytecode);
        let code = bytecode
            .regions
            .get(region as usize)
            .ok_or(VmError::UnknownRegion(region))?;
        if captures.len() != self.bytecode.local_count as usize {
            return Err(VmError::FrameShapeMismatch);
        }
        if code.parameters.len() != arguments.count as usize {
            return Err(VmError::FunctionArity {
                expected: code.parameters.len(),
                actual: arguments.count as usize,
            });
        }
        let next_type_bytes = crate::objects::graph::admit_types(next_bindings.values())?.1;
        let capture_bytes = crate::objects::graph::admit_roots_work(captures.iter())?.bytes;
        let incoming_bytes = capture_bytes.saturating_add(self.slice_bytes(arguments)?).saturating_add(next_type_bytes);
        self.admit_byte_update(0, incoming_bytes)?;
        let mut locals = RegisterFrame::from_values(captures, self.registers.strings())?;
        for (&local, register) in code.parameters.iter().zip(Self::slice_registers(arguments)) {
            let register = register?;
            locals
                .copy_from(local as usize, &self.registers, register.0 as usize)
                .map_err(|error| match error {
                    crate::register::SlotCopyError::Heap(error) => error,
                    crate::register::SlotCopyError::Source => VmError::InvalidRegister(register),
                    crate::register::SlotCopyError::Destination => VmError::InvalidLocal(local),
                })?;
        }
        let strings = self.registers.strings();
        self.suspended_slots += self.registers.len() + self.locals.len();
        self.suspended_bytes += self.registers.value_bytes() + self.locals.value_bytes() + self.type_bytes;
        let previous_bindings = std::mem::replace(&mut self.type_bindings, next_bindings);
        self.call_stack.push(CallFrame {
            type_bindings: previous_bindings,
            type_bytes: self.type_bytes,
            location: self.location,
            pc: self.pc,
            registers: std::mem::replace(
                &mut self.registers,
                RegisterFrame::with_len(code.register_count as usize, strings.clone()),
            ),
            locals: std::mem::replace(&mut self.locals, locals),
            destination,
        });
        self.type_bytes = next_type_bytes;
        self.location = CodeLocation::Region(region);
        self.pc = 0;
        Ok(())
    }

    fn return_from_script(&mut self, value: Value) -> Result<(), VmError> {
        let frame = self
            .call_stack
            .pop()
            .ok_or(VmError::ReturnOutsideFunction)?;
        self.suspended_slots -= frame.registers.len() + frame.locals.len();
        self.suspended_bytes -= frame.registers.value_bytes() + frame.locals.value_bytes() + frame.type_bytes;
        self.location = frame.location;
        self.type_bindings = frame.type_bindings;
        self.type_bytes = frame.type_bytes;
        self.pc = frame.pc;
        self.registers = frame.registers;
        self.locals = frame.locals;
        self.write(frame.destination, value)
    }

    fn read(&self, register: Register) -> Result<Value, VmError> {
        self.registers
            .read(register)
            .ok_or(VmError::InvalidRegister(register))
    }

    fn write(&mut self, register: Register, value: Value) -> Result<(), VmError> {
        let old_bytes = self.registers.bytes_at(register.0 as usize).unwrap_or(0);
        let value = self.admit_owned_update(old_bytes, value)?;
        self.registers
            .write(register, value)

    }

    fn slice_bytes(&self, registers: RegisterSlice) -> Result<usize, VmError> {
        Self::slice_registers(registers).try_fold(0usize, |bytes, register| {
            let register = register?;
            let bytes = bytes.saturating_add(self.registers.bytes_at(register.0 as usize).ok_or(VmError::InvalidRegister(register))?);
            if bytes > crate::limits::MAX_VALUE_BYTES { return Err(crate::objects::graph::budget_error()); }
            Ok(bytes)
        })
    }

    fn read_slice(&self, registers: RegisterSlice) -> Result<Vec<Value>, VmError> {
        self.slice_bytes(registers)?;
        Self::slice_registers(registers)
            .map(|register| self.read(register?))
            .collect()
    }
    fn slice_registers(
        registers: RegisterSlice,
    ) -> impl Iterator<Item = Result<Register, VmError>> {
        (0..registers.count).map(move |offset| {
            u32::from(registers.start.0)
                .checked_add(offset)
                .and_then(|index| u16::try_from(index).ok())
                .map(Register)
                .ok_or(VmError::InvalidRegister(registers.start))
        })
    }

    fn call_arguments(
        &self,
        registers: RegisterSlice,
        labels: &[Option<SymbolId>],
    ) -> Result<Vec<CallArgument>, VmError> {
        self.slice_bytes(registers)?;
        // Preserve validation of the complete register window before labels,
        // including malformed bytecode with fewer labels than registers.
        for register in Self::slice_registers(registers) {
            let register = register?;
            if register.0 as usize >= self.registers.len() {
                return Err(VmError::InvalidRegister(register));
            }
        }
        labels
            .iter()
            .zip(Self::slice_registers(registers))
            .map(|(label, register)| {
                Ok(CallArgument {
                    label: label
                        .map(|label| self.symbol(label).map(str::to_owned))
                        .transpose()?,
                    value: self.read(register?)?,
                })
            })
            .collect()
    }

    fn local(&self, local: u32) -> Result<Value, VmError> {
        let value = self
            .locals
            .get(local as usize)
            .ok_or(VmError::InvalidLocal(local))?;
        if self.bytecode.shared_locals[local as usize]
            && let Value::Object(id) = value
        {
            self.objects.get(id)
        } else {
            Ok(value)
        }
    }

    fn set_local(&mut self, local: u32, value: Value) -> Result<(), VmError> {
        let old_bytes = self.locals.bytes_at(local as usize).unwrap_or(0);
        let value = self.admit_owned_update(old_bytes, value)?;
        self.locals
            .set(local as usize, value)
            .map_err(|error| match error { VmError::InvalidRegister(_) => VmError::InvalidLocal(local), error => error })
    }

    fn write_local(&mut self, local: u32, value: Value, initialize: bool) -> Result<(), VmError> {
        let value = if *self
            .bytecode
            .shared_locals
            .get(local as usize)
            .ok_or(VmError::InvalidLocal(local))?
        {
            if !initialize && let Some(Value::Object(id)) = self.locals.get(local as usize) {
                let value = self.admit_owned_update(self.objects.object_bytes(id)?, value)?;
                return self.objects.replace(id, value);
            }
            let old_bytes = self.locals.bytes_at(local as usize).unwrap_or(0);
            let value = self.admit_owned_update(old_bytes, value)?;
            self.objects.allocate(value)?
        } else {
            value
        };
        self.set_local(local, value)
    }

    fn global_slot(&self, global: u32) -> Result<Value, VmError> {
        self.globals
            .slots
            .get(global as usize)
            .ok_or(VmError::InvalidGlobal(global))
    }
}
