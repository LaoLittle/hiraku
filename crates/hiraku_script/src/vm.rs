//! The executable register-based HKS bytecode compiler and VM.

mod codegen;
mod exec;
mod snapshot;
mod matching;
use matching::argument_matches;

pub use codegen::{compile_with_manifest, compile_with_project_interface, compile_with_hir_pass};
pub use snapshot::{VmSnapshot, CallFrameSnapshot};


use std::collections::BTreeMap;
use std::sync::Arc;

use crate::{StringId, StringPool};
use serde::{Deserialize, Serialize};

use crate::{
    Register, RegisterFrame, Span, StatementValue, SymbolId, SymbolManifest,
    runtime::{CallArgument, Value},
};

pub const BYTECODE_VERSION: u16 = 33;

/// Compiler-emitted declaration metadata for one module-local global entry.
/// Aligned with [`Bytecode::globals`] by index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalDeclaration {
    pub name: SymbolId,
    pub ty: crate::ScriptType,
    pub mutable: bool,
    /// `true` when declared by a `global let`/`global var` statement in this
    /// module; `false` when imported from another module or provided by the host.
    pub declared: bool,
    /// `true` when owned by the embedding manifest (`BuiltinManifest::globals`).
    pub embedding_owned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterSlice {
    pub start: Register,
    pub count: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bytecode {
    pub debug: Arc<crate::debug::DebugInfo>,
    pub version: u16,
    pub source_hash: u64,
    pub builtin_manifest_hash: u64,
    pub symbols: SymbolManifest,
    pub global_types: Vec<SymbolId>,
    pub strings: StringPool,
    pub globals: Vec<SymbolId>,
    /// Compiler-emitted declaration schema for each entry in `globals`.
    #[serde(default)]
    pub global_declarations: Vec<GlobalDeclaration>,
    /// Compiler-emitted nominal struct/enum schemas declared in this module.
    #[serde(default)]
    pub nominal_types: Vec<crate::ScriptType>,
    /// Overflow symbol names referenced by `nominal_types` beyond `symbols.len()`.
    #[serde(default)]
    pub nominal_type_symbols: Vec<String>,
    /// Linked session layout; `globals` still describes this module's visibility.
    pub global_layout: Option<Arc<crate::GlobalLayout>>,
    /// Original module-local global index to canonical session slot.
    pub global_slots: Vec<u32>,
    pub locals: Vec<SymbolId>,
    pub local_count: u32,
    /// Captured bindings live in execution-owned heap cells, indexed by local ID.
    pub shared_locals: Vec<bool>,
    pub register_count: u16,
    pub instructions: Vec<Instruction>,
    pub(crate) functions: Vec<BytecodeFunction>,
    pub regions: Vec<BytecodeRegion>,
    /// Logical callable signatures for non-local functions (imports/builtins)
    /// referenced as function values in this module.
    #[serde(default)]
    pub callable_signatures: BTreeMap<SymbolId, crate::ScriptType>,
    #[serde(skip)]
    pub(crate) linked_callables: LinkedCallablesRef,
    #[serde(skip)]
    pub(crate) prepared_functions: PreparedFunctions,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct LinkedCallableModule {
    pub(crate) functions: Vec<crate::ScriptType>,
    pub(crate) function_indices: BTreeMap<SymbolId, usize>,
    pub(crate) regions: Vec<crate::ScriptType>,
    pub(crate) callable_signatures: BTreeMap<SymbolId, crate::ScriptType>,
    pub(crate) calls: BTreeMap<SymbolId, crate::LinkedFunction>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct LinkedCallableTable {
    pub(crate) modules: Vec<LinkedCallableModule>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct LinkedCallablesRef(pub(crate) Option<Arc<LinkedCallableTable>>);

impl PartialEq for LinkedCallablesRef {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

#[derive(Debug)]
struct SiteOrdinalSection {
    base_ordinal: u32,
    site_pcs: Vec<u32>,
}

#[derive(Debug)]
struct SiteOrdinalIndex {
    entry: SiteOrdinalSection,
    functions: Vec<SiteOrdinalSection>,
    regions: Vec<SiteOrdinalSection>,
    total_sites: u32,
}

pub(crate) fn is_site_instruction(instruction: &Instruction) -> bool {
    matches!(
        instruction,
        Instruction::Call(_)
            | Instruction::CallValue(_)
            | Instruction::Statement { string: true, .. }
    )
}

impl SiteOrdinalIndex {
    fn build(bytecode: &Bytecode) -> Self {
        let mut ordinal: u32 = 0;
        let mut build_section = |code: &[Instruction]| {
            let base_ordinal = ordinal;
            let mut site_pcs = Vec::new();
            for (pc, instruction) in code.iter().enumerate() {
                if is_site_instruction(instruction) {
                    ordinal = ordinal.saturating_add(1);
                    if let Ok(pc_u32) = u32::try_from(pc) {
                        site_pcs.push(pc_u32);
                    }
                }
            }
            SiteOrdinalSection {
                base_ordinal,
                site_pcs,
            }
        };
        let entry = build_section(&bytecode.instructions);
        let functions = bytecode
            .functions
            .iter()
            .map(|function| build_section(&function.instructions))
            .collect();
        let regions = bytecode
            .regions
            .iter()
            .map(|region| build_section(&region.instructions))
            .collect();
        Self {
            entry,
            functions,
            regions,
            total_sites: ordinal,
        }
    }

    fn ordinal(&self, location: CodeLocation, pc: usize) -> u32 {
        let section = match location {
            CodeLocation::Entry => Some(&self.entry),
            CodeLocation::Function(index) => self.functions.get(index as usize),
            CodeLocation::Region(index) => self.regions.get(index as usize),
        };
        if let Some(section) = section
            && let Ok(pc_u32) = u32::try_from(pc)
            && let Ok(idx) = section.site_pcs.binary_search(&pc_u32)
        {
            return section
                .base_ordinal
                .saturating_add(idx as u32)
                .saturating_add(1);
        }
        self.total_sites.saturating_add(1)
    }
}

fn compute_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (idx, &byte) in text.as_bytes().iter().enumerate() {
        if byte == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

#[derive(Debug)]
struct PreparedDefaultSpurs {
    strings: Box<[Option<lasso::Spur>]>,
    symbols: Box<[Option<lasso::Spur>]>,
}

/// Derived execution metadata is neither persisted nor part of code identity.
#[derive(Debug, Default)]
pub(crate) struct PreparedFunctions {
    function_indices: std::sync::OnceLock<BTreeMap<SymbolId, usize>>,
    site_ordinals: std::sync::OnceLock<SiteOrdinalIndex>,
    line_starts: std::sync::OnceLock<Vec<usize>>,
    default_spurs: std::sync::OnceLock<PreparedDefaultSpurs>,
}

impl Clone for PreparedFunctions {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for PreparedFunctions {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Bytecode {
    /// Immutable function table; mutation would invalidate prepared dispatch.
    pub fn functions(&self) -> &[BytecodeFunction] {
        &self.functions
    }

    pub fn function_index(&self, name: SymbolId) -> Option<usize> {
        self.prepared_functions
            .function_indices
            .get_or_init(|| {
                let mut indices = BTreeMap::new();
                for (index, function) in self.functions.iter().enumerate() {
                    indices.entry(function.name).or_insert(index);
                }
                indices
            })
            .get(&name)
            .copied()
    }

    /// 1-based ordinal of a call or narration statement site at `(location, pc)`
    /// via a lazily-built per-section sorted index (`O(log S)`).
    pub fn site_ordinal(&self, location: CodeLocation, pc: usize) -> u32 {
        self.prepared_functions
            .site_ordinals
            .get_or_init(|| SiteOrdinalIndex::build(self))
            .ordinal(location, pc)
    }

    /// 1-based source line number for `byte_offset` in `debug.source`, computed
    /// in `O(log L)` via precomputed line-start offsets.
    pub fn source_line(&self, byte_offset: usize) -> Option<usize> {
        let source = self.debug.source.as_ref()?;
        let starts = self
            .prepared_functions
            .line_starts
            .get_or_init(|| compute_line_starts(&source.text));
        let clamped = byte_offset.min(source.text.len());
        Some(starts.partition_point(|&start| start <= clamped))
    }

    fn instructions_at(&self, location: CodeLocation) -> &[Instruction] {
        match location {
            CodeLocation::Entry => &self.instructions,
            CodeLocation::Function(index) => &self.functions[index as usize].instructions,
            CodeLocation::Region(index) => &self.regions[index as usize].instructions,
        }
    }

    /// Resolve an instruction global index without widening module visibility.
    pub fn global_name(&self, slot: u32) -> Option<&str> {
        match &self.global_layout {
            Some(layout) => layout.name(slot),
            None => self.globals.get(slot as usize).and_then(|symbol| self.symbols.resolve(*symbol)),
        }
    }

    pub(crate) fn prepare_strings(&self, strings: &crate::SharedStrings) {
        if strings.is_default() {
            self.prepare_default_strings();
        } else {
            strings.prepare(&self.strings, &self.symbols);
        }
    }

    pub(crate) fn prepare_default_strings(&self) {
        let _ = self.prepared_default_spurs();
    }

    fn prepared_default_spurs(&self) -> &PreparedDefaultSpurs {
        self.prepared_functions.default_spurs.get_or_init(|| {
            let pool = crate::SharedStrings::default();
            let strings = self
                .strings
                .strings()
                .iter()
                .map(|s| pool.intern(s.as_str()))
                .collect::<Vec<_>>()
                .into_boxed_slice();
            let symbols = self
                .symbols
                .symbols()
                .iter()
                .map(|s| pool.intern(s.as_str()))
                .collect::<Vec<_>>()
                .into_boxed_slice();
            PreparedDefaultSpurs { strings, symbols }
        })
    }

    #[inline]
    pub(crate) fn default_string_spur(&self, id: StringId) -> Option<lasso::Spur> {
        self.prepared_default_spurs()
            .strings
            .get(id.0 as usize)
            .copied()
            .flatten()
    }

    #[inline]
    pub(crate) fn default_symbol_spur(&self, id: SymbolId) -> Option<lasso::Spur> {
        self.prepared_default_spurs()
            .symbols
            .get(id.0 as usize)
            .copied()
            .flatten()
    }

    fn global_slot(&self, local: usize) -> usize {
        self.global_slots.get(local).copied().map_or(local, |slot| slot as usize)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BytecodeFunction {
    pub name: SymbolId,
    pub exported: bool,
    /// Receiver, parameter and return types refer to this module's symbol manifest.
    pub signature: crate::FunctionSignature,
    /// Number of leading entries in `signature.parameters` that are `@:context(...)` parameters.
    #[serde(default)]
    pub context_count: u8,
    pub parameters: Vec<u32>,
    pub register_count: u16,
    pub instructions: Vec<Instruction>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BytecodeRegion {
    pub captures: Vec<u32>,
    pub signature: crate::FunctionSignature,
    /// Number of leading entries in `signature.parameters` that are `@:context(...)` parameters.
    #[serde(default)]
    pub context_count: u8,
    pub parameters: Vec<u32>,
    pub register_count: u16,
    pub instructions: Vec<Instruction>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextTemplateInstruction {
    pub dst: Register,
    pub source: StringId,
    pub id: Option<StringId>,
    pub paths: Box<[StringId]>,
    pub values: RegisterSlice,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CastInstruction {
    pub dst: Register,
    pub value: Register,
    pub target: crate::ScriptType,
    pub mode: crate::CastMode,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutoOpInstruction {
    pub dst: Register,
    pub op: crate::AutoOp,
    pub value: Option<Register>,
    pub target: crate::ScriptType,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MakeMapInstruction {
    pub dst: Register,
    pub type_name: Option<SymbolId>,
    pub names: Box<[SymbolId]>,
    pub values: RegisterSlice,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CallInstruction {
    #[serde(with = "type_binding_table")]
    pub type_bindings: BTreeMap<SymbolId, crate::ScriptType>,
    pub dst: Register,
    pub function: SymbolId,
    /// Caller-side types, including an explicit receiver when present.
    pub argument_types: Box<[crate::runtime::ArgumentType]>,
    pub receiver: Option<Register>,
    pub labels: Box<[Option<SymbolId>]>,
    pub arguments: RegisterSlice,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CallValueInstruction {
    pub dst: Register,
    pub callee: Register,
    pub labels: Box<[Option<SymbolId>]>,
    pub arguments: RegisterSlice,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Instruction {
    /// Allocate captured parameter cells after the embedding lends its heap.
    InitializeParameters,
    Panic {
        message: Register,
    },
    Udf(StringId),
    Constant {
        dst: Register,
        value: Constant,
    },
    Move {
        dst: Register,
        src: Register,
    },
    MakeClosure {
        dst: Register,
        region: u32,
    },
    LoadLocal {
        dst: Register,
        local: u32,
    },
    StoreLocal {
        local: u32,
        src: Register,
        initialize: bool,
    },
    LoadGlobal {
        dst: Register,
        global: u32,
    },
    GlobalInitialized {
        dst: Register,
        global: u32,
    },
    StoreGlobal {
        global: u32,
        src: Register,
    },
    GetMember {
        dst: Register,
        object: Register,
        member: SymbolId,
        safe: bool,
        optional_field: bool,
    },
    SetMember {
        dst: Register,
        object: Register,
        member: SymbolId,
        value: Register,
    },
    UnaryMinus {
        dst: Register,
        value: Register,
    },
    ToString {
        dst: Register,
        value: Register,
    },
    JoinStrings {
        dst: Register,
        values: RegisterSlice,
    },
    /// Translatable rich text capturing scalar `#env` values by dotted path.
    MakeTextTemplate(Box<TextTemplateInstruction>),
    Cast(Box<CastInstruction>),
    AutoOp(Box<AutoOpInstruction>),
    MakeOptional {
        dst: Register,
        value: Register,
    },
    Binary {
        dst: Register,
        op: crate::BinaryOp,
        left: Register,
        right: Register,
    },
    MakeTuple {
        dst: Register,
        values: RegisterSlice,
    },
    MakeList {
        dst: Register,
        values: RegisterSlice,
    },
    IsVariant {
        dst: Register,
        value: Register,
        type_name: SymbolId,
        variant: SymbolId,
    },
    VariantField {
        dst: Register,
        value: Register,
        index: u32,
    },
    MakeVariant {
        dst: Register,
        type_name: SymbolId,
        variant: SymbolId,
        values: RegisterSlice,
    },
    MakeMap(Box<MakeMapInstruction>),
    /// A symbolic call. Runtime linking decides whether the target is script
    /// bytecode or a native implementation.
    Call(Box<CallInstruction>),
    CallValue(Box<CallValueInstruction>),
    AssertNonNull {
        dst: Register,
        value: Register,
    },
    Statement {
        value: Register,
        string: bool,
        emit_value: bool,
    },
    Jump(usize),
    Branch {
        condition: Register,
        then_target: usize,
        else_target: usize,
    },
    Return(Option<Register>),
    Halt,
    /// `f"{value:spec}"` interpolation with a format specifier. Appended last
    /// so existing serialized variant indices are unchanged.
    FormatValue(Box<FormatValueInstruction>),
    /// Tuple element projection (`t.0`, `t?.1`). Appended last so existing
    /// serialized variant indices are unchanged.
    TupleIndex {
        dst: Register,
        object: Register,
        index: u32,
        safe: bool,
    },
    /// Deep structural equality across all runtime values (`intrinsics.testing.equals`).
    StructuralEqual {
        dst: Register,
        left: Register,
        right: Register,
    },
    /// Diagnostic formatting of any runtime value (`intrinsics.testing.format`).
    FormatDebug {
        dst: Register,
        value: Register,
    },
    /// Substring containment test (`intrinsics.string.contains`). Appended last
    /// so existing serialized variant indices are unchanged.
    StringContains {
        dst: Register,
        left: Register,
        right: Register,
    },
    /// String prefix test (`intrinsics.string.startsWith`). Appended last so
    /// existing serialized variant indices are unchanged.
    StringStartsWith {
        dst: Register,
        left: Register,
        right: Register,
    },
    /// String suffix test (`intrinsics.string.endsWith`). Appended last so
    /// existing serialized variant indices are unchanged.
    StringEndsWith {
        dst: Register,
        left: Register,
        right: Register,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FormatValueInstruction {
    pub dst: Register,
    pub value: Register,
    pub spec: crate::format_spec::FormatSpec,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Constant {
    Int(i64),
    UInt(u64),
    Duration(crate::ScriptDuration),
    Uninitialized,
    Null,
    Ellipsis,
    Bool(bool),
    Number(f64),
    String(StringId),
    Module(StringId),
    Symbol(SymbolId),
    Selector(SymbolId),
    Function(SymbolId),
    Unit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileError {
    pub message: String,
    pub span: Option<Span>,
}

impl CompileError {
    pub fn diagnostic(&self, source: crate::SourceId) -> crate::Diagnostic {
        let mut diagnostic = crate::Diagnostic::error(&self.message).with_code("HKS-COMPILE");
        if let Some(span) = self.span {
            diagnostic =
                diagnostic.with_label(crate::DiagnosticLabel::primary(source, span.range()));
        }
        if self.message.starts_with("condition expects Bool") {
            diagnostic =
                diagnostic.with_help("use a comparison such as `value < limit` to produce a Bool");
        }
        diagnostic
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VmStatus {
    Ready,
    WaitingForHost,
    Completed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodeLocation {
    Entry,
    Function(u32),
    Region(u32),
}

#[derive(Clone, Debug, PartialEq)]
pub enum VmEvent {
    /// A module-owned callable must be dispatched by the linked execution owner.
    Invoke {
        callable: Value,
        arguments: Vec<CallArgument>,
    },
    /// Cooperative yield, not a statement commit or a host wait.
    BudgetExhausted,
    Call(SymbolCall),
    Statement(StatementValue),
    Completed(Value),
}

#[derive(Clone, Debug, PartialEq)]
pub struct SymbolCall {
    pub argument_types: Vec<crate::runtime::ArgumentType>,
    pub type_bindings: BTreeMap<SymbolId, crate::ScriptType>,
    pub function: SymbolId,
    pub receiver: Option<Value>,
    pub arguments: Vec<CallArgument>,
}

impl SymbolCall {
    /// Apply the contextual literal conversion accepted by the static linker.
    /// Already-bound integers are never coerced by this operation.
    pub fn resolve_literal_arguments(&mut self, signature: &crate::runtime::FunctionSignature) {
        let skip_receiver = usize::from(self.receiver.is_some());
        let expected_types = signature
            .receiver
            .iter()
            .skip(skip_receiver)
            .chain(&signature.parameters);
        let evidence_types = self.argument_types.iter().skip(skip_receiver);
        for ((argument, evidence), expected) in self
            .arguments
            .iter_mut()
            .zip(evidence_types)
            .zip(expected_types)
        {
            if evidence.numeric_literal
                && expected == &crate::ScriptType::Float
                && let Value::Int(value) = argument.value
            {
                argument.value = Value::Number(value as f64);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct CallFrame {
    type_bindings: BTreeMap<SymbolId, crate::ScriptType>,
    type_bytes: usize,
    location: CodeLocation,
    pc: usize,
    registers: RegisterFrame,
    locals: RegisterFrame,
    destination: Register,
}
impl CallFrame {
    fn snapshot(&self) -> CallFrameSnapshot {
        CallFrameSnapshot {
            type_bindings: self.type_bindings.clone(),
            location: self.location,
            pc: self.pc,
            registers: self.registers.values().collect(),
            locals: self.locals.values().collect(),
            destination: self.destination,
        }
    }
    fn restore(frame: CallFrameSnapshot) -> Result<Self, VmError> {
        let type_bytes = crate::objects::graph::admit_types(frame.type_bindings.values())?.1;
        Ok(Self {
            type_bytes,
            type_bindings: frame.type_bindings,
            location: frame.location,
            pc: frame.pc,
            registers: RegisterFrame::from_values(frame.registers, Default::default())?,
            locals: RegisterFrame::from_values(frame.locals, Default::default())?,
            destination: frame.destination,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct LinkedModulesRef(pub(crate) Option<Arc<[crate::LinkedModule]>>);

impl PartialEq for LinkedModulesRef {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

pub(crate) enum CallableTarget<'a> {
    Function(SymbolId),
    Closure {
        region: u32,
        type_bindings: &'a [(SymbolId, crate::ScriptType)],
    },
}

pub(crate) struct CallableResolver<'a> {
    module: Option<u32>,
    bytecode: Option<&'a Bytecode>,
    linked_modules: Option<&'a [crate::LinkedModule]>,
}

impl<'a> CallableResolver<'a> {
    pub(crate) fn new(
        module: Option<u32>,
        bytecode: &'a Bytecode,
        linked_modules: Option<&'a [crate::LinkedModule]>,
    ) -> Self {
        Self {
            module,
            bytecode: Some(bytecode),
            linked_modules,
        }
    }

    pub(crate) fn none() -> Self {
        Self {
            module: None,
            bytecode: None,
            linked_modules: None,
        }
    }

    pub(crate) fn has_context(&self) -> bool {
        self.bytecode.is_some()
    }

    pub(crate) fn function_callable_type(func: &BytecodeFunction) -> crate::ScriptType {
        let ctx_count = usize::from(func.context_count).min(func.signature.parameters.len());
        let contexts = func.signature.parameters[..ctx_count].to_vec();
        let mut parameters = Vec::with_capacity(
            usize::from(func.signature.receiver.is_some()) + func.signature.parameters.len()
                - ctx_count,
        );
        if let Some(receiver) = &func.signature.receiver {
            parameters.push(receiver.clone());
        }
        parameters.extend_from_slice(&func.signature.parameters[ctx_count..]);
        crate::ScriptType::Callable {
            contexts,
            receiver: None,
            parameters,
            result: Box::new(func.signature.result.clone()),
        }
    }

    pub(crate) fn region_callable_type(region: &BytecodeRegion) -> crate::ScriptType {
        let ctx_count = usize::from(region.context_count).min(region.signature.parameters.len());
        crate::ScriptType::Callable {
            contexts: region.signature.parameters[..ctx_count].to_vec(),
            receiver: region.signature.receiver.clone().map(Box::new),
            parameters: region.signature.parameters[ctx_count..].to_vec(),
            result: Box::new(region.signature.result.clone()),
        }
    }

    fn resolve_in_table(
        table: &LinkedCallableTable,
        owner_id: u32,
        target: CallableTarget<'_>,
    ) -> Option<crate::ScriptType> {
        let entry = table.modules.get(owner_id as usize)?;
        match target {
            CallableTarget::Function(symbol) => {
                if let Some(&index) = entry.function_indices.get(&symbol) {
                    return entry.functions.get(index).cloned();
                }
                if let Some(&linked_fn) = entry.calls.get(&symbol) {
                    match linked_fn {
                        crate::LinkedFunction::Script { module, function } => {
                            return table
                                .modules
                                .get(module.0 as usize)?
                                .functions
                                .get(function as usize)
                                .cloned();
                        }
                        crate::LinkedFunction::Native(_) => {
                            return entry
                                .callable_signatures
                                .get(&symbol)
                                .cloned()
                                .or(Some(crate::ScriptType::Function));
                        }
                    }
                }
                entry.callable_signatures.get(&symbol).cloned()
            }
            CallableTarget::Closure {
                region,
                type_bindings,
            } => {
                let raw = entry.regions.get(region as usize)?.clone();
                if type_bindings.is_empty() {
                    Some(raw)
                } else {
                    let bindings: BTreeMap<SymbolId, crate::ScriptType> =
                        type_bindings.iter().cloned().collect();
                    crate::hir::substitute_type(&raw, &bindings).ok()
                }
            }
        }
    }

    pub(crate) fn resolve(
        &self,
        owner: Option<u32>,
        target: CallableTarget<'_>,
    ) -> Option<crate::ScriptType> {
        let linked_table = self
            .bytecode
            .and_then(|bc| bc.linked_callables.0.as_deref());
        let (owner_bytecode, owner_linked) = match owner {
            Some(owner_id) if Some(owner_id) != self.module => {
                if let Some(table) = linked_table {
                    return Self::resolve_in_table(table, owner_id, target);
                }
                let lm = self.linked_modules?.get(owner_id as usize)?;
                (lm.execution_bytecode().as_ref(), Some(lm))
            }
            _ => {
                let bc = self.bytecode?;
                let lm = self
                    .module
                    .and_then(|id| self.linked_modules.and_then(|ms| ms.get(id as usize)));
                (bc, lm)
            }
        };
        match target {
            CallableTarget::Function(symbol) => {
                if let Some(index) = owner_bytecode.function_index(symbol) {
                    return Some(Self::function_callable_type(&owner_bytecode.functions[index]));
                }
                if let Some(lm) = owner_linked
                    && let Some(linked_fn) = lm.resolve_execution(symbol)
                {
                    match linked_fn {
                        crate::LinkedFunction::Script { module, function } => {
                            let target_bc = self
                                .linked_modules?
                                .get(module.0 as usize)?
                                .execution_bytecode();
                            let func = target_bc.functions.get(function as usize)?;
                            return Some(Self::function_callable_type(func));
                        }
                        crate::LinkedFunction::Native(_) => {
                            return owner_bytecode
                                .callable_signatures
                                .get(&symbol)
                                .cloned()
                                .or(Some(crate::ScriptType::Function));
                        }
                    }
                }
                if let Some(owner_id) = owner.or(self.module)
                    && let Some(table) = linked_table
                {
                    return Self::resolve_in_table(table, owner_id, CallableTarget::Function(symbol));
                }
                owner_bytecode.callable_signatures.get(&symbol).cloned()
            }
            CallableTarget::Closure {
                region,
                type_bindings,
            } => {
                let code = owner_bytecode.regions.get(region as usize)?;
                let raw = Self::region_callable_type(code);
                if type_bindings.is_empty() {
                    Some(raw)
                } else {
                    let bindings: BTreeMap<SymbolId, crate::ScriptType> =
                        type_bindings.iter().cloned().collect();
                    crate::hir::substitute_type(&raw, &bindings).ok()
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Vm {
    // Supplied by the linked executor, never inferred from a serialized value.
    module: Option<u32>,
    linked_modules: LinkedModulesRef,
    outer_frame_depth: usize,
    outer_frame_slots: usize,
    suspended_slots: usize,
    suspended_bytes: usize,
    outer_value_bytes: usize,
    type_bytes: usize,
    type_bindings: BTreeMap<SymbolId, crate::ScriptType>,
    objects: crate::ObjectHeap,
    bytecode: Arc<Bytecode>,
    pc: usize,
    registers: RegisterFrame,
    locals: RegisterFrame,
    globals: crate::GlobalFrame,
    shared_globals: bool,
    waiting_destination: Option<Register>,
    status: VmStatus,
    location: CodeLocation,
    call_stack: Vec<CallFrame>,
}



fn get_member(
    value: &Value,
    name: &str,
    safe: bool,
    optional_field: bool,
    objects: &crate::ObjectHeap,
) -> Result<Value, VmError> {
    if optional_field {
        if safe {
            return match value {
                Value::Optional(None) | Value::Null => Ok(Value::Optional(None)),
                Value::Optional(Some(value)) => get_member(value, name, false, true, objects)
                    .map(|value| Value::Optional(Some(Box::new(value)))),
                value => get_member(value, name, false, true, objects)
                    .map(|value| Value::Optional(Some(Box::new(value)))),
            };
        }
        let member = match value {
            Value::Object(id) => objects.optional_member(*id, name)?,
            Value::Map(fields) => fields.get(name).cloned(),
            Value::Typed { value, .. } => return get_member(value, name, false, true, objects),
            _ => return Err(VmError::TypeMismatch("member receiver is not a record")),
        };
        return Ok(Value::Optional(member.map(Box::new)));
    }
    match value {
        Value::Object(id) => objects.member(*id, name),
        Value::Optional(None) if safe => Ok(Value::Optional(None)),
        Value::Optional(None) => Err(VmError::NullMemberAccess(name.to_string())),
        Value::Optional(Some(value)) if safe => get_member(value, name, false, false, objects)
            .map(|value| Value::Optional(Some(Box::new(value)))),
        Value::Optional(Some(value)) => get_member(value, name, false, false, objects),
        Value::Null if safe => Ok(Value::Optional(None)),
        Value::Map(fields) => fields
            .get(name)
            .cloned()
            .ok_or_else(|| VmError::UnknownMember(name.to_string())),
        Value::Typed { value, .. } => get_member(value, name, safe, false, objects),
        Value::Null => Err(VmError::NullMemberAccess(name.to_string())),
        _ => Err(VmError::TypeMismatch("member receiver is not a record")),
    }
}

fn set_member(value: &mut Value, name: &str, new_value: Value) -> Result<(), VmError> {
    let fields = match value {
        Value::Map(fields) => fields,
        Value::Typed { value, .. } => match value.as_mut() {
            Value::Map(fields) => fields,
            _ => {
                return Err(VmError::TypeMismatch("member receiver is not a record"));
            }
        },
        _ => {
            return Err(VmError::TypeMismatch("member receiver is not a record"));
        }
    };
    let field = fields
        .get_mut(name)
        .ok_or_else(|| VmError::UnknownMember(name.to_string()))?;
    *field = new_value;
    Ok(())
}

pub(crate) fn binary(op: crate::BinaryOp, left: &Value, right: &Value) -> Result<Value, VmError> {
    use crate::BinaryOp;
    if op == BinaryOp::Add
        && let (Value::String(left), Value::String(right)) = (left, right)
    {
        let length = left.len().checked_add(right.len()).filter(|length| *length <= crate::limits::MAX_VALUE_BYTES).ok_or_else(crate::objects::graph::budget_error)?;
        let mut result = String::new();
        result.try_reserve_exact(length).map_err(|_| crate::objects::graph::budget_error())?;
        result.push_str(left);
        result.push_str(right);
        return Ok(Value::String(result));
    }
    macro_rules! integer {
        ($left:expr, $right:expr, $kind:ident) => {{
            let (a, b) = (*$left, *$right);
            return Ok(match op {
                BinaryOp::Equal => Value::Bool(a == b),
                BinaryOp::NotEqual => Value::Bool(a != b),
                BinaryOp::Less => Value::Bool(a < b),
                BinaryOp::LessEqual => Value::Bool(a <= b),
                BinaryOp::Greater => Value::Bool(a > b),
                BinaryOp::GreaterEqual => Value::Bool(a >= b),
                BinaryOp::Add => Value::$kind(a.checked_add(b).ok_or(VmError::IntegerOverflow)?),
                BinaryOp::Subtract => {
                    Value::$kind(a.checked_sub(b).ok_or(VmError::IntegerOverflow)?)
                }
                BinaryOp::Multiply => {
                    Value::$kind(a.checked_mul(b).ok_or(VmError::IntegerOverflow)?)
                }
                BinaryOp::Divide => {
                    if b == 0 {
                        return Err(VmError::DivisionByZero);
                    }
                    Value::$kind(a.checked_div(b).ok_or(VmError::IntegerOverflow)?)
                }
                BinaryOp::Remainder => {
                    if b == 0 {
                        return Err(VmError::DivisionByZero);
                    }
                    Value::$kind(a.checked_rem(b).ok_or(VmError::IntegerOverflow)?)
                }
                _ => return Err(VmError::TypeMismatch("invalid integer operator")),
            });
        }};
    }
    match (left, right) {
        (Value::Int(a), Value::Int(b)) => integer!(a, b, Int),
        (Value::UInt(a), Value::UInt(b)) => integer!(a, b, UInt),
        _ => {}
    }
    if matches!(left, Value::Duration(_)) || matches!(right, Value::Duration(_)) {
        return duration_binary(op, left, right);
    }
    match op {
        BinaryOp::And | BinaryOp::Or => Err(VmError::TypeMismatch(
            "logical operators must be lowered to branches",
        )),
        BinaryOp::Equal => Ok(Value::Bool(left == right)),
        BinaryOp::NotEqual => Ok(Value::Bool(left != right)),
        BinaryOp::Add
        | BinaryOp::Subtract
        | BinaryOp::Multiply
        | BinaryOp::Divide
        | BinaryOp::Remainder => {
            let (Value::Number(left), Value::Number(right)) = (left, right) else {
                return Err(VmError::TypeMismatch("arithmetic expects Number operands"));
            };
            if matches!(op, BinaryOp::Divide | BinaryOp::Remainder) && *right == 0.0 {
                return Err(VmError::DivisionByZero);
            }
            Ok(Value::Number(match op {
                BinaryOp::Add => left + right,
                BinaryOp::Subtract => left - right,
                BinaryOp::Multiply => left * right,
                BinaryOp::Divide => left / right,
                BinaryOp::Remainder => left % right,
                _ => unreachable!(),
            }))
        }
        BinaryOp::Less | BinaryOp::LessEqual | BinaryOp::Greater | BinaryOp::GreaterEqual => {
            let (Value::Number(left), Value::Number(right)) = (left, right) else {
                return Err(VmError::TypeMismatch("comparison expects Number operands"));
            };
            Ok(Value::Bool(match op {
                BinaryOp::Less => left < right,
                BinaryOp::LessEqual => left <= right,
                BinaryOp::Greater => left > right,
                BinaryOp::GreaterEqual => left >= right,
                _ => unreachable!(),
            }))
        }
        BinaryOp::Colon => Err(VmError::TypeMismatch(
            "dialogue operator must resolve to a registered builtin",
        )),
    }
}

fn duration_error(error: crate::DurationError) -> VmError {
    VmError::DurationArithmetic(error.to_string())
}

fn duration_binary(op: crate::BinaryOp, left: &Value, right: &Value) -> Result<Value, VmError> {
    use crate::BinaryOp::*;
    let result = match (left, right) {
        (Value::Duration(a), Value::Duration(b)) => {
            return Ok(match op {
                Equal => Value::Bool(a == b),
                NotEqual => Value::Bool(a != b),
                Less => Value::Bool(a < b),
                LessEqual => Value::Bool(a <= b),
                Greater => Value::Bool(a > b),
                GreaterEqual => Value::Bool(a >= b),
                Add => Value::Duration(a.checked_add(*b).map_err(duration_error)?),
                Subtract => Value::Duration(a.checked_sub(*b).map_err(duration_error)?),
                Divide => {
                    if b.as_nanos() == 0 {
                        return Err(VmError::DivisionByZero);
                    }
                    Value::Number(a.as_nanos() as f64 / b.as_nanos() as f64)
                }
                _ => return Err(VmError::TypeMismatch("invalid Duration operator")),
            });
        }
        (Value::Duration(value), Value::Int(scalar)) => match op {
            Multiply => value.checked_mul_i64(*scalar),
            Divide => {
                if *scalar == 0 { return Err(VmError::DivisionByZero); }
                value.checked_div_i64(*scalar)
            }
            _ => return Err(VmError::TypeMismatch("invalid Duration and Int operator")),
        },
        (Value::Duration(value), Value::UInt(scalar)) => match op {
            Multiply => value.checked_mul_u64(*scalar),
            Divide => {
                if *scalar == 0 { return Err(VmError::DivisionByZero); }
                value.checked_div_u64(*scalar)
            }
            _ => return Err(VmError::TypeMismatch("invalid Duration and UInt operator")),
        },
        (Value::Duration(value), Value::Number(scalar)) => match op {
            Multiply => value.checked_mul_f64(*scalar),
            Divide => {
                if *scalar == 0.0 { return Err(VmError::DivisionByZero); }
                value.checked_div_f64(*scalar)
            }
            _ => return Err(VmError::TypeMismatch("invalid Duration and Float operator")),
        },
        (Value::Int(scalar), Value::Duration(value)) if op == Multiply =>
            value.checked_mul_i64(*scalar),
        (Value::UInt(scalar), Value::Duration(value)) if op == Multiply =>
            value.checked_mul_u64(*scalar),
        (Value::Number(scalar), Value::Duration(value)) if op == Multiply =>
            value.checked_mul_f64(*scalar),
        _ => return Err(VmError::TypeMismatch("Duration operands have incompatible types")),
    };
    result.map(Value::Duration).map_err(duration_error)
}

/// Non-coercing validation of already-exported boundary data. Values and types
/// must use the same symbol space. Does not import, clone, or mutate the value.
pub fn exported_value_matches(value: &Value, ty: &crate::ScriptType) -> Result<bool, VmError> {
    argument_matches(
        value,
        ty,
        &crate::ObjectHeap::default(),
        &CallableResolver::none(),
    )
}


fn cast_value_with_heap(
    value: &Value,
    target: &crate::ScriptType,
    heap: &crate::objects::ObjectHeap,
    resolver: &CallableResolver<'_>,
) -> Result<Value, VmError> {
    use crate::ScriptType as T;
    match (value, target) {
        (_, T::Any) => Ok(value.clone()),
        (Value::List(values), T::List(element)) => values
            .iter()
            .map(|value| cast_value_with_heap(value, element, heap, resolver))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::List),
        (Value::Tuple(values), T::TupleOf(types)) if values.len() == types.len() => values
            .iter()
            .zip(types)
            .map(|(value, ty)| cast_value_with_heap(value, ty, heap, resolver))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Tuple),
        (Value::Null | Value::Optional(None), T::Optional(_)) => Ok(Value::Optional(None)),
        (Value::Optional(Some(value)), T::Optional(inner)) => {
            cast_value_with_heap(value, inner, heap, resolver)
                .map(|v| Value::Optional(Some(Box::new(v))))
        }
        (Value::Optional(Some(value)), target) => {
            cast_value_with_heap(value, target, heap, resolver)
        }
        (value, T::Optional(inner)) => cast_value_with_heap(value, inner, heap, resolver)
            .map(|v| Value::Optional(Some(Box::new(v)))),
        (Value::Object(_), _) => heap
            .export(value)
            .and_then(|exported| cast_value(&exported, target, resolver))
            .map(|_| value.clone()),
        _ => cast_value(value, target, resolver),
    }
}

fn cast_value(
    value: &Value,
    target: &crate::ScriptType,
    resolver: &CallableResolver<'_>,
) -> Result<Value, VmError> {
    use crate::ScriptType;

    let mismatch = || VmError::CastFailed(format!("value cannot be cast to {target:?}"));
    if !matches!(target, ScriptType::Any | ScriptType::Optional(_))
        && let Value::Optional(Some(inner)) = value
    {
        return cast_value(inner, target, resolver);
    }
    match target {
        ScriptType::Any => Ok(value.clone()),
        ScriptType::Unit if matches!(value, Value::Unit) => Ok(value.clone()),
        ScriptType::Ellipsis if matches!(value, Value::Ellipsis) => Ok(value.clone()),
        ScriptType::Bool if matches!(value, Value::Bool(_)) => Ok(value.clone()),
        ScriptType::Int => match value {
            Value::Int(_) => Ok(value.clone()),
            Value::UInt(number) => i64::try_from(*number)
                .map(Value::Int)
                .map_err(|_| mismatch()),
            Value::Number(number) if number.is_finite() => {
                if *number < i64::MIN as f64 || *number >= 9_223_372_036_854_775_808.0 {
                    return Err(mismatch());
                }
                Ok(Value::Int(number.trunc() as i64))
            }
            _ => Err(mismatch()),
        },
        ScriptType::UInt => match value {
            Value::UInt(_) => Ok(value.clone()),
            Value::Int(number) => u64::try_from(*number)
                .map(Value::UInt)
                .map_err(|_| mismatch()),
            Value::Number(number)
                if number.is_finite()
                    && *number >= 0.0
                    && *number < 18_446_744_073_709_551_616.0 =>
            {
                Ok(Value::UInt(number.trunc() as u64))
            }
            _ => Err(mismatch()),
        },
        ScriptType::Float => match value {
            Value::Number(_) => Ok(value.clone()),
            Value::Int(number) => Ok(Value::Number(*number as f64)),
            Value::UInt(number) => Ok(Value::Number(*number as f64)),
            _ => Err(mismatch()),
        },
        ScriptType::Duration if matches!(value, Value::Duration(_)) => Ok(value.clone()),
        ScriptType::String if matches!(value, Value::String(_)) => Ok(value.clone()),
        ScriptType::TextTemplate if matches!(value, Value::TextTemplate(_)) => Ok(value.clone()),
        ScriptType::Symbol if matches!(value, Value::Symbol(_)) => Ok(value.clone()),
        ScriptType::Selector if matches!(value, Value::Selector(_)) => Ok(value.clone()),
        ScriptType::Module if matches!(value, Value::Module(_)) => Ok(value.clone()),
        ScriptType::Function | ScriptType::Callable { .. } => {
            let actual = match value {
                Value::Function { module, symbol } => {
                    resolver.resolve(*module, CallableTarget::Function(*symbol))
                }
                Value::Closure {
                    module,
                    region,
                    type_bindings,
                    ..
                } => resolver.resolve(
                    *module,
                    CallableTarget::Closure {
                        region: *region,
                        type_bindings,
                    },
                ),
                _ => None,
            };
            match actual {
                Some(actual) if target.accepts(&actual) => Ok(value.clone()),
                _ => Err(mismatch()),
            }
        }
        ScriptType::Task if matches!(value, Value::Task(_)) => Ok(value.clone()),
        ScriptType::Named(expected) => match value {
            Value::Typed { type_id, .. } if type_id == expected => Ok(value.clone()),
            Value::Handle { type_id, .. } if *type_id == expected.0 => Ok(value.clone()),
            _ => Err(mismatch()),
        },
        ScriptType::Enum { name, variants, .. } => match value {
            Value::Typed {
                type_id,
                value: payload,
            } if name == type_id => {
                let Value::Tuple(fields) = payload.as_ref() else {
                    return Err(mismatch());
                };
                let Some(Value::Symbol(tag)) = fields.first() else {
                    return Err(mismatch());
                };
                let Some(types) = variants.get(tag) else {
                    return Err(mismatch());
                };
                if types.len() + 1 != fields.len() {
                    return Err(mismatch());
                }
                let mut values = vec![Value::Symbol(tag.clone())];
                for (value, ty) in fields[1..].iter().zip(types) {
                    values.push(cast_value(value, ty, resolver)?);
                }
                Ok(Value::Typed {
                    type_id: *name,
                    value: Box::new(Value::Tuple(values)),
                })
            }
            _ => Err(mismatch()),
        },
        ScriptType::Struct {
            name,
            fields,
            field_order,
            ..
        } => match value {
            Value::Typed { type_id, value } if type_id == name => match value.as_ref() {
                Value::Map(values) => ScriptType::ordered_struct_fields(fields, field_order)
                    .into_iter()
                    .map(|(field, ty)| {
                        let value = values.get(field).ok_or_else(mismatch)?;
                        Ok((field.to_owned(), cast_value(value, ty, resolver)?))
                    })
                    .collect::<Result<crate::IndexMap<_, _>, _>>()
                    .map(|value| Value::Typed {
                        type_id: *name,
                        value: Box::new(Value::Map(value)),
                    }),
                _ => Err(mismatch()),
            },
            _ => Err(mismatch()),
        },
        ScriptType::TypeParameter(_) => Err(VmError::CastFailed(
            "cast target contains an unresolved generic parameter".into(),
        )),
        ScriptType::Optional(inner) => match value {
            Value::Optional(None) | Value::Null => Ok(Value::Optional(None)),
            Value::Optional(Some(value)) => cast_value(value, inner, resolver)
                .map(|value| Value::Optional(Some(Box::new(value)))),
            value => cast_value(value, inner, resolver)
                .map(|value| Value::Optional(Some(Box::new(value)))),
        },
        ScriptType::Union(types) => types
            .iter()
            .find_map(|candidate| cast_value(value, candidate, resolver).ok())
            .ok_or_else(mismatch),
        ScriptType::TupleOf(types) => {
            let Value::Tuple(values) = value else {
                return Err(mismatch());
            };
            if values.len() != types.len() {
                return Err(mismatch());
            }
            Ok(Value::Tuple(
                values
                    .iter()
                    .zip(types)
                    .map(|(value, ty)| cast_value(value, ty, resolver))
                    .collect::<Result<_, _>>()?,
            ))
        }
        ScriptType::Tuple if matches!(value, Value::Tuple(_)) => Ok(value.clone()),
        ScriptType::List(element) => match value {
            Value::List(values) => values
                .iter()
                .map(|value| cast_value(value, element, resolver))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::List),
            _ => Err(mismatch()),
        },
        ScriptType::Record(fields) => match value {
            Value::Map(values) => {
                if !fields.keys().all(|name| values.contains_key(name)) {
                    return Err(mismatch());
                }
                values
                    .iter()
                    .filter_map(|(name, value)| {
                        fields
                            .get(name)
                            .map(|ty| Ok((name.clone(), cast_value(value, ty, resolver)?)))
                    })
                    .collect::<Result<crate::IndexMap<_, _>, _>>()
                    .map(Value::Map)
            }
            _ => Err(mismatch()),
        },
        ScriptType::PartialRecord(fields) => match value {
            Value::Map(values) => values
                .iter()
                .map(|(name, value)| {
                    let ty = fields.get(name).ok_or_else(mismatch)?;
                    Ok((name.clone(), cast_value(value, ty, resolver)?))
                })
                .collect::<Result<crate::IndexMap<_, _>, _>>()
                .map(Value::Map),
            _ => Err(mismatch()),
        },
        ScriptType::Map(key, element) if key.as_ref() == &ScriptType::String => match value {
            Value::Map(values) => values
                .iter()
                .map(|(name, value)| Ok((name.clone(), cast_value(value, element, resolver)?)))
                .collect::<Result<crate::IndexMap<_, _>, _>>()
                .map(Value::Map),
            _ => Err(mismatch()),
        },
        _ => Err(mismatch()),
    }
}

fn default_value(target: &crate::ScriptType) -> Result<Value, VmError> {
    fn build(target: &crate::ScriptType, depth: usize) -> Result<Value, VmError> {
        use crate::ScriptType;
        if depth > 64 {
            return Err(VmError::ResourceLimit("default value nesting exceeds limit"));
        }
        Ok(match target {
            ScriptType::Unit => Value::Unit,
            ScriptType::Bool => Value::Bool(false),
            ScriptType::Int => Value::Int(0),
            ScriptType::UInt => Value::UInt(0),
            ScriptType::Float => Value::Number(0.0),
            ScriptType::Duration => Value::Duration(crate::ScriptDuration::ZERO),
            ScriptType::String => Value::String(String::new()),
            ScriptType::TextTemplate => Value::TextTemplate(crate::runtime::TemplateValue {
                source: String::new(),
                captures: BTreeMap::new().into(),
                id: None,
            }),
            ScriptType::Optional(_) => Value::Optional(None),
            ScriptType::List(_) => Value::List(Vec::new()),
            ScriptType::Map(_, _) => Value::Map(crate::IndexMap::new()),
            ScriptType::TupleOf(types) => Value::Tuple(
                types
                    .iter()
                    .map(|ty| build(ty, depth + 1))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            ScriptType::Record(fields) => Value::Map(
                fields
                    .iter()
                    .map(|(name, ty)| Ok((name.clone(), build(ty, depth + 1)?)))
                    .collect::<Result<crate::IndexMap<_, _>, _>>()?,
            ),
            ScriptType::Struct {
                name,
                fields,
                field_order,
                ..
            } => Value::Typed {
                type_id: *name,
                value: Box::new(Value::Map(
                    ScriptType::ordered_struct_fields(fields, field_order)
                        .into_iter()
                        .map(|(field, ty)| Ok((field.to_owned(), build(ty, depth + 1)?)))
                        .collect::<Result<crate::IndexMap<_, _>, _>>()?,
                )),
            },
            _ => return Err(VmError::TypeMismatch("type does not implement Default")),
        })
    }
    build(target, 0)
}

fn deserialize_value_with_heap(
    value: &Value,
    target: &crate::ScriptType,
    heap: &crate::ObjectHeap,
) -> Result<Value, VmError> {
    let mut exported = value.clone();
    heap.export_values(std::iter::once(&mut exported))?;
    let mut enclosing_structs = std::collections::BTreeMap::new();
    deserialize_value(&exported, target, 0, &mut enclosing_structs)
}

fn deserialize_value<'a>(
    value: &Value,
    target: &'a crate::ScriptType,
    depth: usize,
    enclosing_structs: &mut std::collections::BTreeMap<SymbolId, &'a crate::ScriptType>,
) -> Result<Value, VmError> {
    use crate::ScriptType;
    if depth > 64 {
        return Err(VmError::DeserializeFailed(
            "deserialized value nesting exceeds limit".into(),
        ));
    }
    let mismatch = || VmError::DeserializeFailed(format!("failed to deserialize value as {target:?}"));
    match target {
        ScriptType::Unit if matches!(value, Value::Unit) => Ok(Value::Unit),
        ScriptType::Bool if matches!(value, Value::Bool(_)) => Ok(value.clone()),
        ScriptType::Int if matches!(value, Value::Int(_)) => Ok(value.clone()),
        ScriptType::UInt if matches!(value, Value::UInt(_)) => Ok(value.clone()),
        ScriptType::Float => match value {
            Value::Number(n) if n.is_finite() => Ok(Value::Number(*n)),
            Value::Int(n) => Ok(Value::Number(*n as f64)),
            Value::UInt(n) => Ok(Value::Number(*n as f64)),
            _ => Err(mismatch()),
        },
        ScriptType::Duration if matches!(value, Value::Duration(_)) => Ok(value.clone()),
        ScriptType::String if matches!(value, Value::String(_)) => Ok(value.clone()),
        ScriptType::TextTemplate if matches!(value, Value::TextTemplate(_)) => Ok(value.clone()),
        ScriptType::Symbol if matches!(value, Value::Symbol(_)) => Ok(value.clone()),
        ScriptType::Module if matches!(value, Value::Module(_)) => Ok(value.clone()),
        ScriptType::Named(expected) => {
            if let Some(&struct_target) = enclosing_structs.get(expected) {
                deserialize_value(value, struct_target, depth + 1, enclosing_structs)
            } else {
                Err(mismatch())
            }
        }
        ScriptType::Optional(inner) => match value {
            Value::Optional(None) | Value::Null => Ok(Value::Optional(None)),
            Value::Optional(Some(inner_val)) => {
                deserialize_value(inner_val, inner, depth + 1, enclosing_structs)
                    .map(|v| Value::Optional(Some(Box::new(v))))
            }
            other => {
                deserialize_value(other, inner, depth + 1, enclosing_structs)
                    .map(|v| Value::Optional(Some(Box::new(v))))
            }
        },
        ScriptType::TupleOf(types) => {
            let Value::Tuple(values) = value else {
                return Err(mismatch());
            };
            if values.len() != types.len() {
                return Err(mismatch());
            }
            Ok(Value::Tuple(
                values
                    .iter()
                    .zip(types)
                    .map(|(v, ty)| deserialize_value(v, ty, depth + 1, enclosing_structs))
                    .collect::<Result<_, _>>()?,
            ))
        }
        ScriptType::List(element) => match value {
            Value::List(values) => values
                .iter()
                .map(|v| deserialize_value(v, element, depth + 1, enclosing_structs))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::List),
            _ => Err(mismatch()),
        },
        ScriptType::Record(fields) => match value {
            Value::Map(values) => {
                if !fields.keys().all(|name| values.contains_key(name)) {
                    return Err(mismatch());
                }
                values
                    .iter()
                    .filter_map(|(name, field)| {
                        fields.get(name).map(|ty| {
                            Ok((
                                name.clone(),
                                deserialize_value(field, ty, depth + 1, enclosing_structs)?,
                            ))
                        })
                    })
                    .collect::<Result<crate::IndexMap<_, _>, _>>()
                    .map(Value::Map)
            }
            _ => Err(mismatch()),
        },
        ScriptType::Map(key, element) if key.as_ref() == &ScriptType::String => match value {
            Value::Map(values) => values
                .iter()
                .map(|(name, v)| {
                    Ok((
                        name.clone(),
                        deserialize_value(v, element, depth + 1, enclosing_structs)?,
                    ))
                })
                .collect::<Result<crate::IndexMap<_, _>, _>>()
                .map(Value::Map),
            _ => Err(mismatch()),
        },
        ScriptType::Struct {
            name,
            fields,
            field_order,
            ..
        } => match value {
            Value::Typed { type_id, value } if type_id == name => match value.as_ref() {
                Value::Map(values) => {
                    let prev = enclosing_structs.insert(*name, target);
                    let result = ScriptType::ordered_struct_fields(fields, field_order)
                        .into_iter()
                        .map(|(field, ty)| {
                            let v = values.get(field).ok_or_else(mismatch)?;
                            Ok((
                                field.to_owned(),
                                deserialize_value(v, ty, depth + 1, enclosing_structs)?,
                            ))
                        })
                        .collect::<Result<crate::IndexMap<_, _>, _>>()
                        .map(|map| Value::Typed {
                            type_id: *name,
                            value: Box::new(Value::Map(map)),
                        });
                    if let Some(prev) = prev {
                        enclosing_structs.insert(*name, prev);
                    } else {
                        enclosing_structs.remove(name);
                    }
                    result
                }
                _ => Err(mismatch()),
            },
            _ => Err(mismatch()),
        },
        ScriptType::Enum { name, variants, .. } => match value {
            Value::Typed {
                type_id,
                value: payload,
            } if name == type_id => {
                let Value::Tuple(fields) = payload.as_ref() else {
                    return Err(mismatch());
                };
                let Some(Value::Symbol(tag)) = fields.first() else {
                    return Err(mismatch());
                };
                let Some(types) = variants.get(tag) else {
                    return Err(mismatch());
                };
                if types.len() + 1 != fields.len() {
                    return Err(mismatch());
                }
                let mut values = vec![Value::Symbol(tag.clone())];
                for (v, ty) in fields[1..].iter().zip(types) {
                    values.push(deserialize_value(v, ty, depth + 1, enclosing_structs)?);
                }
                Ok(Value::Typed {
                    type_id: *name,
                    value: Box::new(Value::Tuple(values)),
                })
            }
            _ => Err(mismatch()),
        },
        ScriptType::Union(types) => types
            .iter()
            .find_map(|candidate| deserialize_value(value, candidate, depth + 1, enclosing_structs).ok())
            .ok_or_else(mismatch),
        ScriptType::TypeParameter(_) => Err(VmError::DeserializeFailed(
            "deserialize target contains an unresolved generic parameter".into(),
        )),
        _ => Err(mismatch()),
    }
}

fn serialize_value_with_heap(
    value: &Value,
    target: &crate::ScriptType,
    heap: &crate::ObjectHeap,
) -> Result<Value, VmError> {
    let mut exported = value.clone();
    heap.export_values(std::iter::once(&mut exported))?;
    let mut enclosing_structs = std::collections::BTreeMap::new();
    deserialize_value(&exported, target, 0, &mut enclosing_structs).map_err(|error| match error {
        VmError::DeserializeFailed(message) => {
            VmError::SerializeFailed(message.replace("deserialize", "serialize"))
        }
        other => other,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VmError {
    ResourceLimit(&'static str),
    IntegerOverflow,
    DurationArithmetic(String),
    ReadOnlyValue,
    ProgramFingerprintMismatch,
    InvalidObject(crate::ObjectId),
    CyclicHostValue,
    Panic {
        message: String,
        span: Span,
        frames: Vec<crate::debug::StackTraceFrame>,
    },
    UndefinedInstruction(String),
    UnsupportedBytecode(u16),
    InvalidProgramCounter(usize),
    InvalidRegister(Register),
    InvalidLocal(u32),
    InvalidGlobal(u32),
    UnknownSymbol(SymbolId),
    UnknownString(StringId),
    UnknownMember(String),
    NullMemberAccess(String),
    CastFailed(String),
    SerializeFailed(String),
    DeserializeFailed(String),
    UninitializedLocal(u32),
    UninitializedGlobal(u32),
    TypeMismatch(&'static str),
    DivisionByZero,
    NotWaitingForHost,
    SourceHashMismatch,
    BuiltinManifestMismatch,
    FrameShapeMismatch,
    InvalidSnapshot(String),
    UnknownFunction(u32),
    UnknownRegion(u32),
    FunctionArity {
        expected: usize,
        actual: usize,
    },
    ArgumentTypeMismatch {
        argument: usize,
        expected: String,
    },
    ReturnOutsideFunction,
}

impl VmError {
    pub fn render_diagnostic(&self, options: crate::RenderOptions) -> Option<String> {
        let Self::Panic {
            message, frames, ..
        } = self
        else {
            return None;
        };
        let mut output = format!("script panicked: {message}\n");
        let pretty_start = frames.len().saturating_sub(3);
        for (index, frame) in frames.iter().enumerate() {
            if index >= pretty_start
                && let (Some(source), Some(span)) = (&frame.source, frame.span)
            {
                let mut sources = crate::SourceMap::new();
                let id = sources.insert(&source.path, &source.text);
                let diagnostic = crate::Diagnostic::error(format!("at {}", frame.function))
                    .with_code("HKS-PANIC")
                    .with_label(crate::DiagnosticLabel::primary(id, span.range()));
                output.push_str(&crate::render_diagnostics(&[diagnostic], &sources, options));
            } else {
                output.push_str(&format!("  at {}\n", frame.location()));
            }
        }
        Some(output)
    }

    pub fn diagnostic(&self, source: crate::SourceId) -> crate::Diagnostic {
        match self {
            Self::Panic { message, span, .. } => crate::Diagnostic::error(message)
                .with_code("HKS-PANIC")
                .with_label(crate::DiagnosticLabel::primary(source, span.range())),
            error => crate::Diagnostic::error(format!("{error:?}")).with_code("HKS-RUNTIME"),
        }
    }
}

impl std::fmt::Display for VmError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(rendered) = self.render_diagnostic(crate::RenderOptions::terminal()) {
            return formatter.write_str(&rendered);
        }
        match self {
            Self::InvalidSnapshot(message) => write!(formatter, "invalid VM snapshot: {message}"),
            Self::ProgramFingerprintMismatch => formatter.write_str("compiled program fingerprint does not match the saved program; restoring its program counter is unspecified"),
            Self::ReadOnlyValue => formatter.write_str("cannot modify a read-only value; request changes through an explicitly provided callback"),
            Self::Panic { message, span, .. } => write!(
                formatter,
                "script panicked at bytes {}..{}: {message}",
                span.start, span.end
            ),
            error => write!(formatter, "{error:?}"),
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod perf_index_tests {
    use super::*;
    use crate::{BuiltinId, BuiltinManifest, parse_program};

    fn compile_test(source: &str) -> Bytecode {
        let manifest = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
        compile_with_manifest(&parse_program(source).expect("source parses"), 91, &manifest)
            .expect("compile script")
    }

    fn linear_site_ordinal(bytecode: &Bytecode, location: CodeLocation, pc: usize) -> u32 {
        let target = (location, pc);
        let mut ordinal: u32 = 0;
        let scan = |loc: CodeLocation, code: &[Instruction], ordinal: &mut u32| -> Option<u32> {
            for (idx, instruction) in code.iter().enumerate() {
                if is_site_instruction(instruction) {
                    *ordinal = ordinal.saturating_add(1);
                    if (loc, idx) == target {
                        return Some(*ordinal);
                    }
                }
            }
            None
        };
        if let Some(found) = scan(CodeLocation::Entry, &bytecode.instructions, &mut ordinal) {
            return found;
        }
        for (index, function) in bytecode.functions.iter().enumerate() {
            if let Some(found) = scan(
                CodeLocation::Function(index as u32),
                &function.instructions,
                &mut ordinal,
            ) {
                return found;
            }
        }
        for (index, region) in bytecode.regions.iter().enumerate() {
            if let Some(found) = scan(
                CodeLocation::Region(index as u32),
                &region.instructions,
                &mut ordinal,
            ) {
                return found;
            }
        }
        ordinal.saturating_add(1)
    }

    #[test]
    fn site_ordinal_index_matches_linear_scan_across_all_sections_and_vm_steps() {
        let source = r#"
fn helper(x: Int) -> Int {
    "inside helper"
    x + 1
}

fn make_closure(y: Int) -> () -> Int {
    {
        "inside closure"
        helper(y)
    }
}

"first line"
let a = helper(1)
let f = make_closure(a)
let b = f()
"last line"
"#;
        let bytecode = compile_test(source);
        assert!(!bytecode.functions.is_empty());
        assert!(!bytecode.regions.is_empty());

        for pc in 0..=bytecode.instructions.len() + 1 {
            assert_eq!(
                bytecode.site_ordinal(CodeLocation::Entry, pc),
                linear_site_ordinal(&bytecode, CodeLocation::Entry, pc),
                "entry pc {pc}"
            );
        }
        for (i, function) in bytecode.functions.iter().enumerate() {
            let loc = CodeLocation::Function(i as u32);
            for pc in 0..=function.instructions.len() + 1 {
                assert_eq!(
                    bytecode.site_ordinal(loc, pc),
                    linear_site_ordinal(&bytecode, loc, pc),
                    "function {i} pc {pc}"
                );
            }
        }
        for (i, region) in bytecode.regions.iter().enumerate() {
            let loc = CodeLocation::Region(i as u32);
            for pc in 0..=region.instructions.len() + 1 {
                assert_eq!(
                    bytecode.site_ordinal(loc, pc),
                    linear_site_ordinal(&bytecode, loc, pc),
                    "region {i} pc {pc}"
                );
            }
        }
        assert_eq!(
            bytecode.site_ordinal(CodeLocation::Function(999), 0),
            linear_site_ordinal(&bytecode, CodeLocation::Function(999), 0)
        );
        assert_eq!(
            bytecode.site_ordinal(CodeLocation::Region(999), 0),
            linear_site_ordinal(&bytecode, CodeLocation::Region(999), 0)
        );

        // Verify live VM `current_site_ordinal` across stepping through narration.
        let mut vm = Vm::new(Arc::new(bytecode.clone())).expect("vm");
        let mut seen = Vec::new();
        loop {
            let snap = vm.snapshot();
            assert_eq!(
                vm.current_site_ordinal(),
                linear_site_ordinal(&bytecode, snap.location, snap.pc.saturating_sub(1))
            );
            match vm.step().expect("step") {
                Some(VmEvent::Statement(
                    StatementValue::String(_) | StatementValue::TextTemplate(_),
                )) => {
                    seen.push(vm.current_site_ordinal());
                }
                Some(VmEvent::Completed(_)) => break,
                _ => {}
            }
        }
        assert_eq!(seen.len(), 5);
    }

    #[test]
    fn source_line_partition_point_matches_linear_newline_count_on_edge_cases() {
        let cases = [
            "",
            "single line no newline",
            "a\nb\nc",
            "a\n",
            "\n\n\n",
            "a\r\nb\r\n\r\nc",
            "日本語\nテスト\r\n🚀✨\nend",
        ];
        for text in cases {
            let starts = compute_line_starts(text);
            let mut bytecode = compile_test("\"hi\"");
            Arc::make_mut(&mut bytecode.debug).source = Some(crate::debug::DebugSource {
                path: "edge.hks".into(),
                text: text.into(),
            });
            for offset in 0..=text.len() + 2 {
                let clamped = offset.min(text.len());
                let expected = text.as_bytes()[..clamped]
                    .iter()
                    .filter(|&&b| b == b'\n')
                    .count()
                    + 1;
                assert_eq!(
                    starts.partition_point(|&s| s <= clamped),
                    expected,
                    "text={text:?} offset={offset}"
                );
                assert_eq!(
                    bytecode.source_line(offset),
                    Some(expected),
                    "bytecode.source_line text={text:?} offset={offset}"
                );
            }
        }
    }
}
mod type_binding_table {
    use std::collections::BTreeMap;
    use crate::SymbolId;
    use serde::{Deserialize, Serialize};
    pub(super) fn serialize<S: serde::Serializer>(
        values: &BTreeMap<SymbolId, crate::ScriptType>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        values.iter().collect::<Vec<_>>().serialize(serializer)
    }
    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<SymbolId, crate::ScriptType>, D::Error> {
        let entries = Vec::<(SymbolId, crate::ScriptType)>::deserialize(deserializer)?;
        let count = entries.len();
        let values: BTreeMap<_, _> = entries.into_iter().collect();
        if values.len() != count {
            return Err(serde::de::Error::custom("duplicate generic type binding"));
        }
        Ok(values)
    }
}
