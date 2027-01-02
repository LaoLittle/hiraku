mod conditionals;
mod enums;
mod flow;
mod inference;
mod lifecycle;
mod strings;
pub use strings::auto_text_id;
mod type_admission;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bumpalo::Bump;

use crate::{
    BinaryOp, Block, CastMode, Expr, ExprKind, NumberUnit, Program, Span, Stmt, SymbolId,
    SymbolInterner, SymbolManifest, TypeExpr, TypeExprKind,
    runtime::{BuiltinId, BuiltinManifest},
};

use super::{ScriptType, TypeId, TypeTable, normalize_program_symbols};

macro_rules! hir_id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub u32);
    };
}

hir_id!(HirLocalId);
hir_id!(HirGlobalId);
hir_id!(HirFunctionId);

/// Session-owned allocation arena for HIR nodes.
///
/// HIR references are valid for exactly the lifetime of this arena. Semantic
/// identities which survive HIR (symbols, locals, globals, functions and
/// types) remain compact IDs; tree edges are direct references.
#[derive(Default)]
pub struct HirArena {
    bump: Bump,
}

impl HirArena {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn alloc<T>(&self, value: T) -> &T {
        self.bump.alloc(value)
    }

    pub fn alloc_slice_copy<T: Copy>(&self, values: &[T]) -> &[T] {
        self.bump.alloc_slice_copy(values)
    }

    fn alloc_str(&self, value: &str) -> &str {
        self.bump.alloc_str(value)
    }

    pub fn allocated_bytes(&self) -> usize {
        self.bump.allocated_bytes()
    }
}

#[derive(Debug)]
pub struct HirProgram<'hir> {
    /// Non-fatal diagnostics in source order, collected only during final lowering.
    pub warnings: Vec<CompileWarning>,
    pub global_types: Vec<SymbolId>,
    pub symbols: SymbolManifest,
    pub types: TypeTable,
    pub locals: &'hir [HirLocal],
    pub globals: &'hir [HirGlobal],
    pub functions: &'hir [HirFunction<'hir>],
    pub entry: &'hir HirBlock<'hir>,
    /// Translatable literals in source order.
    pub texts: Vec<TranslatableText>,
    /// Declared nominal struct/enum schemas in this module (using `symbols` plus
    /// any overflow spellings in `nominal_type_symbols`).
    pub nominal_types: Vec<ScriptType>,
    /// Overflow symbol spellings referenced by `nominal_types` beyond `symbols.len()`.
    pub nominal_type_symbols: Vec<String>,
    /// Sidecar parameter labels and constant defaults for declared functions in this module.
    pub function_call_specs: BTreeMap<SymbolId, Arc<crate::call_binding::FunctionCallSpec>>,
    /// Sidecar nominal `struct` field default construction specs visible in this module.
    pub struct_constructions: BTreeMap<SymbolId, Arc<crate::call_binding::StructConstructionSpec>>,
    /// Resolved logical callable signatures for external functions referenced by this module.
    pub external_callable_types: BTreeMap<SymbolId, ScriptType>,
}

/// A string literal lowered as translatable `TextTemplate` rich text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranslatableText {
    /// The string literal, including its quotes.
    pub span: Span,
    pub id: Option<String>,
    /// Optional explicit annotation span, when present.
    pub id_span: Option<Span>,
    /// Decoded template text.
    pub source: String,
    /// Distinct `#env` field paths such as `player.name`, in source order.
    pub env_paths: Vec<String>,
}

/// Collects each module's translatable literals while a project compiles.
#[derive(Debug, Default)]
pub struct TranslatableTextCollector {
    /// Source path to its literals in source order.
    pub modules: BTreeMap<String, Vec<TranslatableText>>,
    current: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileWarning {
    pub message: String,
    pub span: Option<Span>,
}

impl CompileWarning {
    pub fn diagnostic(&self, source: crate::SourceId) -> crate::Diagnostic {
        let mut diagnostic = crate::Diagnostic::warning(&self.message).with_code("HKS-MUST-USE");
        if let Some(span) = self.span {
            diagnostic =
                diagnostic.with_label(crate::DiagnosticLabel::primary(source, span.range()));
        }
        diagnostic
    }
}

/// Collect final lowering warnings by source path during project compilation.
#[derive(Default, Debug)]
pub struct CompileWarningCollector {
    pub modules: BTreeMap<String, Vec<CompileWarning>>,
    current: String,
}

impl crate::hir::HirPass for CompileWarningCollector {
    fn begin_module(&mut self, path: &str) {
        path.clone_into(&mut self.current);
    }

    fn run<'hir>(
        &mut self,
        _arena: &'hir HirArena,
        program: &mut HirProgram<'hir>,
        _manifest: &BuiltinManifest,
    ) -> Result<(), Vec<crate::CompileError>> {
        self.modules
            .insert(self.current.clone(), program.warnings.clone());
        Ok(())
    }
}

impl crate::hir::HirPass for TranslatableTextCollector {
    fn begin_module(&mut self, path: &str) {
        path.clone_into(&mut self.current);
    }

    fn run<'hir>(
        &mut self,
        _arena: &'hir HirArena,
        program: &mut HirProgram<'hir>,
        _manifest: &BuiltinManifest,
    ) -> Result<(), Vec<crate::CompileError>> {
        self.modules
            .insert(self.current.clone(), program.texts.clone());
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HirExpr<'hir> {
    pub kind: HirExprKind<'hir>,
    pub ty: TypeId,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HirExprKind<'hir> {
    /// A value-producing conditional always has two branches. Discarded
    /// conditionals use HirStmtKind::If and retain per-statement hooks.
    If {
        condition: &'hir HirExpr<'hir>,
        then_block: &'hir HirBlock<'hir>,
        else_block: &'hir HirBlock<'hir>,
    },
    When {
        value: &'hir HirExpr<'hir>,
        type_name: SymbolId,
        arms: &'hir [HirWhenArm<'hir>],
    },
    Intrinsic {
        operation: crate::intrinsics::Intrinsic,
        argument: &'hir HirExpr<'hir>,
    },
    BinaryIntrinsic {
        operation: crate::intrinsics::BinaryIntrinsic,
        left: &'hir HirExpr<'hir>,
        right: &'hir HirExpr<'hir>,
    },
    GuardNever(&'hir HirExpr<'hir>),
    Literal(HirLiteral<'hir>),
    Local(HirLocalId),
    Global(HirGlobalId),
    Function(HirFunctionId),
    Builtin(BuiltinId),
    Selector(SymbolId),
    Symbol(SymbolId),
    Unresolved(SymbolId),
    UnaryMinus(&'hir HirExpr<'hir>),
    Member {
        object: &'hir HirExpr<'hir>,
        member: SymbolId,
        safe: bool,
        optional_field: bool,
    },
    TupleIndex {
        object: &'hir HirExpr<'hir>,
        index: u32,
        safe: bool,
    },
    NonNull(&'hir HirExpr<'hir>),
    OptionalSome(&'hir HirExpr<'hir>),
    Cast {
        value: &'hir HirExpr<'hir>,
        target: &'hir ScriptType,
        mode: CastMode,
    },
    AutoOp {
        op: crate::AutoOp,
        value: Option<&'hir HirExpr<'hir>>,
        target: &'hir ScriptType,
    },
    Call {
        type_bindings: &'hir [(SymbolId, TypeId)],
        callee: &'hir HirExpr<'hir>,
        arguments: &'hir [HirArgument<'hir>],
        function: ResolvedFunction,
    },
    /// Translatable rich text. Each capture is a dotted `#env` path and the
    /// scalar read it denotes, evaluated when the literal is.
    TextTemplate {
        source: &'hir str,
        id: Option<&'hir str>,
        captures: &'hir [(&'hir str, &'hir HirExpr<'hir>)],
    },
    Tuple(&'hir [&'hir HirExpr<'hir>]),
    List(&'hir [&'hir HirExpr<'hir>]),
    JoinStrings(&'hir [&'hir HirExpr<'hir>]),
    Variant {
        type_name: SymbolId,
        variant: SymbolId,
        values: &'hir [&'hir HirExpr<'hir>],
    },
    Map {
        type_name: Option<SymbolId>,
        fields: &'hir [(SymbolId, &'hir HirExpr<'hir>)],
    },
    Lambda {
        parameters: &'hir [HirLocalId],
        body: &'hir HirBlock<'hir>,
        return_value: bool,
    },
    Block(&'hir HirBlock<'hir>),
    Binary {
        left: &'hir HirExpr<'hir>,
        op: BinaryOp,
        right: &'hir HirExpr<'hir>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HirWhenArm<'hir> {
    pub variant: SymbolId,
    pub bindings: &'hir [HirLocalId],
    pub body: &'hir HirBlock<'hir>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HirLiteral<'hir> {
    Int(i64),
    UInt(u64),
    Duration(crate::ScriptDuration),
    Unit,
    Null,
    Ellipsis,
    Bool(bool),
    Number { value: f64, unit: NumberUnit },
    String(&'hir str),
    Module(&'hir str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolvedFunction {
    User(HirFunctionId),
    Builtin(BuiltinId),
    /// A symbol intentionally left for the runtime linker (for example a
    /// `global fn` exported by another script module).
    External(SymbolId),
    Dynamic,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HirArgument<'hir> {
    pub label: Option<SymbolId>,
    pub value: &'hir HirExpr<'hir>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HirStmt<'hir> {
    pub kind: HirStmtKind<'hir>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HirStmtKind<'hir> {
    Return(Option<&'hir HirExpr<'hir>>),
    Let {
        local: HirLocalId,
        value: &'hir HirExpr<'hir>,
        commit: Option<&'hir HirExpr<'hir>>,
    },
    Global {
        global: HirGlobalId,
        value: Option<&'hir HirExpr<'hir>>,
        commit: Option<&'hir HirExpr<'hir>>,
    },
    Assign {
        target: &'hir HirPlace<'hir>,
        value: &'hir HirExpr<'hir>,
    },
    Expr(&'hir HirExpr<'hir>),
    If {
        condition: &'hir HirExpr<'hir>,
        then_block: &'hir HirBlock<'hir>,
        else_block: Option<&'hir HirBlock<'hir>>,
    },
    While {
        condition: &'hir HirExpr<'hir>,
        body: &'hir HirBlock<'hir>,
    },
    Break,
    Continue,
}

/// Recursive lvalue representation. `player.stats.health` is two nested
/// `Member` nodes, not a root string plus a flattened path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HirPlace<'hir> {
    Local(HirLocalId),
    Global(HirGlobalId),
    Member {
        object: &'hir HirPlace<'hir>,
        member: SymbolId,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HirBlock<'hir> {
    pub statements: &'hir [&'hir HirStmt<'hir>],
    pub span: Span,
}

impl<'hir> HirBlock<'hir> {
    pub fn tail_expression(&self) -> Option<&'hir HirExpr<'hir>> {
        match self.statements.last()?.kind {
            HirStmtKind::Expr(value) => Some(value),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HirLocal {
    pub name: SymbolId,
    pub ty: TypeId,
    pub mutable: bool,
    pub owner: Option<HirFunctionId>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HirGlobal {
    pub name: SymbolId,
    pub ty: TypeId,
    pub mutable: bool,
    pub embedding_owned: bool,
    pub span: Option<Span>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HirFunction<'hir> {
    pub inline: bool,
    pub track_caller: bool,
    pub name: SymbolId,
    pub exported: bool,
    pub context_count: u8,
    pub auto_bounds: &'hir [(SymbolId, &'hir str)],
    pub parameters: &'hir [HirLocalId],
    pub result: TypeId,
    pub body: &'hir HirBlock<'hir>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweringError {
    pub message: String,
    pub span: Span,
}

/// Lowers source syntax into arena-backed, typed HIR. Source literals are
/// copied into the same arena, so the AST may be dropped after this returns.
pub fn lower_to_hir<'hir>(
    arena: &'hir HirArena,
    program: &Program,
    manifest: Option<&BuiltinManifest>,
) -> Result<HirProgram<'hir>, Vec<LoweringError>> {
    let protocol_associated_types = super::prepare::collect_protocol_associated_types(program);
    let program = super::prepare::prepare_with_context(program, manifest, None)?;
    let mut lowerer = Lowerer::new(arena, &program, manifest, None);
    lowerer.protocol_associated_types = protocol_associated_types;
    lowerer.lower(&program)
}

pub(crate) fn resolve_declaration_metadata(
    program: &Program,
    manifest: &BuiltinManifest,
    interface: &crate::project::ProjectInterface,
    origins: crate::project::TypeOrigins,
    budget: &mut crate::project::Budget,
) -> Result<crate::project::DeclarationMetadata, Vec<LoweringError>> {
    let protocol_associated_types = super::prepare::collect_protocol_associated_types(program);
    let program = super::prepare::prepare_with_context(
        program,
        Some(manifest),
        Some(interface.types.as_ref()),
    )?;
    let arena = HirArena::new();
    let (manifest, symbols) =
        super::prepare::admit_native_symbols(&program, manifest, &interface.symbols);
    let mut lowerer = Lowerer::new(&arena, &program, Some(&manifest), Some(symbols));
    lowerer.protocol_associated_types = protocol_associated_types;
    lowerer.external_types = interface.types.clone();
    lowerer.external_nominal_origins = interface.nominal_origins.clone();
    lowerer.declare_types(&program);
    lowerer.declare_functions(&program);
    let mut types = BTreeMap::new();
    for statement in &program.statements {
        let (Stmt::Struct {
            name,
            type_parameters,
            span,
            ..
        }
        | Stmt::Enum {
            name,
            type_parameters,
            span,
            ..
        }
        | Stmt::TypeAlias {
            name,
            type_parameters,
            span,
            ..
        }) = statement
        else {
            continue;
        };
        if type_parameters.is_empty()
            && let Some(ty) = lowerer.require_named_type(name, &[], *span)
        {
            budget
                .metadata_type(name, &ty, types.len())
                .map_err(|error| {
                    vec![LoweringError {
                        message: error.message,
                        span: *span,
                    }]
                })?;
            types.insert(name.clone(), ty);
        }
    }
    let mut functions = BTreeMap::new();
    let mut call_specs = BTreeMap::new();
    for function in std::mem::take(&mut lowerer.functions) {
        let name = lowerer
            .symbols
            .resolve(function.name)
            .expect("declared function name");
        let signature = crate::FunctionSignature {
            receiver: None,
            parameters: function.parameters,
            variadic: None,
            result: function.result,
            auto_bounds: function.auto_bounds,
        };
        budget
            .metadata_function(name, &signature, functions.len())
            .map_err(|error| {
                vec![LoweringError {
                    message: error.message,
                    span: function.span,
                }]
            })?;
        functions.insert(name.to_owned(), signature);
        call_specs.insert(name.to_owned(), function.call_spec);
    }
    let struct_constructions = std::mem::take(&mut lowerer.struct_constructions_by_name);
    if lowerer.errors.is_empty() {
        Ok(crate::project::DeclarationMetadata {
            symbols: lowerer.symbols.manifest(),
            functions,
            call_specs,
            types,
            struct_constructions,
            origins,
        })
    } else {
        Err(lowerer.errors)
    }
}

pub(crate) fn collect_project_exports(
    program: &Program,
    manifest: &BuiltinManifest,
    interface: &mut crate::project::ProjectInterface,
    budget: &mut crate::project::Budget,
) -> Result<Vec<SymbolId>, Vec<LoweringError>> {
    let protocol_associated_types = super::prepare::collect_protocol_associated_types(program);
    let program = super::prepare::prepare_with_context(
        program,
        Some(manifest),
        Some(interface.types.as_ref()),
    )?;
    let arena = HirArena::new();
    let (manifest, symbols) =
        super::prepare::admit_native_symbols(&program, manifest, &interface.symbols);
    let mut lowerer = Lowerer::new(&arena, &program, Some(&manifest), Some(symbols));
    lowerer.protocol_associated_types = protocol_associated_types;
    lowerer.external_types = interface.types.clone();
    lowerer.external_nominal_origins = interface.nominal_origins.clone();
    lowerer.declare_types(&program);
    lowerer.declare_functions(&program);
    let mut exported_symbols = Vec::new();
    for declaration in &program.statements {
        if let Stmt::Global {
            name,
            mutable,
            type_annotation: Some(annotation),
            span,
            ..
        } = declaration
        {
            if let Some(ty) = lowerer.type_from_ast(annotation) {
                budget.global(name, &ty).map_err(|error| {
                    vec![LoweringError {
                        message: error.message,
                        span: *span,
                    }]
                })?;
                let declaration = Arc::new((ty, *mutable));
                if let Some(previous) = interface
                    .insert_global(Arc::from(name.as_str()), declaration.clone(), budget)
                    .map_err(|error| {
                        vec![LoweringError {
                            message: error.message,
                            span: *span,
                        }]
                    })?
                {
                    if previous != declaration {
                        lowerer.error(
                            format!("global `{name}` has conflicting project declarations"),
                            *span,
                        );
                    }
                }
            }
        }
    }
    let functions = std::mem::take(&mut lowerer.functions);
    for (index, function) in functions.into_iter().enumerate() {
        if !function.exported {
            continue;
        }
        let symbol = function.name;
        if interface.functions.contains_key(&symbol) {
            lowerer.errors.push(LoweringError {
                message: format!(
                    "duplicate exported function `{}`",
                    lowerer
                        .symbols
                        .resolve(symbol)
                        .expect("function is interned")
                ),
                span: function.span,
            });
            continue;
        }
        let receiver = lowerer.methods.values().any(|id| id.0 as usize == index);
        let signature = crate::FunctionSignature {
            receiver: None,
            parameters: function.parameters,
            variadic: None,
            result: function.result,
            auto_bounds: function.auto_bounds,
        };
        let parameter_bytes = function
            .type_parameters
            .len()
            .saturating_mul(std::mem::size_of::<SymbolId>())
            .saturating_add(2 * std::mem::size_of::<usize>())
            .saturating_add(type_map_bytes::<Arc<[SymbolId]>>(1).unwrap_or(usize::MAX));
        let set_entries = usize::from(receiver)
            + usize::from(function.statement_commit)
            + usize::from(function.must_use);
        let metadata_bytes = parameter_bytes.saturating_add(
            set_entries.saturating_mul(type_map_bytes::<()>(1).unwrap_or(usize::MAX)),
        );
        budget
            .signature(&signature)
            .and_then(|_| {
                budget.charge(
                    function
                        .type_parameters
                        .len()
                        .saturating_add(1)
                        .saturating_add(set_entries),
                    metadata_bytes,
                )
            })
            .map_err(|error| {
                vec![LoweringError {
                    message: error.message,
                    span: function.span,
                }]
            })?;
        if receiver {
            Arc::make_mut(&mut interface.receiver_functions).insert(symbol);
        }
        if function.must_use {
            Arc::make_mut(&mut interface.must_use_functions).insert(symbol);
        }
        if function.statement_commit {
            Arc::make_mut(&mut interface.statement_hooks).insert(symbol);
        }
        Arc::make_mut(&mut interface.type_parameters)
            .insert(symbol, Arc::from(function.type_parameters));
        Arc::make_mut(&mut interface.functions).insert(symbol, Arc::new(signature));
        Arc::make_mut(&mut interface.call_specs).insert(symbol, function.call_spec);
        exported_symbols.push(symbol);
    }
    for (name, spec) in std::mem::take(&mut lowerer.struct_constructions_by_name) {
        if program.statements.iter().any(|s| {
            matches!(s, Stmt::Struct { exported: true, name: n, .. } if n == &name)
        }) {
            Arc::make_mut(&mut interface.struct_constructions).insert(name, spec);
        }
    }
    interface.symbols = lowerer.symbols.manifest();
    if lowerer.errors.is_empty() {
        Ok(exported_symbols)
    } else {
        Err(lowerer.errors)
    }
}

pub(crate) fn lower_with_project_interface<'hir>(
    arena: &'hir HirArena,
    program: &Program,
    manifest: &BuiltinManifest,
    interface: &crate::project::ProjectInterface,
) -> Result<HirProgram<'hir>, Vec<LoweringError>> {
    let protocol_associated_types = super::prepare::collect_protocol_associated_types(program);
    let program = super::prepare::prepare_with_context(
        program,
        Some(manifest),
        Some(interface.types.as_ref()),
    )?;
    let (manifest, symbols) =
        super::prepare::admit_native_symbols(&program, manifest, &interface.symbols);
    let mut lowerer = Lowerer::new(arena, &program, Some(&manifest), Some(symbols));
    lowerer.protocol_associated_types = protocol_associated_types;
    lowerer.external_functions = interface.function_view();
    lowerer.external_call_specs = interface.call_spec_view();
    lowerer.external_receiver_functions = interface.receiver_functions.clone();
    lowerer.external_types = interface.types.clone();
    lowerer.external_nominal_origins = interface.nominal_origins.clone();
    lowerer.external_must_use = interface.must_use_functions.clone();
    lowerer.external_statement_hooks = interface.statement_hooks.clone();
    lowerer.external_globals = interface.global_view();
    lowerer.external_type_parameters = interface.type_parameters.clone();
    lowerer.require_text_ids = interface.require_text_ids;
    lowerer.lower(&program)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatementPosition<'a> {
    Discard,
    // A branch, annotated function or typed closure consumes its tail.
    Value(Option<&'a ScriptType>),
    // Inferred functions historically return ordinary expressions, but a
    // standalone conditional runs its branches as statements.
    InferredTail,
    // Untyped trailing closures return the value after statement hooks run.
    CommittedTail,
}

struct FunctionDeclaration {
    compiler_intrinsics: bool,
    must_use: bool,
    statement_commit: bool,
    has_self: bool,
    name: SymbolId,
    exported: bool,
    type_parameters: Vec<SymbolId>,
    auto_bounds: Vec<(SymbolId, String)>,
    witnesses: Vec<FunctionWitness>,
    parameters: Vec<ScriptType>,
    call_spec: Arc<crate::call_binding::FunctionCallSpec>,
    result: ScriptType,
    span: Span,
}

#[derive(Clone)]
struct FunctionWitness {
    parameter: SymbolId,
    protocol: String,
    method: SymbolId,
    signature: ScriptType,
}

struct Lowerer<'hir, 'manifest> {
    arena: &'hir HirArena,
    manifest: Option<&'manifest BuiltinManifest>,
    native_enum_schemas: BTreeMap<SymbolId, &'manifest ScriptType>,
    symbols: SymbolInterner,
    types: TypeTable,
    locals: Vec<HirLocal>,
    globals: Vec<HirGlobal>,
    functions: Vec<FunctionDeclaration>,
    external_functions: crate::project::FunctionView,
    external_call_specs: crate::project::CallSpecView,
    external_receiver_functions: Arc<BTreeSet<SymbolId>>,
    external_statics: Arc<std::sync::OnceLock<ExternalStatics>>,
    external_types: Arc<BTreeMap<String, Arc<Stmt>>>,
    external_nominal_origins: Arc<BTreeMap<String, String>>,
    source_origin: Option<String>,
    external_globals: crate::project::GlobalView,
    warnings: Option<Vec<CompileWarning>>,
    external_must_use: Arc<BTreeSet<SymbolId>>,
    external_statement_hooks: Arc<BTreeSet<SymbolId>>,
    external_type_parameters: Arc<BTreeMap<SymbolId, Arc<[SymbolId]>>>,
    lowered_functions: Vec<HirFunction<'hir>>,
    scopes: Vec<BTreeMap<SymbolId, HirLocalId>>,
    global_names: BTreeMap<SymbolId, HirGlobalId>,
    function_names: BTreeMap<SymbolId, HirFunctionId>,
    methods: BTreeMap<(TypeId, SymbolId), HirFunctionId>,
    protocol_methods: BTreeMap<(TypeId, SymbolId), Vec<HirFunctionId>>,
    external_methods: BTreeMap<(TypeId, SymbolId), SymbolId>,
    external_protocol_methods: BTreeMap<(TypeId, SymbolId), Vec<SymbolId>>,
    ambiguous_external_methods: BTreeSet<(TypeId, SymbolId)>,
    protocol_associated_types: BTreeMap<String, BTreeSet<String>>,
    witness_locals: Vec<(FunctionWitness, HirLocalId)>,
    /// Lexical stack of active compile-time context bindings (`@:context` params and `withContext`).
    context_scope: Vec<Vec<(ScriptType, HirLocalId)>>,
    current_auto_bounds: Vec<(SymbolId, String)>,
    direct_callee: bool,
    static_methods: BTreeMap<(TypeId, SymbolId), HirFunctionId>,
    aliases: BTreeMap<String, Arc<Stmt>>,
    enums: BTreeMap<String, Arc<Stmt>>,
    invalid_type_declarations: BTreeSet<String>,
    struct_constructions: BTreeMap<SymbolId, Arc<crate::call_binding::StructConstructionSpec>>,
    struct_constructions_by_name: BTreeMap<String, Arc<crate::call_binding::StructConstructionSpec>>,
    type_parameters: Vec<BTreeMap<String, ScriptType>>,
    type_expansions: Vec<(String, usize)>,
    type_indirection_depth: usize,
    current_function: Option<HirFunctionId>,
    return_context: Vec<Option<ScriptType>>,
    loop_depth: usize,
    implicit_receiver: Option<(HirLocalId, TypeId)>,
    refinements: Vec<BTreeMap<HirLocalId, ScriptType>>,
    closure_depth: usize,
    closure_mutated_locals: BTreeSet<HirLocalId>,
    entry_closure_mutated_names: BTreeSet<SymbolId>,
    function_closure_mutated_names: BTreeSet<SymbolId>,
    errors: Vec<LoweringError>,
    numeric_hints: BTreeSet<usize>,
    inferred_numeric: BTreeSet<HirLocalId>,
    /// Evidence for explicit casts only; this never changes an Any binding's
    /// public type or permits implicit calls/member access.
    immutable_any_types: BTreeMap<HirLocalId, ScriptType>,
    numeric_dependencies: BTreeMap<usize, BTreeSet<usize>>,
    float_requirements: BTreeSet<usize>,
    /// Solved before allocating the final HIR in the caller's arena.
    inferred_globals: BTreeMap<String, ScriptType>,
    inferred_functions: BTreeMap<String, ScriptType>,
    type_work: usize,
    type_depth: usize,
    lower_depth: usize,
    inference_entry: Option<usize>,
    entry_bindings: BTreeMap<SymbolId, Vec<(usize, HirLocalId)>>,
    entry_slots: BTreeMap<usize, HirLocalId>,
    /// Host policy: reject format string interpolation where translatable text is expected.
    /// not appear where translatable text is expected.
    require_text_ids: bool,
    /// Keyed by literal span: inference may lower one literal more than once.
    texts: BTreeMap<(usize, usize), TranslatableText>,
    /// Inline `#id[...]` specs keyed by literal span.
    text_specs: BTreeMap<(usize, usize), Option<hiraku_text::template::TextIdSpec>>,
    /// One literal text per explicit id: repeating an id is how one text (a speaker
    /// name, say) is shared; reusing it for different text is an error.
    text_ids: BTreeMap<String, String>,
}

impl<'hir, 'manifest> Lowerer<'hir, 'manifest> {
    fn new(
        arena: &'hir HirArena,
        program: &Program,
        manifest: Option<&'manifest BuiltinManifest>,
        symbols: Option<SymbolInterner>,
    ) -> Self {
        let symbols = symbols.unwrap_or_else(|| {
            SymbolInterner::from_manifest(normalize_program_symbols(
                program,
                manifest.map(BuiltinManifest::symbols),
            ))
            .expect("normalized HIR symbols are unique")
        });
        let mut native_enum_schemas = BTreeMap::new();
        if let Some(manifest) = manifest {
            manifest.visit_enum_schemas(|ty| {
                if let ScriptType::Enum { name, .. } = ty
                    && manifest
                        .symbols()
                        .resolve(*name)
                        .and_then(|name| manifest.native_enum(name))
                        == Some(*name)
                {
                    native_enum_schemas.entry(*name).or_insert(ty);
                }
            });
        }
        Self {
            arena,
            manifest,
            native_enum_schemas,
            symbols,
            types: TypeTable::default(),
            locals: Vec::new(),
            globals: Vec::new(),
            functions: Vec::new(),
            external_functions: Default::default(),
            external_call_specs: Default::default(),
            external_receiver_functions: Arc::default(),
            external_statics: Arc::default(),
            external_types: Arc::default(),
            external_nominal_origins: Arc::default(),
            source_origin: program
                .module
                .as_ref()
                .map(|module| module.name.clone())
                .or_else(|| {
                    manifest
                        .and_then(|manifest| manifest.caller_source())
                        .map(str::to_owned)
                }),
            external_globals: Default::default(),
            warnings: None,
            external_must_use: Arc::default(),
            external_statement_hooks: Arc::default(),
            external_type_parameters: Arc::default(),
            lowered_functions: Vec::new(),
            scopes: vec![BTreeMap::new()],
            global_names: BTreeMap::new(),
            function_names: BTreeMap::new(),
            methods: BTreeMap::new(),
            protocol_methods: BTreeMap::new(),
            external_methods: BTreeMap::new(),
            external_protocol_methods: BTreeMap::new(),
            ambiguous_external_methods: BTreeSet::new(),
            protocol_associated_types: BTreeMap::new(),
            witness_locals: Vec::new(),
            context_scope: Vec::new(),
            current_auto_bounds: Vec::new(),
            direct_callee: false,
            static_methods: BTreeMap::new(),
            aliases: BTreeMap::new(),
            enums: BTreeMap::new(),
            invalid_type_declarations: BTreeSet::new(),
            struct_constructions: BTreeMap::new(),
            struct_constructions_by_name: BTreeMap::new(),
            type_parameters: Vec::new(),
            type_expansions: Vec::new(),
            type_indirection_depth: 0,
            current_function: None,
            return_context: Vec::new(),
            loop_depth: 0,
            implicit_receiver: None,
            refinements: Vec::new(),
            closure_depth: 0,
            closure_mutated_locals: BTreeSet::new(),
            entry_closure_mutated_names: BTreeSet::new(),
            function_closure_mutated_names: BTreeSet::new(),
            errors: Vec::new(),
            numeric_hints: BTreeSet::new(),
            inferred_numeric: BTreeSet::new(),
            immutable_any_types: BTreeMap::new(),
            numeric_dependencies: BTreeMap::new(),
            float_requirements: BTreeSet::new(),
            inferred_globals: BTreeMap::new(),
            inferred_functions: BTreeMap::new(),
            type_work: 0,
            type_depth: 0,
            lower_depth: 0,
            inference_entry: None,
            entry_bindings: BTreeMap::new(),
            entry_slots: BTreeMap::new(),
            require_text_ids: false,
            texts: BTreeMap::new(),
            text_specs: BTreeMap::new(),
            text_ids: BTreeMap::new(),
        }
    }

    fn lower(mut self, source: &Program) -> Result<HirProgram<'hir>, Vec<LoweringError>> {
        self.solve_inference(source)?;
        self.warnings = Some(Vec::new());
        self.declare_types(source);
        self.declare_globals(source);
        self.declare_functions(source);
        self.declare_external_methods();
        self.check_duplicate_protocol_implementations();
        self.prepare_entry_closure_mutations(source);
        self.lower_functions(source);
        self.current_function = None;
        self.closure_depth = 0;
        self.closure_mutated_locals.clear();
        self.function_closure_mutated_names.clear();
        self.scopes.clear();
        self.scopes.push(BTreeMap::new());
        let mut entry = self.lower_statements(
            source.statements.iter().filter(|statement| {
                !matches!(
                    statement,
                    Stmt::Enum { .. }
                        | Stmt::TypeAlias { .. }
                        | Stmt::Struct { .. }
                        | Stmt::Function { .. }
                )
            }),
            Span::new(0, source_end(source) as u32),
            false,
            StatementPosition::Discard,
        );
        self.resolve_text_ids(&mut entry);
        if !self.errors.is_empty() {
            return Err(self.errors);
        }
        let locals = self.arena.alloc_slice_copy(&self.locals);
        let globals = self.arena.alloc_slice_copy(&self.globals);
        let functions = self.arena.alloc_slice_copy(&self.lowered_functions);
        // The external map contains exported declarations only. Its keys preserve
        // their nominal IDs without walking shared declaration payloads.
        let external_types = self.external_types.clone();
        let global_names = external_types
            .keys()
            .map(String::as_str)
            .chain(
                source
                    .statements
                    .iter()
                    .filter_map(|statement| match statement {
                        Stmt::Struct {
                            exported: true,
                            name,
                            ..
                        }
                        | Stmt::Enum {
                            exported: true,
                            name,
                            ..
                        }
                        | Stmt::TypeAlias {
                            exported: true,
                            name,
                            ..
                        } => Some(name.as_str()),
                        _ => None,
                    }),
            )
            .collect::<BTreeSet<_>>();
        let mut global_types = global_names
            .iter()
            .map(|name| self.nominal_symbol(name))
            .collect::<Vec<_>>();
        if let Some(manifest) = self.manifest {
            global_types.extend(manifest.foreign_nominals().keys().map(|id| {
                self.symbols.intern(
                    manifest
                        .symbols()
                        .resolve(*id)
                        .expect("admitted nominal symbol"),
                )
            }));
            global_types.extend(self.native_enum_schemas.keys().map(|id| {
                self.symbols
                    .intern(manifest.symbols().resolve(*id).expect("native enum symbol"))
            }));
        }
        let ephemeral = self.ephemeral_types();
        let commit_handlers = self
            .functions
            .iter()
            .enumerate()
            .filter_map(|(index, function)| {
                function
                    .statement_commit
                    .then_some(HirFunctionId(index as u32))
            })
            .collect();
        let finalized_symbols = self.symbols.manifest();
        let base_symbol_count = finalized_symbols.symbols().len();
        let mut nominal_types = Vec::new();
        for statement in &source.statements {
            let (name, type_parameters, span) = match statement {
                Stmt::Struct {
                    name,
                    type_parameters,
                    span,
                    ..
                }
                | Stmt::TypeAlias {
                    name,
                    type_parameters,
                    span,
                    ..
                } => (name, type_parameters, *span),
                Stmt::Enum {
                    name,
                    type_parameters,
                    span,
                    ..
                } if name != "Optional" => (name, type_parameters, *span),
                _ => continue,
            };
            let saved_errors = self.errors.len();
            let saved_work = self.type_work;
            let type_args: Vec<ScriptType> = type_parameters
                .iter()
                .map(|param| ScriptType::TypeParameter(self.symbol(param)))
                .collect();
            if let Some(ty) = self.instantiate_named_type(name, &type_args, span)
                && let ScriptType::Struct { name: resolved_name, .. }
                    | ScriptType::Enum { name: resolved_name, .. } = &ty
                && (!matches!(statement, Stmt::TypeAlias { .. })
                    || *resolved_name == self.nominal_symbol(name))
            {
                nominal_types.push(ty);
            }
            self.errors.truncate(saved_errors);
            self.type_work = saved_work;
        }
        let nominal_type_symbols = self
            .symbols
            .manifest()
            .symbols()
            .iter()
            .skip(base_symbol_count)
            .map(|name| name.to_string())
            .collect();
        let function_call_specs = self
            .functions
            .iter()
            .map(|decl| (decl.name, decl.call_spec.clone()))
            .collect();
        let struct_constructions = self.struct_constructions.clone();
        let external_callable_types = self
            .external_functions
            .keys()
            .copied()
            .map(|sym| (sym, self.external_function_type(sym)))
            .collect();
        let mut warnings = self.warnings.take().unwrap_or_default();
        warnings.sort_by_key(|warning| warning.span.map(|span| span.start));
        let program = HirProgram {
            warnings,
            global_types,
            symbols: finalized_symbols,
            types: self.types,
            locals,
            globals,
            functions,
            entry,
            texts: std::mem::take(&mut self.texts).into_values().collect(),
            nominal_types,
            nominal_type_symbols,
            function_call_specs,
            struct_constructions,
            external_callable_types,
        };
        let errors = lifecycle::validate(
            &program,
            &ephemeral,
            &commit_handlers,
            self.manifest,
            &self.external_functions,
            &self.external_statement_hooks,
        );
        if errors.is_empty() {
            Ok(program)
        } else {
            Err(errors)
        }
    }

    fn symbol(&mut self, name: &str) -> SymbolId {
        self.symbols.intern(name)
    }

    fn nominal_symbol(&mut self, name: &str) -> SymbolId {
        let origin = self
            .external_nominal_origins
            .get(name)
            .or(self.source_origin.as_ref());
        if let Some(origin) = origin
            && let Some(manifest) = self.manifest
        {
            let portable = format!("{}:{origin}{name}", origin.len());
            if manifest.foreign_origins().contains_key(&portable) {
                return self.symbol(&portable);
            }
        }
        self.symbol(name)
    }

    fn declare_types(&mut self, program: &Program) {
        // Native names are few and indexed; do not scan all external declarations
        // merely to retain conflict errors for unused imports.
        if let Some(manifest) = self.manifest {
            for symbol in self.native_enum_schemas.keys() {
                let name = manifest
                    .symbols()
                    .resolve(*symbol)
                    .expect("native enum name");
                if let Some(declaration) = self.external_types.get(name) {
                    self.errors.push(LoweringError {
                        message: format!("type `{name}` conflicts with a native enum; use a distinct name"),
                        span: crate::cst::statement_span(declaration),
                    });
                }
            }
        }
        for statement in &program.statements {
            match statement {
                Stmt::Struct { attributes, .. } => {
                    crate::attributes::validate_attribute_list(
                        attributes,
                        crate::AttributeTarget::Struct,
                        None,
                        &mut self.errors,
                    );
                }
                Stmt::Enum {
                    attributes,
                    variants,
                    ..
                } => {
                    crate::attributes::validate_attribute_list(
                        attributes,
                        crate::AttributeTarget::Enum,
                        None,
                        &mut self.errors,
                    );
                    for variant in variants {
                        crate::attributes::validate_attribute_list(
                            &variant.attributes,
                            crate::AttributeTarget::EnumVariant,
                            None,
                            &mut self.errors,
                        );
                    }
                }
                _ => {}
            }
            let (name, exported, span) = match statement {
                Stmt::Enum {
                    name,
                    exported,
                    span,
                    ..
                }
                | Stmt::Struct {
                    name,
                    exported,
                    span,
                    ..
                }
                | Stmt::TypeAlias {
                    name,
                    exported,
                    span,
                    ..
                } => (name, *exported, *span),
                _ => continue,
            };
            if self.reject_native_enum_declaration(name, span) {
                continue;
            }
            if !exported && self.external_types.contains_key(name) {
                self.error(
                    format!(
                        "private type `{name}` conflicts with an exported type; use a distinct name"
                    ),
                    span,
                );
            }
            if self.aliases.contains_key(name) || self.enums.contains_key(name) {
                self.error(format!("type `{name}` is defined more than once"), span);
                continue;
            }
            let declarations = if matches!(statement, Stmt::Enum { .. }) {
                &mut self.enums
            } else {
                &mut self.aliases
            };
            declarations.insert(name.clone(), Arc::new(statement.clone()));
        }

        // Eagerly validate every local struct and type alias for illegal direct
        // value cycles so unused recursive declarations fail at declaration time.
        let mut validated = BTreeSet::new();
        for statement in &program.statements {
            let (name, type_parameters, ty) = match statement {
                Stmt::Struct {
                    name,
                    type_parameters,
                    ty,
                    ..
                }
                | Stmt::TypeAlias {
                    name,
                    type_parameters,
                    ty,
                    ..
                } => (name, type_parameters, ty),
                _ => continue,
            };
            if !self.aliases.contains_key(name) || !validated.insert(name.as_str()) {
                continue;
            }
            self.type_expansions
                .push((name.clone(), self.type_indirection_depth));
            self.push_type_parameters(type_parameters);
            let mut work = self.type_work;
            let admission = type_admission::admit(self, ty, &mut work);
            self.type_work = work;
            self.type_parameters.pop();
            self.type_expansions.pop();
            if let Err(error) = admission {
                self.errors.push(error);
                self.invalid_type_declarations.insert(name.clone());
            }
        }

        // Second pass: validate nominal struct field attributes/defaults and build
        // sidecar StructConstructionSpec tables for both external and local structs.
        let external_structs: Vec<Arc<Stmt>> = self
            .external_types
            .values()
            .filter(|stmt| matches!(stmt.as_ref(), Stmt::Struct { .. }))
            .cloned()
            .collect();
        for ext_stmt in &external_structs {
            self.collect_struct_construction_spec(ext_stmt, false);
        }
        for statement in &program.statements {
            if matches!(statement, Stmt::Struct { .. }) {
                self.collect_struct_construction_spec(statement, true);
            }
        }
    }

    fn collect_struct_construction_spec(&mut self, statement: &Stmt, validate_local: bool) {
        let Stmt::Struct {
            name,
            type_parameters,
            ty,
            ..
        } = statement
        else {
            return;
        };
        if validate_local && self.invalid_type_declarations.contains(name) {
            return;
        }
        let TypeExprKind::Record(fields) = &ty.kind else {
            return;
        };
        let saved_errors = self.errors.len();
        self.push_type_parameters(type_parameters);
        let mut field_specs = Vec::with_capacity(fields.len());
        let mut seen_fields = BTreeSet::new();
        for field in fields {
            if validate_local && !seen_fields.insert(field.name.as_str()) {
                self.error(
                    format!("duplicate field `{}` in struct `{name}`", field.name),
                    field.span,
                );
            }
            let needs_field_type =
                (validate_local && !field.attributes.is_empty()) || field.default.is_some();
            if !needs_field_type {
                field_specs.push(crate::call_binding::FieldConstructionSpec {
                    name: field.name.clone(),
                    default: None,
                });
                continue;
            }
            let err_start = self.errors.len();
            let saved_work = self.type_work;
            let field_ty = match self.type_from_ast(&field.ty) {
                Some(ty) => ty,
                None => {
                    let self_rec_msg =
                        format!("recursive type alias `{name}` requires an indirection type");
                    if self.errors.len() > err_start
                        && self.errors[err_start..]
                            .iter()
                            .all(|e| e.message == self_rec_msg)
                    {
                        self.errors.truncate(err_start);
                        self.type_work = saved_work;
                        if matches!(field.ty.kind, TypeExprKind::Nullable(_))
                            || matches!(
                                &field.ty.kind,
                                TypeExprKind::Applied { name: app, .. } if app == "Optional"
                            )
                        {
                            ScriptType::Optional(Box::new(ScriptType::Any))
                        } else {
                            ScriptType::Any
                        }
                    } else {
                        ScriptType::Any
                    }
                }
            };
            if validate_local && !field.attributes.is_empty() {
                let category = crate::attributes::classify_script_type_for_attribute(&field_ty);
                let desc = format!("{field_ty:?}");
                crate::attributes::validate_attribute_list(
                    &field.attributes,
                    crate::AttributeTarget::Field,
                    Some((category, desc.as_str())),
                    &mut self.errors,
                );
            }
            let default = field.default.as_ref().and_then(|default_expr| {
                self.eval_and_check_const_default(default_expr, &field_ty, validate_local)
            });
            field_specs.push(crate::call_binding::FieldConstructionSpec {
                name: field.name.clone(),
                default,
            });
        }
        self.type_parameters.pop();
        if !validate_local {
            self.errors.truncate(saved_errors);
        }
        let origin = self
            .external_nominal_origins
            .get(name)
            .or(self.source_origin.as_ref())
            .cloned();
        let spec = Arc::new(crate::call_binding::StructConstructionSpec {
            module: origin,
            name: name.clone(),
            fields: field_specs,
        });
        let nominal_sym = self.nominal_symbol(name);
        let direct_sym = self.symbol(name);
        self.struct_constructions.insert(nominal_sym, spec.clone());
        self.struct_constructions.insert(direct_sym, spec.clone());
        if validate_local {
            self.struct_constructions_by_name
                .insert(name.clone(), spec);
        }
    }

    fn type_declaration(&self, name: &str) -> Option<&Arc<Stmt>> {
        self.aliases
            .get(name)
            .or_else(|| self.enums.get(name))
            .or_else(|| self.external_types.get(name))
    }

    fn enum_declaration(&self, name: &str) -> Option<&Arc<Stmt>> {
        self.type_declaration(name)
            .filter(|declaration| matches!(declaration.as_ref(), Stmt::Enum { .. }))
    }

    fn alias_declaration(&self, name: &str) -> Option<&Arc<Stmt>> {
        self.type_declaration(name).filter(|declaration| {
            matches!(
                declaration.as_ref(),
                Stmt::Struct { .. } | Stmt::TypeAlias { .. }
            )
        })
    }

    fn reject_native_enum_declaration(&mut self, name: &str, span: Span) -> bool {
        let unqualified = name.rsplit('.').next().unwrap_or(name);
        if self.manifest.is_some_and(|manifest| {
            manifest.native_enum(name).is_some() || manifest.native_enum(unqualified).is_some()
        }) {
            self.error(format!("type `{name}` conflicts with a native enum; use a distinct name"), span);
            true
        } else {
            false
        }
    }

    fn declare_globals(&mut self, program: &Program) {
        if let Some(manifest) = self.manifest {
            let globals = manifest.globals().clone();
            for (name, ty) in globals {
                self.push_global(&name, ty, true, true, None);
            }
        }
        for statement in &program.statements {
            let Stmt::Global {
                mutable,
                name,
                type_annotation,
                span,
                ..
            } = statement
            else {
                continue;
            };
            let symbol = self.symbol(name);
            if self.global_names.contains_key(&symbol) {
                self.error(format!("global `{name}` is defined more than once"), *span);
                continue;
            }
            let ty = type_annotation
                .as_ref()
                .and_then(|ty| self.type_from_ast(ty))
                .or_else(|| self.inferred_globals.get(name).cloned())
                .unwrap_or(ScriptType::Any);
            self.push_global(name, ty, *mutable, false, Some(*span));
        }
        let external_globals = self.external_globals.clone();
        for (name, declaration) in external_globals.iter() {
            let (ty, mutable) = declaration.as_ref();
            let symbol = self.symbol(name);
            if !self.global_names.contains_key(&symbol) {
                self.push_global(name, ty.clone(), *mutable, false, None);
            }
        }
    }

    fn push_global(
        &mut self,
        name: &str,
        ty: ScriptType,
        mutable: bool,
        embedding_owned: bool,
        span: Option<Span>,
    ) {
        let name = self.symbol(name);
        let ty = self.types.intern(ty);
        let id = HirGlobalId(self.globals.len() as u32);
        self.globals.push(HirGlobal {
            name,
            ty,
            mutable,
            embedding_owned,
            span,
        });
        self.global_names.insert(name, id);
    }

    fn declare_functions(&mut self, program: &Program) {
        for statement in &program.statements {
            let Stmt::Function {
                exported,
                compiler_intrinsics,
                attributes,
                name,
                type_parameters,
                auto_bounds,
                witnesses,
                context_parameters,
                parameters,
                return_type,
                span,
                ..
            } = statement
            else {
                continue;
            };
            let symbol = self.symbol(name);
            if self.function_names.contains_key(&symbol) {
                self.error(
                    format!("function `{name}` is defined more than once"),
                    *span,
                );
                continue;
            }
            let id = HirFunctionId(self.functions.len() as u32);
            let is_method = name.contains("::");
            let has_self = is_method
                && parameters
                    .first()
                    .is_some_and(|parameter| parameter.name == "self");
            crate::attributes::validate_attribute_list(
                attributes,
                if is_method {
                    crate::AttributeTarget::Method
                } else {
                    crate::AttributeTarget::Function
                },
                None,
                &mut self.errors,
            );
            self.push_type_parameters(type_parameters);
            if !context_parameters.is_empty() {
                if name.contains("::protocol#")
                    || attributes.iter().any(|a| a.name == "statementCommit")
                {
                    self.error(
                        "@:context is not supported on protocol implementations or @:statementCommit hooks",
                        *span,
                    );
                }
                if context_parameters.len() > u8::MAX as usize {
                    self.error("too many `@:context` parameters (maximum 255)", *span);
                }
            }
            let checked_context_parameters: &[crate::FunctionParameter] =
                if context_parameters.len() > u8::MAX as usize {
                    &[]
                } else {
                    context_parameters
                };
            let context_types: Vec<ScriptType> = checked_context_parameters
                .iter()
                .map(|parameter| match parameter.ty.as_ref() {
                    Some(ty) => self.type_from_ast(ty).unwrap_or(ScriptType::Any),
                    None => {
                        self.error(
                            format!(
                                "context parameter `{}` requires an explicit type annotation",
                                parameter.name
                            ),
                            parameter.span,
                        );
                        ScriptType::Any
                    }
                })
                .collect();
            for j in 1..context_types.len() {
                if (0..j).any(|i| {
                    context_types[i] == context_types[j]
                        || (context_types[i] != ScriptType::Any
                            && context_types[j] != ScriptType::Any
                            && context_types[i].accepts(&context_types[j])
                            && context_types[j].accepts(&context_types[i]))
                }) {
                    self.error(
                        format!(
                            "duplicate context parameter type `{}` in `@:context(...)`",
                            format_type_for_diagnostic(self, &context_types[j])
                        ),
                        checked_context_parameters[j].span,
                    );
                }
            }
            let mut raw_parameter_resolved = Vec::with_capacity(parameters.len());
            let raw_parameter_types: Vec<ScriptType> = parameters
                .iter()
                .map(|parameter| match parameter.ty.as_ref() {
                    Some(ty) => match self.type_from_ast(ty) {
                        Some(resolved) => {
                            raw_parameter_resolved.push(true);
                            resolved
                        }
                        None => {
                            raw_parameter_resolved.push(false);
                            ScriptType::Any
                        }
                    },
                    None => {
                        self.error(
                            format!(
                                "function parameter `{}` requires an explicit type annotation",
                                parameter.name
                            ),
                            parameter.span,
                        );
                        raw_parameter_resolved.push(false);
                        ScriptType::Any
                    }
                })
                .collect();
            // Real ABI parameter list: `[self?, ctx0, ctx1, ..., normal0, normal1, ...]`.
            let mut parameter_types =
                Vec::with_capacity(raw_parameter_types.len() + context_types.len());
            if has_self {
                if let Some(self_ty) = raw_parameter_types.first() {
                    parameter_types.push(self_ty.clone());
                }
                parameter_types.extend(context_types.iter().cloned());
                parameter_types.extend(raw_parameter_types.iter().skip(1).cloned());
            } else {
                parameter_types.extend(context_types.iter().cloned());
                parameter_types.extend(raw_parameter_types.iter().cloned());
            }
            let mut param_specs = Vec::new();
            let mut seen_param_names = BTreeSet::new();
            for ctx_param in context_parameters {
                if !seen_param_names.insert(ctx_param.name.as_str()) {
                    self.error(
                        format!("duplicate parameter name `{}`", ctx_param.name),
                        ctx_param.span,
                    );
                }
                param_specs.push(crate::call_binding::FunctionParamSpec {
                    name: ctx_param.name.clone(),
                    default: None,
                });
            }
            let mut saw_default = false;
            for (param_idx, (parameter, param_ty)) in
                parameters.iter().zip(raw_parameter_types.iter()).enumerate()
            {
                if !seen_param_names.insert(parameter.name.as_str()) {
                    self.error(
                        format!("duplicate parameter name `{}`", parameter.name),
                        parameter.span,
                    );
                }
                if !parameter.attributes.is_empty() {
                    let category = crate::attributes::classify_script_type_for_attribute(param_ty);
                    let desc = format!("{param_ty:?}");
                    crate::attributes::validate_attribute_list(
                        &parameter.attributes,
                        crate::AttributeTarget::Parameter,
                        Some((category, desc.as_str())),
                        &mut self.errors,
                    );
                }
                if (param_idx == 0 && has_self) || parameter.name == "self" {
                    if let Some(def) = &parameter.default {
                        self.error(
                            "`self` parameter cannot declare a default value",
                            def.span,
                        );
                    }
                    continue;
                }
                let default = if let Some(def_expr) = &parameter.default {
                    saw_default = true;
                    self.eval_and_check_const_default(def_expr, param_ty, true)
                } else {
                    if saw_default {
                        let is_trailing_callable = param_idx + 1 == parameters.len()
                            && Self::type_can_accept_callable(param_ty);
                        if !is_trailing_callable {
                            self.error(
                                format!(
                                    "non-default parameter `{}` cannot follow a parameter with a default value (except for a single trailing callable parameter)",
                                    parameter.name
                                ),
                                parameter.span,
                            );
                        }
                    }
                    None
                };
                param_specs.push(crate::call_binding::FunctionParamSpec {
                    name: parameter.name.clone(),
                    default,
                });
            }
            let call_spec = Arc::new(crate::call_binding::FunctionCallSpec {
                parameters: param_specs,
                context_count: context_parameters.len().min(u8::MAX as usize) as u8,
            });
            if let Some((owner_name, method)) = name.split_once("::") {
                let owner_name = owner_name
                    .split_once(".__extend#")
                    .map_or(owner_name, |(_, owner)| owner);
                let owner = TypeExpr {
                    kind: TypeExprKind::Named(owner_name.into()),
                    span: *span,
                };
                if let Some(owner) = self.type_from_ast(&owner) {
                    let owner = self.types.intern(owner);
                    let method = self.symbol(method);
                    if self.methods.contains_key(&(owner, method))
                        || self.static_methods.contains_key(&(owner, method))
                    {
                        self.error("method is already implemented for this type", *span);
                    }
                    if parameters
                        .first()
                        .is_some_and(|parameter| parameter.name == "self")
                    {
                        self.methods.insert((owner, method), id);
                        if let Some((base_proto, raw_member)) = self
                            .symbols
                            .resolve(method)
                            .and_then(Self::protocol_base_and_method)
                            .map(|(b, m)| (b.to_owned(), m.to_owned()))
                        {
                            if base_proto == "Callable"
                                && raw_member == "call"
                                && raw_parameter_resolved.get(1).copied().unwrap_or(false)
                                && let Some(arg_ty) = raw_parameter_types.get(1)
                                && !matches!(arg_ty, ScriptType::Unit | ScriptType::TupleOf(_))
                            {
                                let arg_desc = format_type_for_diagnostic(self, arg_ty);
                                self.error(
                                    format!(
                                        "`Callable` argument type must be `()` or a tuple type (e.g. `Callable<({arg_desc},)>`), got `{arg_desc}`"
                                    ),
                                    *span,
                                );
                            }
                            let member_sym = self.symbol(&raw_member);
                            let dup_local = self
                                .protocol_methods
                                .get(&(owner, member_sym))
                                .is_some_and(|existing| {
                                    existing.iter().any(|&other_id| {
                                        self.symbols
                                            .resolve(self.functions[other_id.0 as usize].name)
                                            .and_then(Self::protocol_base_and_method)
                                            .is_some_and(|(b, _)| b == base_proto)
                                            && self.functions[other_id.0 as usize].parameters
                                                == parameter_types
                                    })
                                });
                            let dup_external = self
                                .external_protocol_methods
                                .get(&(owner, member_sym))
                                .is_some_and(|existing| {
                                    existing.iter().any(|&other_sym| {
                                        self.symbols
                                            .resolve(other_sym)
                                            .and_then(Self::protocol_base_and_method)
                                            .is_some_and(|(b, _)| b == base_proto)
                                            && self
                                                .external_functions
                                                .get(&other_sym)
                                                .is_some_and(|sig| sig.parameters == parameter_types)
                                    })
                                });
                            if dup_local || dup_external {
                                self.error(
                                    format!(
                                        "duplicate protocol implementation `{base_proto}.{raw_member}` for this type with equivalent signature"
                                    ),
                                    *span,
                                );
                            } else {
                                self.protocol_methods
                                    .entry((owner, member_sym))
                                    .or_default()
                                    .push(id);
                            }
                        }
                    } else {
                        self.static_methods.insert((owner, method), id);
                    }
                } else {
                    self.error("extend refers to an unknown type", *span);
                }
            }
            let statement_commit = attributes
                .iter()
                .any(|attribute| attribute.name == "statementCommit");
            let synthetic_const_getter = return_type.is_none() && name.contains("::get#");
            let result = match return_type {
                Some(ty) => self.type_from_ast(ty).unwrap_or(ScriptType::Any),
                None if synthetic_const_getter => self
                    .inferred_functions
                    .get(name)
                    .cloned()
                    .unwrap_or(ScriptType::Any),
                None => ScriptType::Unit,
            };
            let mut seen_witness_sigs: Vec<(SymbolId, String, SymbolId, Vec<ScriptType>)> =
                Vec::new();
            let witnesses = witnesses
                .iter()
                .map(|witness| {
                    let parameter = self.symbol(&witness.parameter);
                    let method = self.symbol(&witness.method);
                    let mut witness_param_resolved = Vec::with_capacity(witness.parameters.len());
                    let parameters: Vec<ScriptType> = witness
                        .parameters
                        .iter()
                        .map(|ty| match self.type_from_ast(ty) {
                            Some(resolved) => {
                                witness_param_resolved.push(true);
                                resolved
                            }
                            None => {
                                witness_param_resolved.push(false);
                                ScriptType::Any
                            }
                        })
                        .collect();
                    if witness.protocol == "Callable"
                        && witness.method == "call"
                        && witness_param_resolved.get(1).copied().unwrap_or(false)
                        && let Some(arg_ty) = parameters.get(1)
                        && !matches!(
                            arg_ty,
                            ScriptType::Unit | ScriptType::TupleOf(_) | ScriptType::TypeParameter(_)
                        )
                    {
                        let arg_desc = format_type_for_diagnostic(self, arg_ty);
                        self.error(
                            format!(
                                "`Callable` argument type must be `()` or a tuple type (e.g. `Callable<({arg_desc},)>`), got `{arg_desc}`"
                            ),
                            *span,
                        );
                    }
                    if seen_witness_sigs.iter().any(|(p, proto, m, ps)| {
                        *p == parameter
                            && *proto == witness.protocol
                            && *m == method
                            && *ps == parameters
                    }) {
                        self.error(
                            format!(
                                "duplicate protocol bound `{}` on `{}` with equivalent signature",
                                witness.protocol, witness.parameter
                            ),
                            *span,
                        );
                    } else {
                        seen_witness_sigs.push((
                            parameter,
                            witness.protocol.clone(),
                            method,
                            parameters.clone(),
                        ));
                    }
                    let result = self
                        .type_from_ast(&witness.result)
                        .unwrap_or(ScriptType::Any);
                    FunctionWitness {
                        parameter,
                        protocol: witness.protocol.clone(),
                        method,
                        signature: ScriptType::Callable {
                            contexts: Vec::new(),
                            receiver: None,
                            parameters,
                            result: Box::new(result),
                        },
                    }
                })
                .collect::<Vec<_>>();
            if *exported && !witnesses.is_empty() {
                self.error("exported protocol-constrained functions require cross-module witness interfaces, which are not supported yet", *span);
            }
            self.type_parameters.pop();
            let generic_parameters = type_parameters
                .iter()
                .map(|name| self.symbol(name))
                .collect();
            if statement_commit
                && (parameter_types.len() != 1
                    || !type_parameters.is_empty()
                    || result == ScriptType::Any
                    || result.has_type_parameters()
                    || parameter_types
                        .first()
                        .is_some_and(|ty| ty == &ScriptType::Any || ty.has_type_parameters()))
            {
                self.error(
                    "@:statementCommit requires one concrete typed parameter and a concrete result",
                    *span,
                );
            }
            if statement_commit
                && self.functions.iter().any(|function| {
                    function.statement_commit && function.parameters == parameter_types
                })
            {
                self.error(
                    "a statement type can have only one @:statementCommit handler",
                    *span,
                );
            }
            let auto_bounds = auto_bounds
                .iter()
                .map(|bound| (self.symbol(&bound.parameter), bound.protocol.clone()))
                .collect::<Vec<_>>();
            self.functions.push(FunctionDeclaration {
                compiler_intrinsics: *compiler_intrinsics,
                must_use: attributes.iter().any(|attribute| attribute.name == "mustUse"),
                statement_commit,
                has_self,
                name: symbol,
                exported: *exported,
                type_parameters: generic_parameters,
                auto_bounds,
                witnesses,
                parameters: parameter_types,
                call_spec,
                result,
                span: *span,
            });
            self.function_names.insert(symbol, id);
        }
    }

    fn check_duplicate_protocol_implementations(&mut self) {
        // Check local vs external protocol conformances (after external methods are populated).
        let local_entries: Vec<((TypeId, SymbolId), Vec<HirFunctionId>)> = self
            .protocol_methods
            .iter()
            .map(|(k, v)| (*k, v.clone()))
            .collect();
        for ((owner, member_sym), local_ids) in local_entries {
            let Some(ext_syms) = self.external_protocol_methods.get(&(owner, member_sym)).cloned()
            else {
                continue;
            };
            let raw_member = self
                .symbols
                .resolve(member_sym)
                .unwrap_or("<unknown>")
                .to_owned();
            for local_id in local_ids {
                let local_fn = &self.functions[local_id.0 as usize];
                let Some((base_proto, _)) = self
                    .symbols
                    .resolve(local_fn.name)
                    .and_then(Self::protocol_base_and_method)
                    .map(|(b, m)| (b.to_owned(), m.to_owned()))
                else {
                    continue;
                };
                let local_params = local_fn.parameters.clone();
                let local_span = local_fn.span;
                let dup_ext = ext_syms.iter().any(|&other_sym| {
                    self.symbols
                        .resolve(other_sym)
                        .and_then(Self::protocol_base_and_method)
                        .is_some_and(|(b, _)| b == base_proto)
                        && self
                            .external_functions
                            .get(&other_sym)
                            .is_some_and(|sig| sig.parameters == local_params)
                });
                if dup_ext {
                    self.error(
                        format!(
                            "duplicate protocol implementation `{base_proto}.{raw_member}` for this type with equivalent signature"
                        ),
                        local_span,
                    );
                }
            }
        }
        // Check external vs external duplicate protocol conformances from different imported modules.
        let ext_entries: Vec<((TypeId, SymbolId), Vec<SymbolId>)> = self
            .external_protocol_methods
            .iter()
            .map(|(k, v)| (*k, v.clone()))
            .collect();
        for ((_, member_sym), ext_syms) in ext_entries {
            if ext_syms.len() < 2 {
                continue;
            }
            let raw_member = self
                .symbols
                .resolve(member_sym)
                .unwrap_or("<unknown>")
                .to_owned();
            let mut reported = BTreeSet::new();
            for i in 0..ext_syms.len() {
                let Some((base_i, _)) = self
                    .symbols
                    .resolve(ext_syms[i])
                    .and_then(Self::protocol_base_and_method)
                    .map(|(b, m)| (b.to_owned(), m.to_owned()))
                else {
                    continue;
                };
                let Some(params_i) = self
                    .external_functions
                    .get(&ext_syms[i])
                    .map(|sig| sig.parameters.clone())
                else {
                    continue;
                };
                for &other_sym in &ext_syms[i + 1..] {
                    let same_proto = self
                        .symbols
                        .resolve(other_sym)
                        .and_then(Self::protocol_base_and_method)
                        .is_some_and(|(b, _)| b == base_i);
                    let same_params = self
                        .external_functions
                        .get(&other_sym)
                        .is_some_and(|sig| sig.parameters == params_i);
                    if same_proto && same_params && reported.insert(base_i.clone()) {
                        self.error(
                            format!(
                                "duplicate imported protocol implementation `{base_i}.{raw_member}` for this type with equivalent signature"
                            ),
                            Span::new(0, 0),
                        );
                    }
                }
            }
        }
    }

    fn lower_functions(&mut self, program: &Program) {
        for statement in &program.statements {
            self.lower_function(statement);
        }
    }

    fn lower_function(&mut self, statement: &Stmt) {
        let Stmt::Function {
            attributes,
            name,
            type_parameters,
            context_parameters,
            parameters,
            return_type,
            body,
            ..
        } = statement
        else {
            return;
        };
        let symbol = self.symbol(name);
        let Some(function_id) = self.function_names.get(&symbol).copied() else {
            return;
        };
        self.current_function = Some(function_id);
        self.scopes.clear();
        self.witness_locals.clear();
        self.context_scope.clear();
        self.closure_depth = 0;
        self.closure_mutated_locals.clear();
        self.function_closure_mutated_names.clear();
        self.prepare_function_closure_mutations(&body.statements);
        self.current_auto_bounds = self.functions[function_id.0 as usize].auto_bounds.clone();
        self.scopes.push(BTreeMap::new());
        self.push_type_parameters(type_parameters);
        let has_self = self.functions[function_id.0 as usize].has_self;
        let mut lowered_parameters = Vec::new();
        let mut ctx_frame = Vec::new();
        if has_self
            && let Some(self_param) = parameters.first()
        {
            let ty = self_param
                .ty
                .as_ref()
                .and_then(|ty| self.type_from_ast(ty))
                .unwrap_or(ScriptType::Any);
            lowered_parameters.push(self.declare_local(
                &self_param.name,
                ty,
                false,
                self_param.span,
            ));
        }
        for ctx_param in context_parameters {
            let ty = ctx_param
                .ty
                .as_ref()
                .and_then(|ty| self.type_from_ast(ty))
                .unwrap_or(ScriptType::Any);
            let local = self.declare_local(&ctx_param.name, ty.clone(), false, ctx_param.span);
            lowered_parameters.push(local);
            ctx_frame.push((ty, local));
        }
        if !ctx_frame.is_empty() {
            self.context_scope.push(ctx_frame);
        }
        for parameter in parameters.iter().skip(usize::from(has_self)) {
            let ty = parameter
                .ty
                .as_ref()
                .and_then(|ty| self.type_from_ast(ty))
                .unwrap_or(ScriptType::Any);
            lowered_parameters.push(self.declare_local(&parameter.name, ty, false, parameter.span));
        }
        for (index, witness) in self.functions[function_id.0 as usize]
            .witnesses
            .clone()
            .into_iter()
            .enumerate()
        {
            let local = self.declare_local(
                &format!("#witness{index}"),
                witness.signature.clone(),
                false,
                body.span,
            );
            lowered_parameters.push(local);
            self.witness_locals.push((witness, local));
        }
        let expected_result = self.functions[function_id.0 as usize].result.clone();
        let synthetic_const_getter = return_type.is_none() && name.contains("::get#");
        self.return_context
            .push((!synthetic_const_getter).then(|| expected_result.clone()));
        let saved_loop_depth = std::mem::replace(&mut self.loop_depth, 0);
        let saved_implicit_receiver = self.implicit_receiver.take();
        let tail = if synthetic_const_getter {
            StatementPosition::InferredTail
        } else if !matches!(expected_result, ScriptType::Unit | ScriptType::Never) {
            StatementPosition::Value(Some(&expected_result))
        } else {
            StatementPosition::Discard
        };
        let body = self.lower_statements(body.statements.iter(), body.span, false, tail);
        self.context_scope.clear();
        self.implicit_receiver = saved_implicit_receiver;
        self.loop_depth = saved_loop_depth;
        self.return_context.pop();
        if synthetic_const_getter {
            self.functions[function_id.0 as usize].result =
                self.checked_callable_result(body, None);
        } else if !matches!(expected_result, ScriptType::Unit | ScriptType::Never) {
            let inferred_result = self.checked_callable_result(body, Some(&expected_result));
            self.check_assignment(&expected_result, &inferred_result, body.span);
        }
        if self.functions[function_id.0 as usize].result == ScriptType::Never
            && !body.flow(&self.types).diverges()
        {
            self.error("a function declared `Never` must not return; terminate every path with a Never call or an infinite loop", body.span);
        }
        if self.inference_entry.is_none() {
            let declaration = &self.functions[function_id.0 as usize];
            let parameters = self.arena.alloc_slice_copy(&lowered_parameters);
            let result = self.types.intern(declaration.result.clone());
            let auto_bounds = self.arena.alloc_slice_copy(
                &declaration
                    .auto_bounds
                    .iter()
                    .map(|(param, proto)| (*param, self.arena.alloc_str(proto)))
                    .collect::<Vec<_>>(),
            );
            self.lowered_functions.push(HirFunction {
                inline: attributes
                    .iter()
                    .any(|attribute| attribute.name == "inline"),
                track_caller: attributes
                    .iter()
                    .any(|attribute| attribute.name == "trackCaller"),
                name: declaration.name,
                exported: declaration.exported,
                context_count: declaration.call_spec.context_count,
                auto_bounds,
                parameters,
                result,
                body,
                span: declaration.span,
            });
        }
        self.type_parameters.pop();
        self.witness_locals.clear();
        self.current_auto_bounds.clear();
        self.function_closure_mutated_names.clear();
    }

    fn check_discarded_value(&mut self, value: &HirExpr<'_>, span: Span) {
        // Provisional inference can lower a statement several times.
        if self.warnings.is_none() {
            return;
        }
        let ty = self.expression_type(value);
        if matches!(ty, ScriptType::Unit | ScriptType::Never) {
            return;
        }
        let function = match value.kind {
            HirExprKind::Call {
                function: ResolvedFunction::User(id),
                ..
            } => {
                let declaration = &self.functions[id.0 as usize];
                declaration.must_use.then_some(declaration.name)
            }
            HirExprKind::Call {
                function: ResolvedFunction::External(name),
                ..
            } if self.external_must_use.contains(&name) => Some(name),
            _ => None,
        };
        let message = if let Some(name) = function {
            format!(
                "unused result of @:mustUse function `{}`",
                self.symbols.resolve(name).unwrap()
            )
        } else if let ScriptType::Struct { name, .. } = ty
            && let Some(name) = self.symbols.resolve(*name)
            && let Some(Stmt::Struct { attributes, .. }) =
                self.type_declaration(name).map(Arc::as_ref)
            && attributes
                .iter()
                .any(|attribute| attribute.name == "mustUse")
        {
            format!("unused value of @:mustUse struct `{name}`")
        } else {
            return;
        };
        self.warnings.as_mut().unwrap().push(CompileWarning {
            message,
            span: Some(span),
        });
    }

    /// Both native and script hooks participate in the same lookup. Native
    /// receiver hooks use the ordinary member-call shape, including its linker
    /// capability check and the native function's handle validation.
    fn statement_commit_call(&mut self, value: &'hir HirExpr<'hir>) -> Option<&'hir HirExpr<'hir>> {
        if self
            .current_function
            .is_some_and(|id| self.functions[id.0 as usize].statement_commit)
        {
            return None;
        }
        let input = self.expression_type(value);
        let mut candidates = self
            .functions
            .iter()
            .enumerate()
            .filter_map(|(index, function)| {
                (function.statement_commit && function.parameters.first() == Some(input))
                    .then_some(ResolvedFunction::User(HirFunctionId(index as u32)))
            })
            .collect::<Vec<_>>();
        candidates.extend(self.external_statement_hooks.iter().filter_map(|symbol| {
            (!self.function_names.contains_key(symbol)
                && self
                    .external_functions
                    .get(symbol)
                    .is_some_and(|signature| signature.parameters.first() == Some(input)))
            .then_some(ResolvedFunction::External(*symbol))
        }));
        if let Some(manifest) = self.manifest {
            candidates.extend(manifest.statement_commits().iter().filter_map(|builtin| {
                let signature = manifest.signature(*builtin)?;
                (signature
                    .receiver
                    .as_ref()
                    .or_else(|| signature.parameters.first())
                    == Some(input))
                .then_some(ResolvedFunction::Builtin(*builtin))
            }));
        }
        if candidates.len() > 1 {
            self.error(
                "multiple statement-commit handlers match this statement type",
                value.span,
            );
            return None;
        }
        match *candidates.first()? {
            ResolvedFunction::User(id) => Some(self.accessor_call(id, &[value], value.span)),
            ResolvedFunction::External(symbol) => {
                Some(self.external_accessor_call(symbol, &[value], value.span))
            }
            ResolvedFunction::Builtin(builtin) => {
                let signature = self.manifest?.signature(builtin)?.clone();
                let (callee, arguments) = if signature.receiver.is_some() {
                    // The member identity is descriptive; dispatch is by the
                    // resolved builtin, exactly as for an explicit method call.
                    let member = self.symbol("commit");
                    (
                        self.alloc_expression(
                            HirExprKind::Member {
                                object: value,
                                member,
                                safe: false,
                                optional_field: false,
                            },
                            ScriptType::Function,
                            value.span,
                        ),
                        &[][..],
                    )
                } else {
                    let arguments = self.arena.alloc_slice_copy(&[HirArgument {
                        label: None,
                        value,
                        span: value.span,
                    }]);
                    (
                        self.alloc_expression(
                            HirExprKind::Builtin(builtin),
                            ScriptType::Function,
                            value.span,
                        ),
                        arguments,
                    )
                };
                Some(self.alloc_expression(
                    HirExprKind::Call {
                        type_bindings: &[],
                        callee,
                        arguments,
                        function: ResolvedFunction::Builtin(builtin),
                    },
                    signature.result,
                    value.span,
                ))
            }
            ResolvedFunction::Dynamic => unreachable!("hooks are statically resolved"),
        }
    }

    /// A non-Unit hook replaces the value before it reaches its binding. The
    /// initializer occurs only as the call input, never as a duplicated tree.
    fn committed_value(&mut self, value: &'hir HirExpr<'hir>) -> &'hir HirExpr<'hir> {
        match self.statement_commit_call(value) {
            Some(call) if self.expression_type(call) != &ScriptType::Unit => call,
            _ => value,
        }
    }

    fn ephemeral_types(&self) -> Vec<ScriptType> {
        let mut types = self
            .functions
            .iter()
            .filter(|function| function.statement_commit && function.result != ScriptType::Unit)
            .filter_map(|function| function.parameters.first().cloned())
            .collect::<Vec<_>>();
        types.extend(self.external_statement_hooks.iter().filter_map(|symbol| {
            let signature = self.external_functions.get(symbol)?;
            (signature.result != ScriptType::Unit)
                .then(|| signature.parameters.first().cloned())
                .flatten()
        }));
        if let Some(manifest) = self.manifest {
            types.extend(manifest.statement_commits().iter().filter_map(|builtin| {
                let signature = manifest.signature(*builtin)?;
                (signature.result != ScriptType::Unit)
                    .then(|| {
                        signature
                            .receiver
                            .as_ref()
                            .or_else(|| signature.parameters.first())
                            .cloned()
                    })
                    .flatten()
            }));
            for type_name in manifest.must_consume_types().keys() {
                if let Some(sym) = manifest.symbols().find(type_name) {
                    let ty = ScriptType::Named(sym);
                    if !types.contains(&ty) {
                        types.push(ty);
                    }
                }
            }
        }
        types
    }

    fn push_type_parameters(&mut self, parameters: &[String]) {
        let values = parameters
            .iter()
            .map(|name| {
                let symbol = self.symbol(name);
                (name.clone(), ScriptType::TypeParameter(symbol))
            })
            .collect();
        self.type_parameters.push(values);
    }

    fn lower_refined_block(
        &mut self,
        block: &Block,
        refinements: BTreeMap<HirLocalId, ScriptType>,
        tail: StatementPosition<'_>,
    ) -> &'hir HirBlock<'hir> {
        self.refinements.push(refinements);
        let lowered = self.lower_statements(block.statements.iter(), block.span, true, tail);
        self.refinements.pop();
        lowered
    }

    fn lower_statements<'source>(
        &mut self,
        statements: impl IntoIterator<Item = &'source Stmt>,
        span: Span,
        scoped: bool,
        tail: StatementPosition<'_>,
    ) -> &'hir HirBlock<'hir> {
        if scoped {
            self.scopes.push(BTreeMap::new());
        }
        let mut source = statements.into_iter().peekable();
        let mut statements = Vec::new();
        let mut pushed_refinements = 0usize;
        while let Some(statement) = source.next() {
            let has_following = source.peek().is_some();
            let position = if !has_following {
                tail
            } else {
                StatementPosition::Discard
            };
            if let Stmt::LetTuple {
                mutable,
                pattern,
                type_annotation,
                value,
                span,
            } = statement
            {
                if self.enter_lowering(*span) {
                    self.lower_let_tuple(
                        *mutable,
                        pattern,
                        type_annotation.as_ref(),
                        value,
                        *span,
                        &mut statements,
                    );
                    self.lower_depth -= 1;
                }
            } else if let Some(lowered) = self.lower_statement_in_position(statement, position) {
                if has_following
                    && let HirStmtKind::If {
                        then_block: hir_then,
                        else_block: hir_else,
                        ..
                    } = lowered.kind
                {
                    let post = match statement {
                        Stmt::Expr(Expr {
                            kind:
                                ExprKind::If {
                                    condition,
                                    then_block: ast_then,
                                    else_block: ast_else,
                                },
                            ..
                        }) => self.post_if_refinements(
                            condition,
                            ast_then,
                            ast_else.as_ref(),
                            hir_then,
                            hir_else,
                        ),
                        Stmt::Expr(Expr {
                            kind:
                                ExprKind::IfLet {
                                    clauses,
                                    else_block: ast_else,
                                    ..
                                },
                            ..
                        }) => self.post_if_let_refinements(
                            clauses,
                            ast_else.as_ref(),
                            hir_then,
                            hir_else,
                        ),
                        _ => BTreeMap::new(),
                    };
                    if !post.is_empty() {
                        self.refinements.push(post);
                        pushed_refinements += 1;
                    }
                }
                statements.push(lowered);
            }
        }
        for _ in 0..pushed_refinements {
            self.refinements.pop();
        }
        if scoped {
            self.scopes.pop();
        }
        let statements = self.arena.alloc_slice_copy(&statements);
        self.arena.alloc(HirBlock { statements, span })
    }

    fn lower_statement_for_inference(&mut self, statement: &Stmt) {
        if let Stmt::LetTuple {
            mutable,
            pattern,
            type_annotation,
            value,
            span,
        } = statement
        {
            if self.enter_lowering(*span) {
                let mut discarded = Vec::new();
                self.lower_let_tuple(
                    *mutable,
                    pattern,
                    type_annotation.as_ref(),
                    value,
                    *span,
                    &mut discarded,
                );
                self.lower_depth -= 1;
            }
        } else {
            self.lower_statement_in_position(statement, StatementPosition::Discard);
        }
    }

    fn lower_statement_in_position(
        &mut self,
        statement: &Stmt,
        position: StatementPosition<'_>,
    ) -> Option<&'hir HirStmt<'hir>> {
        let span = crate::cst::statement_span(statement);
        if !self.enter_lowering(span) {
            return None;
        }
        let result = self.lower_statement_inner(statement, position);
        self.lower_depth -= 1;
        result
    }

    fn lower_statement_inner(
        &mut self,
        statement: &Stmt,
        position: StatementPosition<'_>,
    ) -> Option<&'hir HirStmt<'hir>> {
        let (kind, span) = match statement {
            Stmt::Return { value, span } => {
                let expected = self.return_context.last().cloned().flatten();
                if self.return_context.is_empty() {
                    self.error("return is only allowed inside a function or closure", *span);
                }
                let value = value
                    .as_ref()
                    .map(|value| self.lower_expression_expected(value, expected.as_ref()));
                if let Some(expected) = expected {
                    let actual = value
                        .map(|value| self.expression_type(value).clone())
                        .unwrap_or(ScriptType::Unit);
                    self.check_assignment(&expected, &actual, *span);
                }
                (HirStmtKind::Return(value), *span)
            }
            Stmt::LetDestructure { span, .. } => {
                self.error(
                    "module destructuring requires project compilation",
                    *span,
                );
                return None;
            }
            Stmt::LetTuple { .. } => {
                unreachable!("Stmt::LetTuple is lowered in lower_statements")
            }
            Stmt::Enum { .. } | Stmt::TypeAlias { .. } | Stmt::Struct { .. } => return None,
            Stmt::Extend { span, .. }
            | Stmt::Protocol { span, .. }
            | Stmt::Property { span, .. } => {
                self.error(
                    "extend declarations are only allowed at module scope",
                    *span,
                );
                return None;
            }
            Stmt::Function { span, .. } => {
                self.error("nested function definitions are not supported", *span);
                return None;
            }
            Stmt::Let {
                mutable,
                name,
                type_annotation,
                value,
                span,
            } => {
                let annotation = type_annotation
                    .as_ref()
                    .and_then(|ty| self.type_from_ast(ty))
                    .or_else(|| {
                        self.numeric_hints
                            .contains(&span.start)
                            .then_some(ScriptType::Float)
                    });
                let value = self.lower_expression_expected(value, annotation.as_ref());
                let input_type = value.ty;
                let value = self.committed_value(value);
                let inferred = self.expression_type(value).clone();
                if annotation.is_none() && is_untyped_none(&inferred) {
                    self.error(
                        format!(
                            "cannot infer the element type of `{name}` from `null`; add an explicit optional type such as `{name}: String?`"
                        ),
                        value.span,
                    );
                }
                let ty = annotation.unwrap_or_else(|| inferred.clone());
                self.check_assignment(&ty, &inferred, value.span);
                let evidence = (!*mutable && ty == ScriptType::Any)
                    .then(|| self.cast_source_type(value))
                    .filter(stable_cast_evidence);
                let local = self.declare_local(name, ty, *mutable, *span);
                if let Some(evidence) = evidence {
                    self.immutable_any_types.insert(local, evidence);
                }
                if type_annotation.is_none()
                    && matches!(inferred, ScriptType::Int | ScriptType::Float)
                {
                    let dependencies = self.numeric_sources(value);
                    self.inferred_numeric.insert(local);
                    self.numeric_dependencies.insert(span.start, dependencies);
                }
                let reference = self.alloc_typed_expression(
                    HirExprKind::Local(local),
                    self.locals[local.0 as usize].ty,
                    *span,
                );
                let commit = (input_type == value.ty)
                    .then(|| self.statement_commit_call(reference))
                    .flatten();
                (
                    HirStmtKind::Let {
                        local,
                        value,
                        commit,
                    },
                    *span,
                )
            }
            Stmt::Global {
                name, value, span, ..
            } => {
                let symbol = self.symbol(name);
                if self.resolve_local(symbol).is_some() {
                    self.error(
                        format!("global `{name}` conflicts with an existing local binding; a global declaration does not shadow a local variable; rename one of the bindings"),
                        *span,
                    );
                    return None;
                }
                let global = self.global_names.get(&symbol).copied();
                let Some(global) = global else {
                    self.error(format!("unknown global `{name}`"), *span);
                    return None;
                };
                let declared = self.types.get(self.globals[global.0 as usize].ty).cloned();
                let mut transformed = false;
                let value = value.as_ref().map(|value| {
                    let input = self.lower_expression_expected(value, declared.as_ref());
                    let value = if name.contains("::static#") {
                        input
                    } else {
                        self.committed_value(input)
                    };
                    transformed = input.ty != value.ty;
                    value
                });
                let any = self.any_type();
                if self.globals[global.0 as usize].ty == any
                    && let Some(value) = value
                {
                    if is_untyped_none(self.expression_type(value)) {
                        self.error(
                            format!(
                                "cannot infer the element type of global `{name}` from `null`; add an explicit optional type"
                            ),
                            value.span,
                        );
                    }
                    self.globals[global.0 as usize].ty = value.ty;
                } else if let (Some(expected), Some(value)) = (declared, value) {
                    let actual = self.expression_type(value).clone();
                    self.check_assignment(&expected, &actual, value.span);
                }
                let commit = value
                    .filter(|_| !transformed && !name.contains("::static#"))
                    .and_then(|_| {
                        let reference = self.alloc_typed_expression(
                            HirExprKind::Global(global),
                            self.globals[global.0 as usize].ty,
                            *span,
                        );
                        self.statement_commit_call(reference)
                    });
                (
                    HirStmtKind::Global {
                        global,
                        value,
                        commit,
                    },
                    *span,
                )
            }
            Stmt::Assign {
                target,
                value,
                span,
            } => {
                if let ExprKind::Member { object, name } = &target.kind {
                    if self.native_property(target, "get").is_some() {
                        let Some(setter) = self.native_property(target, "set") else {
                            self.error(format!("static member `{name}` is read-only"), *span);
                            return None;
                        };
                        let expected = self.manifest
                            .and_then(|manifest| manifest.signature(setter))
                            .and_then(|signature| signature.parameters.first().cloned())
                            .unwrap_or(ScriptType::Any);
                        let value = self.lower_expression_expected(value, Some(&expected));
                        let value = self.committed_value(value);
                        self.check_assignment(&expected, &self.expression_type(value).clone(), value.span);
                        self.check_literal_reference(setter, *span);
                        let call = self.native_accessor_call(setter, &[value], *span);
                        return Some(self.arena.alloc(HirStmt { kind: HirStmtKind::Expr(call), span: *span }));
                    }
                    if let Some(getter) = self.external_selector(target)
                        && let Some((owner, _)) = self
                            .symbols
                            .resolve(getter)
                            .and_then(|name| name.split_once("::get#"))
                    {
                        let setter_name = format!("{owner}::set#{name}");
                        let setter = self.symbol(&setter_name);
                        let Some(signature) = self.external_functions.get(&setter) else {
                            self.error(format!("static member `{name}` is read-only"), *span);
                            return None;
                        };
                        let expected = signature.parameters[0].clone();
                        let value = self.lower_expression_expected(value, Some(&expected));
                        let value = self.committed_value(value);
                        self.check_assignment(
                            &expected,
                            &self.expression_type(value).clone(),
                            value.span,
                        );
                        let call = self.external_accessor_call(setter, &[value], *span);
                        return Some(self.arena.alloc(HirStmt {
                            kind: HirStmtKind::Expr(call),
                            span: *span,
                        }));
                    }
                    if let Some(getter) = self.resolve_static_script_method(object, name, *span) {
                        let getter_name = self
                            .symbols
                            .resolve(self.functions[getter.0 as usize].name)
                            .expect("static accessor name exists")
                            .to_owned();
                        let Some((owner, _)) = getter_name.split_once("::get#") else {
                            self.error(format!("static method `{name}` is not assignable"), *span);
                            return None;
                        };
                        let setter_name = self.symbol(&format!("{owner}::set#{name}"));
                        let Some(setter) = self.function_names.get(&setter_name).copied() else {
                            self.error(format!("static member `{name}` is read-only"), *span);
                            return None;
                        };
                        let expected = self.functions[setter.0 as usize].parameters[0].clone();
                        let value = self.lower_expression_expected(value, Some(&expected));
                        let value = self.committed_value(value);
                        self.check_assignment(
                            &expected,
                            &self.expression_type(value).clone(),
                            value.span,
                        );
                        let call = self.accessor_call(setter, &[value], *span);
                        return Some(self.arena.alloc(HirStmt {
                            kind: HirStmtKind::Expr(call),
                            span: *span,
                        }));
                    }
                    let object = self.lower_expression(object);
                    let getter = self.symbol(&format!("get#{name}"));
                    let setter = self.symbol(&format!("set#{name}"));
                    if [getter, setter].iter().any(|member| {
                        self.ambiguous_external_methods
                            .contains(&(object.ty, *member))
                            && !self.methods.contains_key(&(object.ty, *member))
                    }) {
                        self.error(format!("ambiguous imported extension `{name}`"), *span);
                        return None;
                    }
                    if self.methods.contains_key(&(object.ty, getter)) {
                        let Some(setter) = self.methods.get(&(object.ty, setter)).copied() else {
                            self.error(format!("computed property `{name}` is read-only"), *span);
                            return None;
                        };
                        let expected = self.functions[setter.0 as usize].parameters[1].clone();
                        let value = self.lower_expression_expected(value, Some(&expected));
                        let value = self.committed_value(value);
                        self.check_assignment(
                            &expected,
                            &self.expression_type(value).clone(),
                            value.span,
                        );
                        let call = self.accessor_call(setter, &[object, value], *span);
                        return Some(self.arena.alloc(HirStmt {
                            kind: HirStmtKind::Expr(call),
                            span: *span,
                        }));
                    }
                    if self.external_methods.contains_key(&(object.ty, getter)) {
                        let Some(setter) = self.external_methods.get(&(object.ty, setter)).copied()
                        else {
                            self.error(format!("computed property `{name}` is read-only"), *span);
                            return None;
                        };
                        let expected = self.external_functions[&setter].parameters[1].clone();
                        let value = self.lower_expression_expected(value, Some(&expected));
                        let value = self.committed_value(value);
                        self.check_assignment(
                            &expected,
                            &self.expression_type(value).clone(),
                            value.span,
                        );
                        let call = self.external_accessor_call(setter, &[object, value], *span);
                        return Some(self.arena.alloc(HirStmt {
                            kind: HirStmtKind::Expr(call),
                            span: *span,
                        }));
                    }
                }
                let target = self.lower_place(target)?;
                // Only rebinding is restricted. A field assignment deliberately does
                // not recurse to the root: `let actor = ...; actor.position = ...` is valid.
                let immutable = match target {
                    HirPlace::Local(id) if !self.locals[id.0 as usize].mutable => {
                        Some(self.locals[id.0 as usize].name)
                    }
                    HirPlace::Global(id) if !self.globals[id.0 as usize].mutable => {
                        Some(self.globals[id.0 as usize].name)
                    }
                    _ => None,
                };
                if let Some(name) = immutable {
                    let name = self.symbols.resolve(name).unwrap_or("<unknown>");
                    self.error(format!("cannot reassign immutable binding `{name}`; declare it with `var` (or `global var` for a global binding); `let` still permits object field updates"), *span);
                    return None;
                }
                let expected = self
                    .place_type(target)
                    .map(|ty| self.unfold_recursive_struct_type(&ty, None, *span));
                let value = self.lower_expression_expected(value, expected.as_ref());
                let value = self.committed_value(value);
                if let Some(expected) = expected {
                    let actual = self.expression_type(value).clone();
                    self.check_assignment(&expected, &actual, value.span);
                }
                if let Some(local) = place_root_local(target)
                    && self.closure_depth > 0
                {
                    self.closure_mutated_locals.insert(local);
                }
                if let HirPlace::Local(local) = target {
                    for refinements in self.refinements.iter_mut().rev() {
                        refinements.remove(local);
                    }
                }
                (HirStmtKind::Assign { target, value }, *span)
            }
            Stmt::Expr(Expr {
                kind: ExprKind::If { condition, then_block, else_block },
                span,
            }) if !matches!(position, StatementPosition::Value(_))
                || (else_block.is_none()
                    && matches!(
                        position,
                        StatementPosition::Value(None | Some(ScriptType::Unit))
                    )) => {
                let (truthy, falsy) = self.condition_refinements(condition);
                let condition = self.lower_condition(condition);
                let then_block =
                    self.lower_refined_block(then_block, truthy, StatementPosition::Discard);
                let else_block = else_block.as_ref().map(|block| {
                    self.lower_refined_block(block, falsy, StatementPosition::Discard)
                });
                (
                    HirStmtKind::If {
                        condition,
                        then_block,
                        else_block,
                    },
                    *span,
                )
            }
            Stmt::Expr(Expr {
                kind: ExprKind::IfLet { clauses, then_block, else_block },
                span,
            }) if !matches!(position, StatementPosition::Value(_))
                || (else_block.is_none()
                    && matches!(
                        position,
                        StatementPosition::Value(None | Some(ScriptType::Unit))
                    )) => {
                self.scopes.push(BTreeMap::new());
                let (condition, pushed_refinements) = self.lower_if_let_clauses(clauses, *span);
                let then_block = self.lower_statements(
                    then_block.statements.iter(),
                    then_block.span,
                    false,
                    StatementPosition::Discard,
                );
                for _ in 0..pushed_refinements {
                    self.refinements.pop();
                }
                self.scopes.pop();
                let else_block = else_block.as_ref().map(|block| {
                    self.lower_statements(
                        block.statements.iter(),
                        block.span,
                        true,
                        StatementPosition::Discard,
                    )
                });
                (
                    HirStmtKind::If {
                        condition,
                        then_block,
                        else_block,
                    },
                    *span,
                )
            }
            Stmt::Expr(expression) if let StatementPosition::Value(expected) = position => {
                let value = self.lower_expression_expected(expression, expected);
                (HirStmtKind::Expr(value), expression.span)
            }
            Stmt::Expr(expression) if position == StatementPosition::InferredTail => {
                let value = self.lower_standalone_expression(expression);
                (HirStmtKind::Expr(value), expression.span)
            }
            Stmt::Expr(expression) => {
                let inside_hook = self
                    .current_function
                    .is_some_and(|id| self.functions[id.0 as usize].statement_commit);
                let string_hook_type = if !inside_hook
                    && matches!(expression.kind, ExprKind::String { .. })
                {
                    [ScriptType::String, ScriptType::TextTemplate]
                        .into_iter()
                        .find(|ty| {
                            self.functions.iter().any(|function| {
                                function.statement_commit && function.parameters.first() == Some(ty)
                            }) || self.external_statement_hooks.iter().any(|name| {
                                self.external_functions.get(name).is_some_and(|signature| {
                                    signature.parameters.first() == Some(ty)
                                })
                            }) || self.manifest.is_some_and(|manifest| {
                                manifest.statement_commits().iter().any(|builtin| {
                                    manifest.signature(*builtin).is_some_and(|signature| {
                                        signature
                                            .receiver
                                            .as_ref()
                                            .or_else(|| signature.parameters.first())
                                            == Some(ty)
                                    })
                                })
                            })
                        })
                } else {
                    None
                };
                // A bare string statement is translatable text: its hook, or
                // the host's statement boundary, receives a TextTemplate.
                let value = if let Some(expected) = string_hook_type {
                    self.lower_expression_expected(expression, Some(&expected))
                } else if matches!(expression.kind, ExprKind::String { .. }) {
                    self.lower_expression_expected(expression, Some(&ScriptType::TextTemplate))
                } else {
                    self.lower_standalone_expression(expression)
                };
                if is_untyped_none(self.expression_type(value)) {
                    self.error(
                        "`null`/`.none` needs an expected Optional<T> type",
                        expression.span,
                    );
                }
                let value = self.statement_commit_call(value).unwrap_or(value);
                if position == StatementPosition::Discard {
                    self.check_discarded_value(value, expression.span);
                }
                (HirStmtKind::Expr(value), expression.span)
            }
            Stmt::While {
                condition,
                body,
                span,
            } => {
                self.invalidate_loop_mutated_refinements(condition, body);
                let (truthy, _) = self.condition_refinements(condition);
                let condition = self.lower_condition(condition);
                self.loop_depth += 1;
                let body = self.lower_refined_block(body, truthy, StatementPosition::Discard);
                self.loop_depth -= 1;
                (HirStmtKind::While { condition, body }, *span)
            }
            Stmt::WhileLet {
                clauses,
                body,
                span,
            } => {
                self.invalidate_loop_mutated_refinements_for_clauses(clauses, body);
                self.scopes.push(BTreeMap::new());
                let (condition, pushed_refinements) = self.lower_if_let_clauses(clauses, *span);
                self.loop_depth += 1;
                let body = self.lower_statements(
                    body.statements.iter(),
                    body.span,
                    false,
                    StatementPosition::Discard,
                );
                self.loop_depth -= 1;
                for _ in 0..pushed_refinements {
                    self.refinements.pop();
                }
                self.scopes.pop();
                (HirStmtKind::While { condition, body }, *span)
            }
            Stmt::Break { span } => {
                if self.loop_depth == 0 {
                    self.error("`break` can only be used inside a `while` loop", *span);
                }
                (HirStmtKind::Break, *span)
            }
            Stmt::Continue { span } => {
                if self.loop_depth == 0 {
                    self.error("`continue` can only be used inside a `while` loop", *span);
                }
                (HirStmtKind::Continue, *span)
            }
        };
        Some(self.arena.alloc(HirStmt { kind, span }))
    }

    fn lower_standalone_expression(&mut self, expr: &Expr) -> &'hir HirExpr<'hir> {
        // A discarded `when` historically permits standalone `if` statements
        // in its arms. Ordinary tail expressions still supply the arm type.
        if let ExprKind::When { value, arms } = &expr.kind {
            self.lower_when(value, arms, StatementPosition::InferredTail, expr.span)
        } else {
            self.lower_expression(expr)
        }
    }

    fn lower_expression(&mut self, expression: &Expr) -> &'hir HirExpr<'hir> {
        self.lower_expression_in_context(expression, None)
    }

    fn lower_expression_in_context(
        &mut self,
        expression: &Expr,
        expected_result: Option<&ScriptType>,
    ) -> &'hir HirExpr<'hir> {
        if !self.enter_lowering(expression.span) {
            return self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Unit),
                ScriptType::Never,
                expression.span,
            );
        }
        // Valid UI modifier chains can reach the syntax depth limit on an IO
        // worker's 2 MiB stack. Keep the admission limit, not an OS stack abort.
        let result = stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, || {
            self.lower_expression_in_context_inner(expression, expected_result)
        });
        self.lower_depth -= 1;
        result
    }

    fn lower_expression_in_context_inner(
        &mut self,
        expression: &Expr,
        expected_result: Option<&ScriptType>,
    ) -> &'hir HirExpr<'hir> {
        if let Some(name) = flatten_selector(expression) {
            let root = self.symbol(name.split('.').next().unwrap_or(&name));
            if self.resolve_local(root).is_none()
                && !self.global_names.contains_key(&root)
                && let Some(replacement) = self.manifest.and_then(|manifest| {
                    manifest.removed_function(&name).or_else(|| {
                        let (owner, member) = name.rsplit_once('.')?;
                        manifest.removed_selector(owner, member)
                    })
                })
            {
                self.error(
                    format!("removed function `{name}`; use {replacement}"),
                    expression.span,
                );
                return self.alloc_expression(
                    HirExprKind::Literal(HirLiteral::Unit),
                    ScriptType::Never,
                    expression.span,
                );
            }
        }
        if matches!(expression.kind, ExprKind::Member { .. })
            && let Some(name) = flatten_selector(expression)
        {
            let symbol = self.symbol(&name);
            let root = self.symbol(name.split('.').next().unwrap_or(&name));
            if self.resolve_local(root).is_none()
                && !self.global_names.contains_key(&root)
                && (self.global_names.contains_key(&symbol)
                    || self.function_names.contains_key(&symbol))
            {
                return self.lower_identifier(&name, expression.span);
            }
        }
        if let Some(value) = self.lower_enum_constructor(expression, None) {
            return value;
        }
        let (kind, ty) = match &expression.kind {
            ExprKind::If { condition, then_block, else_block } => {
                return self.lower_if(
                    condition,
                    then_block,
                    else_block.as_ref(),
                    expected_result,
                    expression.span,
                );
            }
            ExprKind::IfLet { clauses, then_block, else_block } => {
                return self.lower_if_let(
                    clauses,
                    then_block,
                    else_block.as_ref(),
                    expected_result,
                    expression.span,
                );
            }
            ExprKind::When { value, arms } => {
                return self.lower_when(value, arms, StatementPosition::Value(expected_result), expression.span);
            }
            ExprKind::Unit => (HirExprKind::Literal(HirLiteral::Unit), ScriptType::Unit),
            ExprKind::Null => (
                HirExprKind::Literal(HirLiteral::Null),
                ScriptType::Optional(Box::new(ScriptType::Never)),
            ),
            ExprKind::Ellipsis => (
                HirExprKind::Literal(HirLiteral::Ellipsis),
                ScriptType::Ellipsis,
            ),
            ExprKind::Bool(value) => (
                HirExprKind::Literal(HirLiteral::Bool(*value)),
                ScriptType::Bool,
            ),
            ExprKind::Integer(value) => match i64::try_from(*value) {
                Ok(value) => (
                    HirExprKind::Literal(HirLiteral::Int(value)),
                    ScriptType::Int,
                ),
                Err(_) => {
                    self.error(
                        "integer literal exceeds Int; provide a UInt type annotation",
                        expression.span,
                    );
                    (
                        HirExprKind::Literal(HirLiteral::UInt(*value)),
                        ScriptType::UInt,
                    )
                }
            },
            ExprKind::Duration(nanos) => {
                let value = match i64::try_from(*nanos) {
                    Ok(value) => crate::ScriptDuration::from_nanos(value),
                    Err(_) => {
                        self.error(
                            "duration literal is outside the signed 64-bit nanosecond range",
                            expression.span,
                        );
                        crate::ScriptDuration::ZERO
                    }
                };
                (
                    HirExprKind::Literal(HirLiteral::Duration(value)),
                    ScriptType::Duration,
                )
            }
            ExprKind::Number { value, unit } => (
                HirExprKind::Literal(HirLiteral::Number {
                    value: *value,
                    unit: *unit,
                }),
                ScriptType::Float,
            ),
            ExprKind::ModuleRef { .. } => {
                self.error(
                    "module references (`@`) require project compilation",
                    expression.span,
                );
                (HirExprKind::Literal(HirLiteral::Unit), ScriptType::Never)
            }
            ExprKind::ModuleValue(canonical) => (
                HirExprKind::Literal(HirLiteral::Module(self.arena.alloc_str(canonical))),
                ScriptType::Module,
            ),
            ExprKind::String { value, interpolations, .. } => {
                return self.lower_string(value, interpolations, expression.span);
            }
            ExprKind::Ident(name) => return self.lower_identifier(name, expression.span),
            ExprKind::Symbol(name) => {
                if name == "none" {
                    return self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::Null),
                        ScriptType::Optional(Box::new(ScriptType::Never)),
                        expression.span,
                    );
                }
                let symbol = self.symbol(name);
                if let Some(member) = self
                    .manifest
                    .and_then(|manifest| manifest.resolve_getter(name).ok())
                {
                    let ty = self
                        .manifest
                        .and_then(|manifest| manifest.signature(member.builtin))
                        .map(|signature| signature.result.clone())
                        .unwrap_or(ScriptType::Any);
                    let callee = self.alloc_expression(
                        HirExprKind::Symbol(symbol),
                        ScriptType::Symbol,
                        expression.span,
                    );
                    return self.alloc_expression(
                        HirExprKind::Call {
                            type_bindings: &[],
                            callee,
                            arguments: &[],
                            function: ResolvedFunction::Builtin(member.builtin),
                        },
                        ty,
                        expression.span,
                    );
                }
                self.error(
                    format!("cannot infer the type of `.{name}`; add an explicit type annotation or use it as an argument with a known parameter type"),
                    expression.span,
                );
                let ty = ScriptType::Never;
                (HirExprKind::Symbol(symbol), ty)
            }
            ExprKind::Not(value) => {
                let value = self.lower_expression_expected(value, Some(&ScriptType::Bool));
                let method = self.symbol("protocol#Not#not");
                if let Some(function) = self.methods.get(&(value.ty, method)).copied() {
                    return self.accessor_call(function, &[value], expression.span);
                }
                if !ScriptType::Bool.accepts(self.expression_type(value)) {
                    self.error(
                        format!(
                            "operator `!` expects Bool, got {:?}",
                            self.expression_type(value)
                        ),
                        value.span,
                    );
                }
                let falsy = self.alloc_expression(
                    HirExprKind::Literal(HirLiteral::Bool(false)),
                    ScriptType::Bool,
                    expression.span,
                );
                (
                    HirExprKind::Binary {
                        left: value,
                        op: BinaryOp::Equal,
                        right: falsy,
                    },
                    ScriptType::Bool,
                )
            }
            ExprKind::UnaryMinus(value) => {
                if matches!(value.kind, ExprKind::Integer(9_223_372_036_854_775_808)) {
                    return self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::Int(i64::MIN)),
                        ScriptType::Int,
                        expression.span,
                    );
                }
                if let ExprKind::Duration(nanos) = value.kind
                    && let Some(nanos) = nanos
                        .checked_neg()
                        .and_then(|nanos| i64::try_from(nanos).ok())
                {
                    return self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::Duration(
                            crate::ScriptDuration::from_nanos(nanos),
                        )),
                        ScriptType::Duration,
                        expression.span,
                    );
                }
                let value = self.lower_expression(value);
                let method = self.symbol("protocol#Negate#negate");
                // Preserve signed-literal provenance for contextual Float
                // inference and cross-module argument checks.
                if !matches!(
                    value.kind,
                    HirExprKind::Literal(
                        HirLiteral::Number { .. }
                            | HirLiteral::Int(_)
                            | HirLiteral::UInt(_)
                            | HirLiteral::Duration(_)
                    )
                ) && let Some(function) = self.methods.get(&(value.ty, method)).copied()
                {
                    return self.accessor_call(function, &[value], expression.span);
                }
                if !matches!(
                    self.expression_type(value),
                    ScriptType::Int | ScriptType::Float | ScriptType::Duration
                ) {
                    self.error(
                        "unary minus requires a numeric value or a Negate implementation",
                        expression.span,
                    );
                }
                (
                    HirExprKind::UnaryMinus(value),
                    self.expression_type(value).clone(),
                )
            }
            ExprKind::Member { object, name } | ExprKind::SafeMember { object, name } => {
                if matches!(expression.kind, ExprKind::Member { .. })
                    && let Some(builtin) = self.native_module_member(expression)
                {
                    self.check_literal_reference(builtin, expression.span);
                    return self.alloc_expression(
                        HirExprKind::Builtin(builtin),
                        self.native_callable_type(builtin),
                        expression.span,
                    );
                }
                if matches!(expression.kind, ExprKind::Member { .. })
                    && let Some(getter) = self.native_property(expression, "get")
                {
                    self.check_literal_reference(getter, expression.span);
                    return self.native_accessor_call(getter, &[], expression.span);
                }
                if matches!(expression.kind, ExprKind::Member { .. })
                    && let Some(symbol) = self.external_selector(expression)
                    && self.external_functions.contains_key(&symbol)
                {
                    if self
                        .symbols
                        .resolve(symbol)
                        .is_some_and(|name| name.contains("::get#"))
                    {
                        return self.external_accessor_call(symbol, &[], expression.span);
                    }
                    let ty = self.external_function_type(symbol);
                    return self.alloc_expression(
                        HirExprKind::Unresolved(symbol),
                        ty,
                        expression.span,
                    );
                }
                if matches!(expression.kind, ExprKind::Member { .. }) {
                    if let Some(method) =
                        self.resolve_static_script_method(object, name, expression.span)
                    {
                        if !self.direct_callee
                            && !self.functions[method.0 as usize].witnesses.is_empty()
                        {
                            self.error("a constrained generic method must be called directly; use a typed closure before passing it as a value", expression.span);
                        }
                        if self
                            .symbols
                            .resolve(self.functions[method.0 as usize].name)
                            .is_some_and(|name| name.contains("::get#"))
                        {
                            return self.accessor_call(method, &[], expression.span);
                        }
                        return self.alloc_expression(
                            HirExprKind::Function(method),
                            self.function_type(method),
                            expression.span,
                        );
                    }
                }
                if matches!(expression.kind, ExprKind::Member { .. })
                    && let Some(selector) = flatten_selector(expression)
                    && self
                        .manifest
                        .is_some_and(|manifest| manifest.has_selector(&selector))
                {
                    let selector = self.symbol(&selector);
                    return self.alloc_expression(
                        HirExprKind::Selector(selector),
                        ScriptType::Selector,
                        expression.span,
                    );
                }
                let direct = self.direct_callee;
                self.direct_callee = false;
                let object_syntax = object;
                let object = self.lower_expression(object);
                self.direct_callee = direct;
                // A failed or diverging receiver cannot yield a member value.
                // Preserve bottom instead of widening recovery to Any and
                // producing a new call/cast diagnostic at every fluent step.
                if self.expression_type(object) == &ScriptType::Never {
                    return self.alloc_expression(object.kind, ScriptType::Never, expression.span);
                }
                let member = self.symbol(name);
                if let ScriptType::Named(owner) = self.expression_type(object)
                    && let Some(manifest) = self.manifest
                    && let Some(owner_name) = self.symbols.resolve(*owner)
                    && let Some(builtin) = manifest.resolve_selector(owner_name, name)
                {
                    self.check_literal_reference(builtin, expression.span);
                }
                let safe = matches!(expression.kind, ExprKind::SafeMember { .. });
                let getter = self.symbol(&format!("get#{name}"));
                if [member, getter].iter().any(|member| {
                    self.ambiguous_external_methods
                        .contains(&(object.ty, *member))
                        && !self.methods.contains_key(&(object.ty, *member))
                }) {
                    self.error(
                        format!("ambiguous imported extension `{name}`"),
                        expression.span,
                    );
                }
                if !safe && let Some(getter) = self.methods.get(&(object.ty, getter)).copied() {
                    return self.accessor_call(getter, &[object], expression.span);
                }
                if !safe
                    && let Some(getter) = self.external_methods.get(&(object.ty, getter)).copied()
                {
                    return self.external_accessor_call(getter, &[object], expression.span);
                }
                if !safe && matches!(self.expression_type(object), ScriptType::Optional(_)) {
                    self.error(
                        "optional member access requires `?.`, `!`, or a preceding null check",
                        expression.span,
                    );
                }
                let inner_member_ty = match self.expression_type(object) {
                    ScriptType::Optional(inner) => inner.as_ref().clone(),
                    other => other.clone(),
                };
                if safe {
                    let inner_ty_id = self.types.intern(inner_member_ty.clone());
                    let local_getter = self.methods.get(&(inner_ty_id, getter)).copied();
                    let ext_getter = if local_getter.is_none() {
                        self.external_methods.get(&(inner_ty_id, getter)).copied()
                    } else {
                        None
                    };
                    if local_getter.is_some() || ext_getter.is_some() {
                        let span = expression.span;
                        let is_opt = matches!(self.expression_type(object), ScriptType::Optional(_));
                        let call_on = |this: &mut Self, recv: &'hir HirExpr<'hir>| {
                            if let Some(id) = local_getter {
                                this.accessor_call(id, &[recv], span)
                            } else {
                                this.external_accessor_call(ext_getter.unwrap(), &[recv], span)
                            }
                        };
                        if !is_opt {
                            let call = call_on(self, object);
                            let opt_ty = ScriptType::Optional(Box::new(self.expression_type(call).clone()));
                            return self.alloc_expression(
                                HirExprKind::OptionalSome(call),
                                opt_ty,
                                span,
                            );
                        }
                        let obj_ty = self.expression_type(object).clone();
                        let local = self.declare_hidden_local(obj_ty.clone(), span);
                        let bind_stmt = self.arena.alloc(HirStmt {
                            kind: HirStmtKind::Let {
                                local,
                                value: object,
                                commit: None,
                            },
                            span,
                        });
                        let check_local =
                            self.alloc_expression(HirExprKind::Local(local), obj_ty.clone(), span);
                        let null_lit = self.alloc_expression(
                            HirExprKind::Literal(HirLiteral::Null),
                            ScriptType::Optional(Box::new(ScriptType::Never)),
                            span,
                        );
                        let cond = self.alloc_expression(
                            HirExprKind::Binary {
                                left: check_local,
                                op: BinaryOp::NotEqual,
                                right: null_lit,
                            },
                            ScriptType::Bool,
                            span,
                        );
                        let unwrap_local =
                            self.alloc_expression(HirExprKind::Local(local), obj_ty, span);
                        let unwrapped = self.alloc_expression(
                            HirExprKind::NonNull(unwrap_local),
                            inner_member_ty.clone(),
                            span,
                        );
                        let call = call_on(self, unwrapped);
                        let opt_ty = ScriptType::Optional(Box::new(self.expression_type(call).clone()));
                        let some_expr = self.alloc_expression(
                            HirExprKind::OptionalSome(call),
                            opt_ty.clone(),
                            span,
                        );
                        let none_expr = self.alloc_expression(
                            HirExprKind::Literal(HirLiteral::Null),
                            opt_ty.clone(),
                            span,
                        );
                        let then_stmt = self.arena.alloc(HirStmt {
                            kind: HirStmtKind::Expr(some_expr),
                            span,
                        });
                        let else_stmt = self.arena.alloc(HirStmt {
                            kind: HirStmtKind::Expr(none_expr),
                            span,
                        });
                        let if_expr = self.alloc_expression(
                            HirExprKind::If {
                                condition: cond,
                                then_block: self.arena.alloc(HirBlock {
                                    statements: self.arena.alloc_slice_copy(&[then_stmt]),
                                    span,
                                }),
                                else_block: self.arena.alloc(HirBlock {
                                    statements: self.arena.alloc_slice_copy(&[else_stmt]),
                                    span,
                                }),
                            },
                            opt_ty.clone(),
                            span,
                        );
                        let if_stmt = self.arena.alloc(HirStmt {
                            kind: HirStmtKind::Expr(if_expr),
                            span,
                        });
                        let block = self.arena.alloc(HirBlock {
                            statements: self.arena.alloc_slice_copy(&[bind_stmt, if_stmt]),
                            span,
                        });
                        return self.alloc_inline_block(block, opt_ty, span);
                    }
                }
                let has_bound_method = self.methods.contains_key(&(object.ty, member))
                    || self.external_methods.contains_key(&(object.ty, member))
                    || self.protocol_methods.contains_key(&(object.ty, member))
                    || self.external_protocol_methods.contains_key(&(object.ty, member));
                if !self.direct_callee {
                    let has_stored_field = match &inner_member_ty {
                        ScriptType::Struct { fields, .. }
                        | ScriptType::Record(fields)
                        | ScriptType::PartialRecord(fields) => fields.contains_key(name),
                        _ => false,
                    };
                    if !has_stored_field {
                        let inner_ty_id = self.types.intern(inner_member_ty.clone());
                        let has_inner_method = self.methods.contains_key(&(inner_ty_id, member))
                            || self.external_methods.contains_key(&(inner_ty_id, member))
                            || self.protocol_methods.contains_key(&(inner_ty_id, member))
                            || self
                                .external_protocol_methods
                                .contains_key(&(inner_ty_id, member))
                            || self.static_methods.contains_key(&(inner_ty_id, member));
                        let is_method = has_bound_method
                            || has_inner_method
                            || self.static_methods.contains_key(&(object.ty, member))
                            || matches!(
                                &inner_member_ty,
                                ScriptType::TypeParameter(param)
                                    if self
                                        .witness_locals
                                        .iter()
                                        .any(|(w, _)| w.parameter == *param && w.method == member)
                            )
                            || match &inner_member_ty {
                                ScriptType::Named(owner) => self
                                    .manifest
                                    .zip(self.symbols.resolve(*owner))
                                    .and_then(|(manifest, owner_name)| {
                                        manifest.resolve_selector(owner_name, name).filter(|&b| {
                                            manifest
                                                .signature(b)
                                                .is_some_and(|s| s.receiver.is_some())
                                        })
                                    })
                                    .is_some(),
                                _ => false,
                            }
                            || self.manifest.is_some_and(|manifest| {
                                manifest.resolve(name).is_some_and(|b| {
                                    manifest
                                        .signature(b)
                                        .and_then(|s| s.receiver.as_ref())
                                        .is_some_and(|recv| recv.accepts(&inner_member_ty))
                                })
                            });
                        if is_method {
                            let ty_name = format_type_for_diagnostic(self, &inner_member_ty);
                            let recv_hint = match &object_syntax.kind {
                                ExprKind::Ident(ident) => ident.as_str(),
                                _ => "value",
                            };
                            let dot = if safe { "?." } else { "." };
                            self.error(
                                format!(
                                    "`{name}` is a method of `{ty_name}`; call it as `{recv_hint}{dot}{name}()` (or wrap it in a closure)"
                                ),
                                expression.span,
                            );
                            return self.alloc_expression(
                                HirExprKind::Literal(HirLiteral::Unit),
                                ScriptType::Never,
                                expression.span,
                            );
                        }
                    }
                }
                if !self.direct_callee
                    && inner_member_ty == ScriptType::Any
                    && !self.methods.contains_key(&(object.ty, member))
                    && !self.external_methods.contains_key(&(object.ty, member))
                {
                    self.error(
                        format!(
                            "cannot access member `{name}` on value of type Any; narrow with `as!`, `as?`, or `is` first"
                        ),
                        expression.span,
                    );
                    return self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::Unit),
                        ScriptType::Never,
                        expression.span,
                    );
                }
                if !has_bound_method
                    && let ScriptType::Union(arms) = &inner_member_ty
                {
                    if let Some((mut ty, optional_field)) =
                        self.resolve_union_member_read(arms, name, safe, expression.span)
                    {
                        if optional_field {
                            ty = ScriptType::Optional(Box::new(ty));
                        }
                        if safe {
                            ty = ScriptType::Optional(Box::new(ty));
                        }
                        return self.alloc_expression(
                            HirExprKind::Member {
                                object,
                                member,
                                safe,
                                optional_field,
                            },
                            ty,
                            expression.span,
                        );
                    }
                    self.error(
                        format!(
                            "cannot access member `{name}` on union type {}; narrow with `is` or `when` first",
                            format_type_for_diagnostic(self, &inner_member_ty)
                        ),
                        expression.span,
                    );
                    return self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::Unit),
                        ScriptType::Never,
                        expression.span,
                    );
                }
                let optional_field = partial_record_fields(self.expression_type(object)).is_some();
                if let Some(fields) = partial_record_fields(self.expression_type(object))
                    && !fields.contains_key(name)
                {
                    self.error(
                        format!("unknown partial record field `{name}`"),
                        expression.span,
                    );
                    return self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::Unit),
                        ScriptType::Never,
                        expression.span,
                    );
                }
                let resolved_object_ty = match &inner_member_ty {
                    ScriptType::Named(sym) => self
                        .resolve_recursive_struct_named(*sym, None, expression.span)
                        .unwrap_or_else(|| self.expression_type(object).clone()),
                    _ => self.expression_type(object).clone(),
                };
                let owner_struct = match &resolved_object_ty {
                    ScriptType::Struct {
                        name, arguments, ..
                    } => Some((*name, arguments.clone())),
                    ScriptType::Optional(inner) => match inner.as_ref() {
                        ScriptType::Struct {
                            name, arguments, ..
                        } => Some((*name, arguments.clone())),
                        _ => None,
                    },
                    _ => None,
                };
                let mut ty = match member_type(&resolved_object_ty, name) {
                    Some(ty) => ty,
                    None if self.direct_callee => ScriptType::Any,
                    None => {
                        // A receiverless native namespace function referenced as a value
                        // (e.g. `time.local` or `factory.stop` where `factory` is not shadowed).
                        if !safe
                            && let Some(selector) = flatten_selector(object_syntax)
                            && let Some(root_name) = selector.split('.').next()
                            && !self.symbols.get(root_name).is_some_and(|root| {
                                self.resolve_local(root).is_some()
                                    || self.global_names.contains_key(&root)
                            })
                            && let Some(manifest) = self.manifest
                            && let Some(builtin) = manifest.resolve_selector(&selector, name)
                            && manifest
                                .signature(builtin)
                                .is_none_or(|sig| sig.receiver.is_none())
                        {
                            self.check_literal_reference(builtin, expression.span);
                            return self.alloc_expression(
                                HirExprKind::Builtin(builtin),
                                self.native_callable_type(builtin),
                                expression.span,
                            );
                        }
                        let ty_name = format_type_for_diagnostic(self, &inner_member_ty);
                        self.error(
                            format!("type `{ty_name}` has no field or property `{name}`"),
                            expression.span,
                        );
                        return self.alloc_expression(
                            HirExprKind::Literal(HirLiteral::Unit),
                            ScriptType::Never,
                            expression.span,
                        );
                    }
                };
                ty = self.unfold_recursive_struct_type(
                    &ty,
                    owner_struct
                        .as_ref()
                        .map(|(sym, args)| (*sym, args.as_slice())),
                    expression.span,
                );
                if optional_field {
                    ty = ScriptType::Optional(Box::new(ty));
                }
                if safe {
                    ty = ScriptType::Optional(Box::new(ty));
                }
                (
                    HirExprKind::Member {
                        object,
                        member,
                        safe,
                        optional_field,
                    },
                    ty,
                )
            }
            ExprKind::TupleIndex {
                object,
                index,
                safe,
            } => {
                let direct = self.direct_callee;
                self.direct_callee = false;
                let object = self.lower_expression(object);
                self.direct_callee = direct;
                if self.expression_type(object) == &ScriptType::Never {
                    return self.alloc_expression(object.kind, ScriptType::Never, expression.span);
                }
                let object_ty = self.expression_type(object).clone();
                let (inner_ty, wrap_optional) = match object_ty {
                    ScriptType::Optional(inner) => {
                        if !*safe {
                            self.error(
                                "optional tuple access requires `?.`, `!`, or a preceding null check",
                                expression.span,
                            );
                        }
                        (*inner, *safe)
                    }
                    other => (other, *safe),
                };
                let elem_ty = match &inner_ty {
                    ScriptType::TupleOf(items) => {
                        if let Some(ty) = items.get(*index as usize) {
                            ty.clone()
                        } else {
                            self.error(
                                format!(
                                    "tuple index `{index}` is out of bounds for tuple of length {}",
                                    items.len()
                                ),
                                expression.span,
                            );
                            ScriptType::Never
                        }
                    }
                    ScriptType::Tuple => ScriptType::Any,
                    ScriptType::Any => {
                        self.error(
                            format!(
                                "cannot access tuple element `.{index}` on value of type Any; narrow with `as!`, `as?`, or `is` first"
                            ),
                            expression.span,
                        );
                        ScriptType::Never
                    }
                    ScriptType::Unit => {
                        self.error(
                            format!("tuple index `{index}` is out of bounds for unit tuple `()`"),
                            expression.span,
                        );
                        ScriptType::Never
                    }
                    ScriptType::Never => ScriptType::Never,
                    other => {
                        self.error(
                            format!(
                                "cannot access tuple element `.{index}` on non-tuple type {}",
                                format_type_for_diagnostic(self, other)
                            ),
                            expression.span,
                        );
                        ScriptType::Never
                    }
                };
                let result_ty = if wrap_optional && elem_ty != ScriptType::Never {
                    ScriptType::Optional(Box::new(elem_ty))
                } else {
                    elem_ty
                };
                (
                    HirExprKind::TupleIndex {
                        object,
                        index: *index,
                        safe: *safe,
                    },
                    result_ty,
                )
            }
            ExprKind::Elvis { value, fallback } => {
                return self.lower_elvis(value, fallback, expected_result, expression.span);
            }
            ExprKind::NonNull(value) => {
                let value = self.lower_expression(value);
                let ty = match self.expression_type(value) {
                    ScriptType::Optional(inner) => (**inner).clone(),
                    ty => ty.clone(),
                };
                (HirExprKind::NonNull(value), ty)
            }
            ExprKind::Cast { value, ty, mode } => {
                let value = self.lower_expression(value);
                if mode.is_type_test() {
                    let source = self.expression_type(value).clone();
                    let Some(target) = self.type_from_ast(ty) else {
                        return self.alloc_expression(
                            HirExprKind::Cast {
                                value,
                                target: self.arena.alloc(ScriptType::Any),
                                mode: *mode,
                            },
                            ScriptType::Bool,
                            expression.span,
                        );
                    };
                    self.validate_type_test(&source, &target, expression.span);
                    return self.alloc_expression(
                        HirExprKind::Cast {
                            value,
                            target: self.arena.alloc(target),
                            mode: *mode,
                        },
                        ScriptType::Bool,
                        expression.span,
                    );
                }
                let source = self.cast_source_type(value);
                let Some(target) = self.type_from_ast(ty) else {
                    self.error("cast refers to an unknown type", ty.span);
                    return self.alloc_expression(
                        HirExprKind::Cast {
                            value,
                            target: self.arena.alloc(ScriptType::Any),
                            mode: *mode,
                        },
                        ScriptType::Any,
                        expression.span,
                    );
                };
                if *mode == CastMode::Static
                    && matches!(target, ScriptType::Callable { .. })
                    && matches!(cast_certainty(&source, &target), CastCertainty::Always)
                {
                    // A proven function cast changes only the static view;
                    // it does not wrap or replace the closure object.
                    return self.alloc_expression(value.kind, target, expression.span);
                }
                match cast_certainty(&source, &target) {
                    CastCertainty::Impossible if *mode == CastMode::Static => self.error(
                        format!("cannot cast {source:?} to {target:?}"),
                        expression.span,
                    ),
                    CastCertainty::Runtime if *mode == CastMode::Static => self.error(
                        format!(
                            "cannot prove a cast from {source:?} to {target:?}; use `as?` for an optional result or `as!` for a runtime-checked cast"
                        ),
                        expression.span,
                    ),
                    CastCertainty::Always
                    | CastCertainty::Runtime
                    | CastCertainty::Impossible => {}
                }
                let result = if *mode == CastMode::Optional {
                    ScriptType::Optional(Box::new(target.clone()))
                } else {
                    target.clone()
                };
                (
                    HirExprKind::Cast {
                        value,
                        target: self.arena.alloc(target),
                        mode: *mode,
                    },
                    result,
                )
            }
            ExprKind::Call {
                callee: syntax_callee,
                type_arguments,
                arguments,
                trailing_block,
            } => {
                let explicit_types = type_arguments
                    .iter()
                    .filter_map(|ty| self.type_from_ast(ty))
                    .collect::<Vec<_>>();
                let intrinsic_name = flatten_selector(syntax_callee);
                if let Some(name) = intrinsic_name.as_deref() {
                    if name.starts_with("__builtin_") {
                        self.error(
                            "legacy compiler intrinsic names are not supported",
                            expression.span,
                        );
                    }
                    if crate::intrinsics::resolve(name).is_some()
                        || crate::intrinsics::resolve_binary(name).is_some()
                        || crate::intrinsics::binary(name).is_some()
                        || crate::intrinsics::auto_op(name).is_some()
                    {
                        if !self.current_function.is_some_and(|function| {
                            self.functions[function.0 as usize].compiler_intrinsics
                        }) {
                            self.error("compiler intrinsic access requires the standard-library capability; call a public standard-library function instead", expression.span);
                            return self.alloc_expression(
                                HirExprKind::Literal(HirLiteral::Unit),
                                ScriptType::Never,
                                expression.span,
                            );
                        }
                    }
                }
                if let Some(name) = intrinsic_name.as_deref()
                    && let Some(op) = crate::intrinsics::auto_op(name)
                {
                    let expected_args = match op {
                        crate::AutoOp::Default => 0,
                        crate::AutoOp::Serialize | crate::AutoOp::Deserialize => 1,
                    };
                    if arguments.len() != expected_args
                        || trailing_block.is_some()
                        || explicit_types.len() != 1
                    {
                        self.error(
                            format!(
                                "intrinsic `{name}` requires 1 type argument and {expected_args} value argument(s)"
                            ),
                            expression.span,
                        );
                        return self.alloc_expression(
                            HirExprKind::Literal(HirLiteral::Unit),
                            ScriptType::Any,
                            expression.span,
                        );
                    }
                    let target = explicit_types[0].clone();
                    let required_protocol = match op {
                        crate::AutoOp::Default => "Default",
                        crate::AutoOp::Serialize => "Serialize",
                        crate::AutoOp::Deserialize => "Deserialize",
                    };
                    if let Err(reason) =
                        satisfies_auto_protocol(&target, required_protocol, &self.current_auto_bounds)
                    {
                        self.error(reason, expression.span);
                    }
                    let value = match op {
                        crate::AutoOp::Default => None,
                        crate::AutoOp::Serialize => {
                            let arg = self.lower_expression_expected(&arguments[0].value, Some(&target));
                            self.check_assignment(&target, &self.expression_type(arg).clone(), arg.span);
                            Some(arg)
                        }
                        crate::AutoOp::Deserialize => {
                            Some(self.lower_expression_expected(&arguments[0].value, Some(&ScriptType::Any)))
                        }
                    };
                    let result_ty = match op {
                        crate::AutoOp::Default | crate::AutoOp::Deserialize => target.clone(),
                        crate::AutoOp::Serialize => ScriptType::Any,
                    };
                    let target_ref = self.arena.alloc(target);
                    return self.alloc_expression(
                        HirExprKind::AutoOp {
                            op,
                            value,
                            target: target_ref,
                        },
                        result_ty,
                        expression.span,
                    );
                }
                if let Some(name) = intrinsic_name.as_deref()
                    && let Some((op, left_parameter, right_parameter, result)) =
                        crate::intrinsics::binary(name)
                {
                    if arguments.len() != 2
                        || trailing_block.is_some()
                        || !type_arguments.is_empty()
                    {
                        self.error(
                            format!("intrinsic `{name}` requires exactly two arguments"),
                            expression.span,
                        );
                        return self.alloc_expression(
                            HirExprKind::Literal(HirLiteral::Unit),
                            ScriptType::Any,
                            expression.span,
                        );
                    }
                    let left =
                        self.lower_expression_expected(&arguments[0].value, Some(&left_parameter));
                    let right =
                        self.lower_expression_expected(&arguments[1].value, Some(&right_parameter));
                    for (operand, parameter) in [(left, &left_parameter), (right, &right_parameter)]
                    {
                        self.check_assignment(
                            parameter,
                            &self.expression_type(operand).clone(),
                            operand.span,
                        );
                    }
                    return self.alloc_expression(
                        HirExprKind::Binary { left, op, right },
                        result,
                        expression.span,
                    );
                }
                if let Some(name) = intrinsic_name.as_deref()
                    && let Some(definition) = crate::intrinsics::resolve_binary(name)
                {
                    if arguments.len() != 2
                        || trailing_block.is_some()
                        || !type_arguments.is_empty()
                    {
                        self.error(
                            format!("intrinsic `{name}` requires exactly two arguments"),
                            expression.span,
                        );
                        return self.alloc_expression(
                            HirExprKind::Literal(HirLiteral::Unit),
                            ScriptType::Any,
                            expression.span,
                        );
                    }
                    let left =
                        self.lower_expression_expected(&arguments[0].value, Some(&definition.left));
                    let right =
                        self.lower_expression_expected(&arguments[1].value, Some(&definition.right));
                    self.check_assignment(
                        &definition.left,
                        &self.expression_type(left).clone(),
                        arguments[0].span,
                    );
                    self.check_assignment(
                        &definition.right,
                        &self.expression_type(right).clone(),
                        arguments[1].span,
                    );
                    return self.alloc_expression(
                        HirExprKind::BinaryIntrinsic {
                            operation: definition.operation,
                            left,
                            right,
                        },
                        definition.result.clone(),
                        expression.span,
                    );
                }
                if let Some(name) = intrinsic_name.as_deref()
                    && let Some(definition) = crate::intrinsics::resolve(name)
                {
                    if arguments.len() != 1
                        || trailing_block.is_some()
                        || !type_arguments.is_empty()
                    {
                        self.error(
                            format!("intrinsic `{name}` requires exactly one argument"),
                            expression.span,
                        );
                        return self.alloc_expression(
                            HirExprKind::Literal(HirLiteral::Unit),
                            ScriptType::Any,
                            expression.span,
                        );
                    }
                    let argument = self.lower_expression_expected(
                        &arguments[0].value,
                        Some(&definition.parameter),
                    );
                    self.check_assignment(
                        &definition.parameter,
                        &self.expression_type(argument).clone(),
                        arguments[0].span,
                    );
                    return self.alloc_expression(
                        HirExprKind::Intrinsic {
                            operation: definition.operation,
                            argument,
                        },
                        definition.result.clone(),
                        expression.span,
                    );
                }
                if self.is_with_context_intrinsic(syntax_callee) {
                    return self.lower_with_context(
                        expression.span,
                        arguments,
                        trailing_block.as_ref(),
                        expected_result,
                    );
                }
                if matches!(&syntax_callee.kind, ExprKind::Symbol(name) if name == "some") {
                    if trailing_block.is_some() || arguments.len() != 1 {
                        self.error("`.some` expects exactly one value", expression.span);
                        return self.alloc_expression(
                            HirExprKind::Literal(HirLiteral::Null),
                            ScriptType::Optional(Box::new(ScriptType::Never)),
                            expression.span,
                        );
                    }
                    let value = self.lower_expression(&arguments[0].value);
                    let ty = ScriptType::Optional(Box::new(self.expression_type(value).clone()));
                    return self.alloc_expression(
                        HirExprKind::OptionalSome(value),
                        ty,
                        expression.span,
                    );
                }
                let desugared_implicit_callee = if let ExprKind::Ident(name) = &syntax_callee.kind
                {
                    let name_sym = self.symbol(name);
                    if self.resolve_local(name_sym).is_none()
                        && self.implicit_receiver_has_member(name, true)
                    {
                        Some(Expr {
                            kind: ExprKind::Member {
                                object: Box::new(Expr {
                                    kind: ExprKind::Ident("self".into()),
                                    span: syntax_callee.span,
                                }),
                                name: name.clone(),
                            },
                            span: syntax_callee.span,
                        })
                    } else {
                        None
                    }
                } else {
                    None
                };
                let effective_callee = desugared_implicit_callee.as_ref().unwrap_or(syntax_callee);
                let previous_direct = self.direct_callee;
                self.direct_callee = matches!(
                    effective_callee.kind,
                    ExprKind::Ident(_) | ExprKind::Member { .. }
                );
                let mut callee = self.lower_expression(effective_callee);
                self.direct_callee = previous_direct;
                let mut function = self.resolve_call_callee(effective_callee);
                if let HirExprKind::Function(id) = callee.kind {
                    function = ResolvedFunction::User(id);
                }
                let mut receiver = None;
                if let HirExprKind::Member { object, member, safe, .. } = callee.kind {
                    // Direct `.call(args)` on a closure or function pointer (`ScriptType::Callable`):
                    // unpacks `()` / `(a,)` / `(a, b, ...)` and invokes the callable directly.
                    if !safe
                        && self.symbols.resolve(member) == Some("call")
                        && matches!(self.expression_type(object), ScriptType::Callable { .. })
                    {
                        return self.lower_callable_value_dot_call(
                            expression.span,
                            object,
                            arguments,
                            trailing_block.as_ref(),
                        );
                    }
                    if let ScriptType::TypeParameter(parameter) = self.expression_type(object) {
                        let candidates = self
                            .witness_locals
                            .iter()
                            .filter(|(witness, _)| {
                                witness.parameter == *parameter && witness.method == member
                            })
                            .cloned()
                            .collect::<Vec<_>>();
                        if let [(witness, local)] = candidates.as_slice() {
                            callee = self.alloc_expression(
                                HirExprKind::Local(*local),
                                witness.signature.clone(),
                                syntax_callee.span,
                            );
                            receiver = Some(object);
                            function = ResolvedFunction::Dynamic;
                        } else if candidates.len() > 1
                            && self.symbols.resolve(member) == Some("call")
                            && arguments.len() == 1
                            && arguments[0].label.is_none()
                            && trailing_block.is_none()
                        {
                            let arg = self.lower_expression(&arguments[0].value);
                            let arg = self.committed_value(arg);
                            let arg_ty = self.expression_type(arg).clone();
                            let exact = candidates
                                .iter()
                                .filter(|(witness, _)| {
                                    matches!(
                                        &witness.signature,
                                        ScriptType::Callable { parameters, .. }
                                            if parameters.get(1) == Some(&arg_ty)
                                    )
                                })
                                .cloned()
                                .collect::<Vec<_>>();
                            let matched = if !exact.is_empty() {
                                exact
                            } else {
                                candidates
                                    .into_iter()
                                    .filter(|(witness, _)| {
                                        matches!(
                                            &witness.signature,
                                            ScriptType::Callable { parameters, .. }
                                                if parameters.get(1).is_some_and(|p| p.accepts(&arg_ty))
                                        )
                                    })
                                    .collect::<Vec<_>>()
                            };
                            if let [(witness, local)] = matched.as_slice() {
                                let call_callee = self.alloc_expression(
                                    HirExprKind::Local(*local),
                                    witness.signature.clone(),
                                    syntax_callee.span,
                                );
                                let result_ty = match &witness.signature {
                                    ScriptType::Callable { result, .. } => (**result).clone(),
                                    _ => ScriptType::Never,
                                };
                                let call_args = self.arena.alloc_slice_copy(&[
                                    HirArgument {
                                        label: None,
                                        value: object,
                                        span: object.span,
                                    },
                                    HirArgument {
                                        label: None,
                                        value: arg,
                                        span: arg.span,
                                    },
                                ]);
                                return self.alloc_expression(
                                    HirExprKind::Call {
                                        type_bindings: &[],
                                        callee: call_callee,
                                        arguments: call_args,
                                        function: ResolvedFunction::Dynamic,
                                    },
                                    result_ty,
                                    expression.span,
                                );
                            } else {
                                self.error(
                                    "ambiguous or unmatched `Callable.call` bound on generic parameter",
                                    syntax_callee.span,
                                );
                                return self.alloc_expression(
                                    HirExprKind::Literal(HirLiteral::Unit),
                                    ScriptType::Never,
                                    expression.span,
                                );
                            }
                        } else {
                            self.error("generic method requires a unique protocol bound declaring this method", syntax_callee.span);
                        }
                    }
                    // Receiver-qualified native methods do not share a global
                    // method name. Resolve using the statically known owner,
                    // including receivers produced by fluent calls.
                    if let ScriptType::Named(owner) = self.expression_type(object)
                        && let Some(manifest) = self.manifest
                        && let Some(owner_name) = self.symbols.resolve(*owner)
                        && let Some(member_name) = self.symbols.resolve(member)
                        && let Some(builtin) = manifest.resolve_selector(owner_name, member_name)
                        && manifest
                            .signature(builtin)
                            .is_some_and(|s| s.receiver.is_some())
                    {
                        function = ResolvedFunction::Builtin(builtin);
                    }
                    if self.static_methods.contains_key(&(object.ty, member)) {
                        self.error(
                            "static methods must be called on their type, not an instance",
                            syntax_callee.span,
                        );
                    }
                    if self.symbols.resolve(member) == Some("call")
                        && arguments.len() == 1
                        && arguments[0].label.is_none()
                        && trailing_block.is_none()
                        && !self.methods.contains_key(&(object.ty, member))
                        && !self.external_methods.contains_key(&(object.ty, member))
                        && self.callable_protocol_candidates(object, expression.span).len() > 1
                    {
                        return self.lower_callable_dot_call_disambiguated(
                            expression.span,
                            object,
                            &arguments[0].value,
                        );
                    }
                    let method = self.methods.get(&(object.ty, member)).copied().or_else(|| {
                        let candidates = self.protocol_methods.get(&(object.ty, member))?;
                        if candidates.len() == 1 {
                            Some(candidates[0])
                        } else {
                            None
                        }
                    });
                    if method.is_none()
                        && self
                            .protocol_methods
                            .get(&(object.ty, member))
                            .is_some_and(|methods| methods.len() > 1)
                    {
                        if self.symbols.resolve(member) == Some("call")
                            && arguments.len() == 1
                            && trailing_block.is_none()
                        {
                            return self.lower_callable_dot_call_disambiguated(
                                expression.span,
                                object,
                                &arguments[0].value,
                            );
                        }
                        let name = self.symbols.resolve(member).unwrap_or("<unknown>");
                        self.error(format!("ambiguous protocol method `{name}`; multiple protocols provide this method for the receiver"), syntax_callee.span);
                        return self.alloc_expression(
                            HirExprKind::Literal(HirLiteral::Unit),
                            ScriptType::Never,
                            expression.span,
                        );
                    }
                    if let Some(id) = method {
                        function = ResolvedFunction::User(id);
                        receiver = Some(object);
                        callee = self.alloc_expression(
                            HirExprKind::Function(id),
                            ScriptType::Function,
                            syntax_callee.span,
                        );
                    } else if let Some(symbol) =
                        self.external_methods.get(&(object.ty, member)).copied()
                    {
                        let signature = self.external_functions[&symbol].clone();
                        function = ResolvedFunction::External(symbol);
                        receiver = Some(object);
                        callee = self.alloc_expression(
                            HirExprKind::Unresolved(symbol),
                            ScriptType::Callable {
                                contexts: Vec::new(),
                                receiver: None,
                                parameters: signature.parameters.clone(),
                                result: Box::new(signature.result.clone()),
                            },
                            effective_callee.span,
                        );
                    } else if let Some(candidates) =
                        self.external_protocol_methods.get(&(object.ty, member))
                    {
                        if candidates.len() > 1 {
                            if self.symbols.resolve(member) == Some("call")
                                && arguments.len() == 1
                                && trailing_block.is_none()
                            {
                                return self.lower_callable_dot_call_disambiguated(
                                    expression.span,
                                    object,
                                    &arguments[0].value,
                                );
                            }
                            let name = self.symbols.resolve(member).unwrap_or("<unknown>");
                            self.error(format!("ambiguous protocol method `{name}`; multiple protocols provide this method for the receiver"), syntax_callee.span);
                            return self.alloc_expression(
                                HirExprKind::Literal(HirLiteral::Unit),
                                ScriptType::Never,
                                expression.span,
                            );
                        }
                        if let Some(&symbol) = candidates.first() {
                            let signature = self.external_functions[&symbol].clone();
                            function = ResolvedFunction::External(symbol);
                            receiver = Some(object);
                            callee = self.alloc_expression(
                                HirExprKind::Unresolved(symbol),
                                ScriptType::Callable {
                                    contexts: Vec::new(),
                                    receiver: None,
                                    parameters: signature.parameters.clone(),
                                    result: Box::new(signature.result.clone()),
                                },
                                effective_callee.span,
                            );
                        }
                    }
                }
                // Support calling a local receiver-lambda with method-call syntax: `b.f(args)`.
                if function == ResolvedFunction::Dynamic
                    && receiver.is_none()
                    && let ExprKind::Member { name, .. } = &effective_callee.kind
                    && let HirExprKind::Member { object, .. } = callee.kind
                {
                    let name_sym = self.symbol(name);
                    if let Some(local) = self.resolve_local(name_sym) {
                        let local_ty_id = self.locals[local.0 as usize].ty;
                        if let Some(ScriptType::Callable {
                            receiver: Some(expected_recv),
                            ..
                        }) = self.types.get(local_ty_id).cloned()
                            && expected_recv.accepts(self.expression_type(object))
                        {
                            callee = self.alloc_typed_expression(
                                HirExprKind::Local(local),
                                local_ty_id,
                                effective_callee.span,
                            );
                            receiver = Some(object);
                        }
                    }
                }
                // Support calling a receiver-lambda directly inside a matching implicit receiver scope.
                if function == ResolvedFunction::Dynamic
                    && receiver.is_none()
                    && let Some((self_local, self_ty_id)) = self.implicit_receiver
                    && let ScriptType::Callable {
                        receiver: Some(expected_recv),
                        parameters: expected_params,
                        ..
                    } = self.expression_type(callee).clone()
                    && arguments.len() + usize::from(trailing_block.is_some())
                        == expected_params.len()
                    && self
                        .types
                        .get(self_ty_id)
                        .is_some_and(|self_ty| expected_recv.accepts(self_ty))
                {
                    receiver = Some(self.alloc_typed_expression(
                        HirExprKind::Local(self_local),
                        self_ty_id,
                        effective_callee.span,
                    ));
                }
                if function == ResolvedFunction::Dynamic
                    && let ExprKind::Member { name, .. } = &effective_callee.kind
                    && let HirExprKind::Member { object, .. } = callee.kind
                    && let Some(owner) = match self.expression_type(object) {
                        ScriptType::Struct {
                            name: owner,
                            fields,
                            ..
                        } if !fields.contains_key(name) => Some(*owner),
                        ScriptType::Enum { name: owner, .. } => Some(*owner),
                        _ => None,
                    }
                {
                    let owner = self.symbols.resolve(owner).unwrap_or("<unknown>");
                    self.error(format!("unknown method `{name}` for `{owner}`; cross-module extension methods must be exported with `global fn`"), effective_callee.span);
                    return self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::Unit),
                        ScriptType::Never,
                        expression.span,
                    );
                }
                if function == ResolvedFunction::Dynamic
                    && let ExprKind::Member { name, .. } = &effective_callee.kind
                    && let HirExprKind::Member { object, .. } = callee.kind
                    && let ScriptType::Named(owner) = self.expression_type(object)
                {
                    let owner = self.symbols.resolve(*owner).unwrap_or("<unknown>");
                    if let Some(replacement) = self
                        .manifest
                        .and_then(|manifest| manifest.removed_selector(owner, name))
                    {
                        self.error(
                            format!("removed method `{owner}.{name}`; use {replacement}"),
                            effective_callee.span,
                        );
                        return self.alloc_expression(
                            HirExprKind::Literal(HirLiteral::Unit),
                            ScriptType::Never,
                            expression.span,
                        );
                    }
                    self.error(
                        format!("unknown method `{name}` for `{owner}`"),
                        effective_callee.span,
                    );
                    return self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::Unit),
                        ScriptType::Never,
                        expression.span,
                    );
                }
                // Support calling a value whose type conforms to `protocol Callable<Args>`:
                // packs 0 args -> `()`, 1 arg / trailing block -> `(arg,)`, N args -> `(a0, ..., an)`.
                if function == ResolvedFunction::Dynamic
                    && receiver.is_none()
                    && self.has_callable_protocol_impl(callee)
                {
                    if !explicit_types.is_empty() {
                        self.error(
                            "callable protocol calls do not accept explicit type arguments",
                            expression.span,
                        );
                    }
                    return self.lower_callable_protocol_call(
                        expression.span,
                        callee,
                        arguments,
                        trailing_block.as_ref(),
                        expected_result,
                    );
                }
                // Resolve the embedding contract before lowering any argument:
                // record fields and enum shorthand need its contextual types.
                let literal_signature = if let ResolvedFunction::Builtin(builtin) = function
                    && let Some(manifest) = self.manifest
                    && let Some(index) = manifest.literal_argument(builtin)
                {
                    let find_arg_at_formal = |formal_index: usize| -> Option<&crate::Argument> {
                        if let Some(meta) = manifest.authoring_metadata(builtin)
                            && let Some(pmeta) = meta.parameters.get(formal_index)
                            && let Some(found) = arguments.iter().find(|a| {
                                a.label.as_deref() == Some(pmeta.names.external_label.as_str())
                            })
                        {
                            return Some(found);
                        }
                        arguments
                            .get(formal_index)
                            .filter(|a| a.label.is_none())
                    };
                    for argument in manifest.additional_literal_arguments(builtin) {
                        if !matches!(
                            find_arg_at_formal(argument).map(|argument| &argument.value.kind),
                            Some(ExprKind::String { .. } | ExprKind::Symbol(_))
                        ) {
                            self.error(
                                format!(
                                    "argument {} requires a literal string or enum value",
                                    argument + 1
                                ),
                                expression.span,
                            );
                            return self.alloc_expression(
                                HirExprKind::Literal(HirLiteral::Unit),
                                ScriptType::Never,
                                expression.span,
                            );
                        }
                    }
                    let Some(literal) = find_arg_at_formal(index).and_then(|argument| {
                        match &argument.value.kind {
                            ExprKind::String { value: literal, .. } | ExprKind::Symbol(literal) => {
                                Some(literal)
                            }
                            _ => None,
                        }
                    }) else {
                        self.error(
                            "this native call requires a literal component string or role",
                            expression.span,
                        );
                        return self.alloc_expression(
                            HirExprKind::Literal(HirLiteral::Unit),
                            ScriptType::Never,
                            expression.span,
                        );
                    };
                    let Some(signature) = manifest.scoped_literal_signature(builtin, literal)
                    else {
                        self.error(
                            format!(
                                "no call contract for literal target `{literal}` in this source"
                            ),
                            expression.span,
                        );
                        return self.alloc_expression(
                            HirExprKind::Literal(HirLiteral::Unit),
                            ScriptType::Never,
                            expression.span,
                        );
                    };
                    if !explicit_types.is_empty() {
                        self.error(
                            "literal-dependent native calls do not accept type arguments",
                            expression.span,
                        );
                    }
                    Some(signature)
                } else {
                    None
                };
                let (paren_args, trailing_syntax) =
                    crate::call_binding::split_call_arguments(arguments, trailing_block.as_ref());
                if let Some(tsyn) = trailing_syntax {
                    let non_trailing_len = paren_args.len();
                    let base_arity = usize::from(receiver.is_some()) + non_trailing_len;
                    let direct_arity = base_arity + 1;
                    let direct_accepts = self.call_accepts_shape(
                        function,
                        callee,
                        receiver.is_some(),
                        literal_signature,
                        paren_args,
                        Some(tsyn),
                    );
                    if !direct_accepts
                        && self.call_accepts_shape(
                            function,
                            callee,
                            receiver.is_some(),
                            literal_signature,
                            paren_args,
                            None,
                        )
                    {
                        let trailing_start = tsyn.span().start;
                        let base_end = paren_args
                            .last()
                            .map(|a| a.span.end)
                            .unwrap_or_else(|| effective_callee.span.end.min(trailing_start));
                        let base_span = Span {
                            start: expression.span.start,
                            end: base_end.max(expression.span.start),
                        };
                        let base_call = self.finish_lowering_call(
                            base_span,
                            callee,
                            function,
                            receiver,
                            explicit_types,
                            literal_signature,
                            paren_args,
                            None,
                            None,
                        );
                        if self.expression_type(base_call) == &ScriptType::Never {
                            return base_call;
                        }
                        if self.has_callable_protocol_impl(base_call) {
                            let trailing_args = if trailing_block.is_some() {
                                &[][..]
                            } else {
                                &arguments[non_trailing_len..]
                            };
                            return self.lower_callable_protocol_call(
                                expression.span,
                                base_call,
                                trailing_args,
                                trailing_block.as_ref(),
                                expected_result,
                            );
                        }
                        if let Some(block) = trailing_block {
                            let _ = self.lower_trailing_closure(block, None);
                        } else if let Some(trailing_arg) = arguments.last() {
                            let _ = self.lower_expression(&trailing_arg.value);
                        }
                        self.emit_unexpected_trailing_arity_error(
                            function,
                            callee,
                            literal_signature,
                            base_arity,
                            direct_arity,
                            expression.span,
                        );
                        return self.alloc_expression(
                            HirExprKind::Literal(HirLiteral::Unit),
                            ScriptType::Never,
                            expression.span,
                        );
                    }
                }
                return self.finish_lowering_call(
                    expression.span,
                    callee,
                    function,
                    receiver,
                    explicit_types,
                    literal_signature,
                    arguments,
                    trailing_block.as_ref(),
                    expected_result,
                );
            }
            ExprKind::Tuple(values) | ExprKind::List(values) => {
                let syntax_values = values;
                let mut values = values
                    .iter()
                    .map(|value| self.lower_expression(value))
                    .collect::<Vec<_>>();
                if matches!(expression.kind, ExprKind::List(_))
                    && values
                        .iter()
                        .any(|value| self.expression_type(value) == &ScriptType::Float)
                {
                    for (syntax, value) in syntax_values.iter().zip(&mut values) {
                        if self.expression_type(value) == &ScriptType::Int {
                            *value =
                                self.lower_expression_expected(syntax, Some(&ScriptType::Float));
                            self.check_assignment(
                                &ScriptType::Float,
                                &self.expression_type(value).clone(),
                                syntax.span,
                            );
                        }
                    }
                }
                let ty = if matches!(expression.kind, ExprKind::Tuple(_)) {
                    ScriptType::TupleOf(
                        values
                            .iter()
                            .map(|value| self.expression_type(value).clone())
                            .collect(),
                    )
                } else {
                    let element = values.iter().fold(None, |element, value| {
                        let value = self.expression_type(value).clone();
                        Some(match element {
                            None => value,
                            Some(element) => join_types(element, value),
                        })
                    });
                    let element = element.unwrap_or(ScriptType::Any);
                    ScriptType::List(Box::new(element))
                };
                let values = self.arena.alloc_slice_copy(&values);
                if matches!(expression.kind, ExprKind::Tuple(_)) {
                    (HirExprKind::Tuple(values), ty)
                } else {
                    (HirExprKind::List(values), ty)
                }
            }
            ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => {
                let resolved_named =
                    if let ExprKind::TypedStructLiteral { type_name, .. } = &expression.kind {
                        self.instantiate_named_type(type_name, &[], expression.span)
                    } else {
                        None
                    };
                if let Some(ScriptType::Struct {
                    name,
                    arguments,
                    fields: expected_fields,
                    field_order,
                }) = resolved_named
                {
                    return self.lower_nominal_struct_literal(
                        name,
                        &arguments,
                        &expected_fields,
                        &field_order,
                        fields,
                        expression.span,
                    );
                }
                let type_name = match &expression.kind {
                    ExprKind::TypedStructLiteral { type_name, .. } => Some(self.symbol(type_name)),
                    _ => None,
                };
                let mut record = BTreeMap::new();
                let mut fields = fields
                    .iter()
                    .map(|field| {
                        let name = self.symbol(&field.name);
                        let value = self.lower_expression(&field.value);
                        let mut field_ty = self.expression_type(value).clone();
                        if type_name.is_some() && is_untyped_none(&field_ty) {
                            field_ty = ScriptType::Optional(Box::new(ScriptType::Any));
                        }
                        record.insert(field.name.clone(), field_ty);
                        (name, value)
                    })
                    .collect::<Vec<_>>();
                if let Some(type_sym) = type_name
                    && let Some(spec) = self.struct_constructions.get(&type_sym).cloned()
                {
                    for fspec in &spec.fields {
                        if !record.contains_key(&fspec.name)
                            && let Some(const_val) = &fspec.default
                        {
                            let target_ty = if matches!(
                                const_val,
                                crate::call_binding::ConstValue::Null
                            ) {
                                ScriptType::Optional(Box::new(ScriptType::Any))
                            } else {
                                ScriptType::Any
                            };
                            let val =
                                self.materialize_const_value(const_val, &target_ty, expression.span);
                            record.insert(fspec.name.clone(), self.expression_type(val).clone());
                            fields.push((self.symbol(&fspec.name), val));
                        }
                    }
                }
                let fields = self.arena.alloc_slice_copy(&fields);
                let ty = resolved_named.unwrap_or(ScriptType::Record(record));
                (HirExprKind::Map { type_name, fields }, ty)
            }
            ExprKind::Lambda { parameters, body } => {
                self.return_context.push(None);
                let saved_loop_depth = std::mem::replace(&mut self.loop_depth, 0);
                let saved_implicit_receiver = self.implicit_receiver.take();
                self.scopes.push(BTreeMap::new());
                let parameters = parameters
                    .iter()
                    .map(|parameter| {
                        let ty = parameter
                            .ty
                            .as_ref()
                            .and_then(|ty| self.type_from_ast(ty))
                            .unwrap_or(ScriptType::Any);
                        self.declare_local(&parameter.name, ty, false, parameter.span)
                    })
                    .collect::<Vec<_>>();
                let saved_mutable = self.enter_closure();
                let body = self.lower_statements(
                    body.statements.iter(), body.span, false, StatementPosition::InferredTail,
                );
                self.leave_closure(saved_mutable);
                self.implicit_receiver = saved_implicit_receiver;
                self.loop_depth = saved_loop_depth;
                self.return_context.pop();
                self.scopes.pop();
                let result = self.checked_callable_result(body, None);
                let signature = ScriptType::Callable {
                    contexts: Vec::new(),
                    receiver: None,
                    parameters: parameters
                        .iter()
                        .map(|id| {
                            self.types
                                .get(self.locals[id.0 as usize].ty)
                                .expect("local type exists")
                                .clone()
                        })
                        .collect(),
                    result: Box::new(result),
                };
                (
                    HirExprKind::Lambda {
                        parameters: self.arena.alloc_slice_copy(&parameters),
                        body,
                        return_value: !matches!(
                            self.closure_result(body),
                            ScriptType::Unit | ScriptType::Never
                        ),
                    },
                    signature,
                )
            }
            ExprKind::Block(block) => {
                self.return_context.push(None);
                let saved_loop_depth = std::mem::replace(&mut self.loop_depth, 0);
                let saved_implicit_receiver = self.implicit_receiver.take();
                let saved_mutable = self.enter_closure();
                let block = self.lower_statements(
                    block.statements.iter(), block.span, true, StatementPosition::InferredTail,
                );
                self.leave_closure(saved_mutable);
                self.implicit_receiver = saved_implicit_receiver;
                self.loop_depth = saved_loop_depth;
                self.return_context.pop();
                let result = self.checked_callable_result(block, None);
                (
                    HirExprKind::Block(block),
                    ScriptType::Callable {
                        contexts: Vec::new(),
                        receiver: None,
                        parameters: Vec::new(),
                        result: Box::new(result),
                    },
                )
            }
            ExprKind::Binary { left, op, right } => {
                let left_syntax = left;
                let right_syntax = right;
                let logical = matches!(op, BinaryOp::And | BinaryOp::Or);
                let text_template_colon = *op == BinaryOp::Colon
                    && strings::has_speaker_literal(left)
                    && {
                        let text_ty = self.types.intern(ScriptType::TextTemplate);
                        self.has_protocol_method(text_ty, "Colon", "colon")
                    };
                let mut left = if logical {
                    self.lower_expression_expected(left, Some(&ScriptType::Bool))
                } else if text_template_colon {
                    self.lower_expression_expected(left, Some(&ScriptType::TextTemplate))
                } else {
                    self.lower_expression(left)
                };
                if let Some((protocol, method)) = crate::intrinsics::binary_protocol(*op) {
                    let primitive = matches!(
                        self.expression_type(left),
                        ScriptType::Int
                            | ScriptType::UInt
                            | ScriptType::Float
                            | ScriptType::Duration
                            | ScriptType::String
                            | ScriptType::Bool
                    );
                    if !primitive || *op == BinaryOp::Colon {
                        let member = self.symbol(method);
                        let local_ids: Vec<HirFunctionId> = self
                            .protocol_methods
                            .get(&(left.ty, member))
                            .into_iter()
                            .flatten()
                            .copied()
                            .filter(|&id| {
                                self.symbols
                                    .resolve(self.functions[id.0 as usize].name)
                                    .and_then(Self::protocol_base_and_method)
                                    .is_some_and(|(base, m)| base == protocol && m == method)
                            })
                            .collect();
                        let ext_syms: Vec<SymbolId> = self
                            .external_protocol_methods
                            .get(&(left.ty, member))
                            .into_iter()
                            .flatten()
                            .copied()
                            .filter(|&sym| {
                                self.symbols
                                    .resolve(sym)
                                    .and_then(Self::protocol_base_and_method)
                                    .is_some_and(|(base, m)| base == protocol && m == method)
                            })
                            .collect();
                        enum BinOpCandidate {
                            Local(HirFunctionId, ScriptType),
                            External(SymbolId, ScriptType),
                        }
                        let mut candidates: Vec<BinOpCandidate> =
                            Vec::with_capacity(local_ids.len() + ext_syms.len());
                        for id in local_ids {
                            if let Some(rhs_param) =
                                self.functions[id.0 as usize].parameters.get(1).cloned()
                            {
                                candidates.push(BinOpCandidate::Local(id, rhs_param));
                            }
                        }
                        for sym in ext_syms {
                            if let Some(rhs_param) = self
                                .external_functions
                                .get(&sym)
                                .and_then(|sig| sig.parameters.get(1))
                                .cloned()
                            {
                                candidates.push(BinOpCandidate::External(sym, rhs_param));
                            }
                        }
                        if candidates.len() == 1 {
                            match candidates.pop().unwrap() {
                                BinOpCandidate::Local(function, expected) => {
                                    let right = self
                                        .lower_expression_expected(right_syntax, Some(&expected));
                                    self.check_assignment(
                                        &expected,
                                        &self.expression_type(right).clone(),
                                        right.span,
                                    );
                                    return self.accessor_call(
                                        function,
                                        &[left, right],
                                        expression.span,
                                    );
                                }
                                BinOpCandidate::External(symbol, expected) => {
                                    let signature = self.external_functions[&symbol].clone();
                                    let right = self
                                        .lower_expression_expected(right_syntax, Some(&expected));
                                    let callee = self.alloc_expression(
                                        HirExprKind::Unresolved(symbol),
                                        ScriptType::Callable {
                                            contexts: Vec::new(),
                                            receiver: None,
                                            parameters: signature.parameters.clone(),
                                            result: Box::new(signature.result.clone()),
                                        },
                                        expression.span,
                                    );
                                    let arguments = self.arena.alloc_slice_copy(&[
                                        HirArgument {
                                            label: None,
                                            value: left,
                                            span: left.span,
                                        },
                                        HirArgument {
                                            label: None,
                                            value: right,
                                            span: right.span,
                                        },
                                    ]);
                                    self.check_call(
                                        ResolvedFunction::External(symbol),
                                        callee,
                                        arguments,
                                        &[],
                                        expression.span,
                                    );
                                    return self.alloc_expression(
                                        HirExprKind::Call {
                                            type_bindings: &[],
                                            callee,
                                            arguments,
                                            function: ResolvedFunction::External(symbol),
                                        },
                                        signature.result.clone(),
                                        expression.span,
                                    );
                                }
                            }
                        } else if candidates.len() > 1 {
                            let first_rhs = match &candidates[0] {
                                BinOpCandidate::Local(_, ty) | BinOpCandidate::External(_, ty) => {
                                    ty
                                }
                            };
                            let shared_expected = candidates
                                .iter()
                                .all(|c| match c {
                                    BinOpCandidate::Local(_, ty)
                                    | BinOpCandidate::External(_, ty) => ty == first_rhs,
                                })
                                .then(|| first_rhs.clone());
                            let right = self.lower_expression_expected(
                                right_syntax,
                                shared_expected.as_ref(),
                            );
                            let right_ty = self.expression_type(right).clone();
                            let exact: Vec<usize> = candidates
                                .iter()
                                .enumerate()
                                .filter(|(_, c)| match c {
                                    BinOpCandidate::Local(_, ty)
                                    | BinOpCandidate::External(_, ty) => ty == &right_ty,
                                })
                                .map(|(i, _)| i)
                                .collect();
                            let matched: Vec<usize> = if !exact.is_empty() {
                                exact
                            } else {
                                candidates
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, c)| match c {
                                        BinOpCandidate::Local(_, ty)
                                        | BinOpCandidate::External(_, ty) => ty.accepts(&right_ty),
                                    })
                                    .map(|(i, _)| i)
                                    .collect()
                            };
                            if matched.len() == 1 {
                                match &candidates[matched[0]] {
                                    BinOpCandidate::Local(function, _) => {
                                        return self.accessor_call(
                                            *function,
                                            &[left, right],
                                            expression.span,
                                        );
                                    }
                                    BinOpCandidate::External(symbol, _) => {
                                        let symbol = *symbol;
                                        let signature = self.external_functions[&symbol].clone();
                                        let callee = self.alloc_expression(
                                            HirExprKind::Unresolved(symbol),
                                            ScriptType::Callable {
                                                contexts: Vec::new(),
                                                receiver: None,
                                                parameters: signature.parameters.clone(),
                                                result: Box::new(signature.result.clone()),
                                            },
                                            expression.span,
                                        );
                                        let arguments = self.arena.alloc_slice_copy(&[
                                            HirArgument {
                                                label: None,
                                                value: left,
                                                span: left.span,
                                            },
                                            HirArgument {
                                                label: None,
                                                value: right,
                                                span: right.span,
                                            },
                                        ]);
                                        return self.alloc_expression(
                                            HirExprKind::Call {
                                                type_bindings: &[],
                                                callee,
                                                arguments,
                                                function: ResolvedFunction::External(symbol),
                                            },
                                            signature.result.clone(),
                                            expression.span,
                                        );
                                    }
                                }
                            } else if matched.len() > 1 {
                                self.error(
                                    format!(
                                        "ambiguous `{protocol}.{method}` operator for right-hand operand of type {}",
                                        format_type_for_diagnostic(self, &right_ty)
                                    ),
                                    expression.span,
                                );
                                return self.alloc_expression(
                                    HirExprKind::Literal(HirLiteral::Unit),
                                    ScriptType::Never,
                                    expression.span,
                                );
                            } else {
                                self.error(
                                    format!(
                                        "no `{protocol}.{method}` implementation accepts right-hand operand of type {}",
                                        format_type_for_diagnostic(self, &right_ty)
                                    ),
                                    right.span,
                                );
                                return self.alloc_expression(
                                    HirExprKind::Literal(HirLiteral::Unit),
                                    ScriptType::Never,
                                    expression.span,
                                );
                            }
                        }
                    }
                }
                let (truthy, falsy) = self.condition_refinements(left_syntax);
                self.refinements.push(match op {
                    BinaryOp::And => truthy,
                    BinaryOp::Or => falsy,
                    _ => BTreeMap::new(),
                });
                let mut right = if logical {
                    self.lower_expression_expected(right, Some(&ScriptType::Bool))
                } else {
                    self.lower_expression(right)
                };
                self.refinements.pop();
                if self.expression_type(left) == &ScriptType::Duration
                    || self.expression_type(right) == &ScriptType::Duration
                {
                    let ty = duration_binary_type(
                        *op,
                        self.expression_type(left),
                        self.expression_type(right),
                    );
                    if ty.is_none() {
                        self.error(
                            format!(
                                "operator {op:?} cannot accept {:?} and {:?}",
                                self.expression_type(left),
                                self.expression_type(right)
                            ),
                            expression.span,
                        );
                    }
                    return self.alloc_expression(
                        HirExprKind::Binary {
                            left,
                            op: *op,
                            right,
                        },
                        ty.unwrap_or(ScriptType::Duration),
                        expression.span,
                    );
                }
                if matches!(op, BinaryOp::And | BinaryOp::Or) {
                    for operand in [left, right] {
                        if !ScriptType::Bool.accepts(self.expression_type(operand)) {
                            self.error(
                                format!(
                                    "logical operator expects Bool, got {:?}",
                                    self.expression_type(operand)
                                ),
                                operand.span,
                            );
                        }
                    }
                }
                if self.expression_type(left) == &ScriptType::UInt
                    && matches!(right_syntax.kind, ExprKind::Integer(_))
                {
                    right = self.lower_expression_expected(right_syntax, Some(&ScriptType::UInt));
                } else if self.expression_type(right) == &ScriptType::UInt
                    && matches!(left_syntax.kind, ExprKind::Integer(_))
                {
                    left = self.lower_expression_expected(left_syntax, Some(&ScriptType::UInt));
                }
                if self.expression_type(left) != self.expression_type(right)
                    && matches!(
                        self.expression_type(left),
                        ScriptType::Int | ScriptType::UInt
                    )
                    && matches!(
                        self.expression_type(right),
                        ScriptType::Int | ScriptType::UInt
                    )
                {
                    self.error(
                        "Int and UInt require an explicit conversion before use together",
                        expression.span,
                    );
                }
                if self.expression_type(left) == &ScriptType::Float
                    && self.expression_type(right) == &ScriptType::Int
                {
                    right = self.lower_expression_expected(right_syntax, Some(&ScriptType::Float));
                    self.check_assignment(
                        &ScriptType::Float,
                        &self.expression_type(right).clone(),
                        right.span,
                    );
                } else if self.expression_type(right) == &ScriptType::Float
                    && self.expression_type(left) == &ScriptType::Int
                {
                    left = self.lower_expression_expected(left_syntax, Some(&ScriptType::Float));
                    self.check_assignment(
                        &ScriptType::Float,
                        &self.expression_type(left).clone(),
                        left.span,
                    );
                }
                if matches!(
                    op,
                    BinaryOp::Add
                        | BinaryOp::Subtract
                        | BinaryOp::Multiply
                        | BinaryOp::Divide
                        | BinaryOp::Remainder
                ) {
                    let left_type = self.expression_type(left);
                    let right_type = self.expression_type(right);
                    let strings = *op == BinaryOp::Add
                        && left_type == &ScriptType::String
                        && right_type == &ScriptType::String;
                    let numeric = |ty: &ScriptType| {
                        matches!(
                            ty,
                            ScriptType::Int
                                | ScriptType::UInt
                                | ScriptType::Float
                                | ScriptType::Never
                        )
                    };
                    if !strings && !(numeric(left_type) && numeric(right_type)) {
                        self.error(
                            format!("arithmetic operator {op:?} cannot accept {left_type:?} and {right_type:?}; use numeric operands, or String + String for concatenation (convert other values explicitly with toString())"),
                            expression.span,
                        );
                    }
                }
                if matches!(
                    op,
                    BinaryOp::Less
                        | BinaryOp::LessEqual
                        | BinaryOp::Greater
                        | BinaryOp::GreaterEqual
                ) {
                    for operand in [left, right] {
                        if !matches!(
                            self.expression_type(operand),
                            ScriptType::Int
                                | ScriptType::UInt
                                | ScriptType::Float
                                | ScriptType::Never
                        ) {
                            self.error(
                                format!(
                                    "ordered comparison expects Int or Float, got {:?}",
                                    self.expression_type(operand)
                                ),
                                operand.span,
                            );
                        }
                    }
                }
                if matches!(op, BinaryOp::Equal | BinaryOp::NotEqual) {
                    let left_type = self.expression_type(left);
                    let right_type = self.expression_type(right);
                    if left_type != &ScriptType::Any
                        && right_type != &ScriptType::Any
                        && !left_type.accepts(right_type)
                        && !right_type.accepts(left_type)
                    {
                        self.error(format!("equality requires compatible operand types, got {left_type:?} and {right_type:?}"), expression.span);
                    }
                }
                if let Some(builtin) = self.manifest.and_then(|manifest| {
                    manifest.resolve_operator(match op {
                        crate::BinaryOp::Colon => ":",
                        _ => "",
                    })
                }) {
                    let arguments = self.arena.alloc_slice_copy(&[
                        HirArgument {
                            label: None,
                            value: left,
                            span: left.span,
                        },
                        HirArgument {
                            label: None,
                            value: right,
                            span: right.span,
                        },
                    ]);
                    let callee = self.alloc_expression(
                        HirExprKind::Builtin(builtin),
                        ScriptType::Any,
                        expression.span,
                    );
                    let result = self.call_result(
                        ResolvedFunction::Builtin(builtin),
                        callee,
                        arguments,
                        &[],
                    );
                    return self.alloc_expression(
                        HirExprKind::Call {
                            type_bindings: &[],
                            callee,
                            arguments,
                            function: ResolvedFunction::Builtin(builtin),
                        },
                        result,
                        expression.span,
                    );
                }
                if let Some((protocol, method)) = crate::intrinsics::binary_protocol(*op) {
                    let rhs_ty = self.expression_type(right).clone();
                    if let Some(function) =
                        self.find_local_protocol_method(left.ty, protocol, method, Some(&rhs_ty))
                    {
                        let expected = self.functions[function.0 as usize].parameters[1].clone();
                        self.check_assignment(
                            &expected,
                            &self.expression_type(right).clone(),
                            right.span,
                        );
                        return self.accessor_call(function, &[left, right], expression.span);
                    }
                    if let Some(symbol) =
                        self.find_external_protocol_method(left.ty, protocol, method, Some(&rhs_ty))
                    {
                        let expected = self.external_functions[&symbol].parameters[1].clone();
                        self.check_assignment(
                            &expected,
                            &self.expression_type(right).clone(),
                            right.span,
                        );
                        return self.external_accessor_call(
                            symbol,
                            &[left, right],
                            expression.span,
                        );
                    }
                }
                let ty = binary_type(*op, self.expression_type(left), self.expression_type(right));
                (
                    HirExprKind::Binary {
                        left,
                        op: *op,
                        right,
                    },
                    ty,
                )
            }
        };
        self.alloc_expression(kind, ty, expression.span)
    }

    /// Lowers expressions whose abbreviated static member is determined by
    /// the surrounding parameter type. For example, when `width` expects
    /// `Length`, `.pct(50)` is resolved as `Length.pct(50)`.
    /// This keeps selector syntax concise without making static member names
    fn protocol_base_and_method<'a>(full_name: &'a str) -> Option<(&'a str, &'a str)> {
        let rest = full_name
            .split_once("::protocol#")
            .map(|(_, rest)| rest)
            .or_else(|| full_name.strip_prefix("protocol#"))?;
        let (proto, member) = rest.split_once('#')?;
        let base = proto.split_once('<').map_or(proto, |(base, _)| base);
        Some((base, member))
    }

    fn has_local_protocol_method(&mut self, owner: TypeId, protocol: &str, method: &str) -> bool {
        let member = self.symbol(method);
        self.protocol_methods
            .get(&(owner, member))
            .is_some_and(|ids| {
                ids.iter().any(|&id| {
                    self.symbols
                        .resolve(self.functions[id.0 as usize].name)
                        .and_then(Self::protocol_base_and_method)
                        .is_some_and(|(base, m)| base == protocol && m == method)
                })
            })
    }

    fn has_protocol_method(&mut self, owner: TypeId, protocol: &str, method: &str) -> bool {
        if self.has_local_protocol_method(owner, protocol, method) {
            return true;
        }
        let member = self.symbol(method);
        self.external_protocol_methods
            .get(&(owner, member))
            .is_some_and(|syms| {
                syms.iter().any(|&sym| {
                    self.symbols
                        .resolve(sym)
                        .and_then(Self::protocol_base_and_method)
                        .is_some_and(|(base, m)| base == protocol && m == method)
                })
            })
    }

    fn find_local_protocol_method(
        &mut self,
        owner: TypeId,
        protocol: &str,
        method: &str,
        rhs_ty: Option<&ScriptType>,
    ) -> Option<HirFunctionId> {
        let member = self.symbol(method);
        let ids: Vec<HirFunctionId> = self
            .protocol_methods
            .get(&(owner, member))?
            .iter()
            .copied()
            .filter(|&id| {
                self.symbols
                    .resolve(self.functions[id.0 as usize].name)
                    .and_then(Self::protocol_base_and_method)
                    .is_some_and(|(base, m)| base == protocol && m == method)
            })
            .collect();
        if ids.is_empty() {
            return None;
        }
        if ids.len() == 1 {
            return Some(ids[0]);
        }
        if let Some(rhs) = rhs_ty {
            if let Some(&exact) = ids
                .iter()
                .find(|&&id| self.functions[id.0 as usize].parameters.get(1) == Some(rhs))
            {
                return Some(exact);
            }
            if let Some(&accepted) = ids.iter().find(|&&id| {
                self.functions[id.0 as usize]
                    .parameters
                    .get(1)
                    .is_some_and(|expected| expected.accepts(rhs))
            }) {
                return Some(accepted);
            }
        }
        Some(ids[0])
    }

    fn find_external_protocol_method(
        &mut self,
        owner: TypeId,
        protocol: &str,
        method: &str,
        rhs_ty: Option<&ScriptType>,
    ) -> Option<SymbolId> {
        let member = self.symbol(method);
        let syms: Vec<SymbolId> = self
            .external_protocol_methods
            .get(&(owner, member))?
            .iter()
            .copied()
            .filter(|&sym| {
                self.symbols
                    .resolve(sym)
                    .and_then(Self::protocol_base_and_method)
                    .is_some_and(|(base, m)| base == protocol && m == method)
            })
            .collect();
        if syms.is_empty() {
            return None;
        }
        if syms.len() == 1 {
            return Some(syms[0]);
        }
        if let Some(rhs) = rhs_ty {
            if let Some(&exact) = syms.iter().find(|&&sym| {
                self.external_functions
                    .get(&sym)
                    .and_then(|sig| sig.parameters.get(1))
                    == Some(rhs)
            }) {
                return Some(exact);
            }
            if let Some(&accepted) = syms.iter().find(|&&sym| {
                self.external_functions
                    .get(&sym)
                    .and_then(|sig| sig.parameters.get(1))
                    .is_some_and(|expected| expected.accepts(rhs))
            }) {
                return Some(accepted);
            }
        }
        Some(syms[0])
    }

    fn callable_protocol_candidates(
        &mut self,
        value: &'hir HirExpr<'hir>,
        span: Span,
    ) -> Vec<(ResolvedFunction, &'hir HirExpr<'hir>, ScriptType, ScriptType)> {
        let value_ty = self.expression_type(value).clone();
        if matches!(
            value_ty,
            ScriptType::Callable { .. }
                | ScriptType::Function
                | ScriptType::Any
                | ScriptType::Never
        ) {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let ScriptType::TypeParameter(parameter) = &value_ty {
            let candidates: Vec<(FunctionWitness, HirLocalId)> = self
                .witness_locals
                .iter()
                .filter(|(witness, _)| {
                    witness.parameter == *parameter
                        && witness.protocol == "Callable"
                        && self.symbols.resolve(witness.method) == Some("call")
                })
                .cloned()
                .collect();
            for (witness, local) in candidates {
                if let ScriptType::Callable {
                    parameters, result, ..
                } = &witness.signature
                    && parameters.len() == 2
                {
                    let callee = self.alloc_expression(
                        HirExprKind::Local(local),
                        witness.signature.clone(),
                        span,
                    );
                    out.push((
                        ResolvedFunction::Dynamic,
                        callee,
                        parameters[1].clone(),
                        (**result).clone(),
                    ));
                }
            }
            return out;
        }
        let call_sym = self.symbol("call");
        if let Some(ids) = self.protocol_methods.get(&(value.ty, call_sym)).cloned() {
            for id in ids {
                let is_callable = self
                    .symbols
                    .resolve(self.functions[id.0 as usize].name)
                    .and_then(Self::protocol_base_and_method)
                    .is_some_and(|(base, m)| base == "Callable" && m == "call");
                if !is_callable {
                    continue;
                }
                let params = &self.functions[id.0 as usize].parameters;
                if params.len() == 2 {
                    let args_ty = params[1].clone();
                    let result_ty = self.functions[id.0 as usize].result.clone();
                    let callee = self.alloc_expression(
                        HirExprKind::Function(id),
                        ScriptType::Function,
                        span,
                    );
                    out.push((ResolvedFunction::User(id), callee, args_ty, result_ty));
                }
            }
        }
        if let Some(syms) = self
            .external_protocol_methods
            .get(&(value.ty, call_sym))
            .cloned()
        {
            for sym in syms {
                let is_callable = self
                    .symbols
                    .resolve(sym)
                    .and_then(Self::protocol_base_and_method)
                    .is_some_and(|(base, m)| base == "Callable" && m == "call");
                if !is_callable {
                    continue;
                }
                let Some(sig) = self.external_functions.get(&sym).cloned() else {
                    continue;
                };
                if sig.parameters.len() == 2 {
                    let args_ty = sig.parameters[1].clone();
                    let result_ty = sig.result.clone();
                    let callee = self.alloc_expression(
                        HirExprKind::Unresolved(sym),
                        ScriptType::Callable {
                            contexts: Vec::new(),
                            receiver: None,
                            parameters: sig.parameters.clone(),
                            result: Box::new(sig.result.clone()),
                        },
                        span,
                    );
                    out.push((ResolvedFunction::External(sym), callee, args_ty, result_ty));
                }
            }
        }
        out
    }

    fn has_callable_protocol_impl(&mut self, value: &'hir HirExpr<'hir>) -> bool {
        !self.callable_protocol_candidates(value, value.span).is_empty()
    }

    fn tuple_args_arity(args_ty: &ScriptType) -> Option<usize> {
        match args_ty {
            ScriptType::Unit => Some(0),
            ScriptType::TupleOf(items) => Some(items.len()),
            _ => None,
        }
    }

    fn lower_callable_protocol_call(
        &mut self,
        call_span: Span,
        receiver_val: &'hir HirExpr<'hir>,
        arguments: &[crate::Argument],
        trailing_block: Option<&crate::Block>,
        _expected_result: Option<&ScriptType>,
    ) -> &'hir HirExpr<'hir> {
        for arg in arguments {
            if arg.label.is_some() {
                self.error(
                    "labeled arguments are not supported on `Callable` protocol calls",
                    arg.span,
                );
            }
        }
        let all_candidates = self.callable_protocol_candidates(receiver_val, call_span);
        let argc = arguments.len() + usize::from(trailing_block.is_some());
        let arity_matches: Vec<_> = all_candidates
            .iter()
            .filter(|(_, _, args_ty, _)| Self::tuple_args_arity(args_ty) == Some(argc))
            .cloned()
            .collect();
        if arity_matches.is_empty() {
            // Still lower arguments so inner errors are surfaced.
            for arg in arguments {
                let _ = self.lower_expression(&arg.value);
            }
            if let Some(block) = trailing_block {
                let _ = self.lower_trailing_closure(block, None);
            }
            let expected_desc = all_candidates
                .iter()
                .map(|(_, _, args_ty, _)| format_type_for_diagnostic(self, args_ty))
                .collect::<Vec<_>>()
                .join(" or ");
            self.error(
                format!(
                    "no `Callable` implementation accepts {argc} argument(s); expected packed arguments of type {expected_desc}"
                ),
                call_span,
            );
            return self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Unit),
                ScriptType::Never,
                call_span,
            );
        }

        // Determine per-element expected types when all matching-arity candidates agree
        // (always true when `arity_matches.len() == 1`).
        let expected_elems: Vec<Option<ScriptType>> = (0..argc)
            .map(|i| {
                let mut agreed: Option<ScriptType> = None;
                for (_, _, args_ty, _) in &arity_matches {
                    let elem = match args_ty {
                        ScriptType::TupleOf(items) => items.get(i).cloned(),
                        _ => None,
                    }?;
                    if let Some(prev) = &agreed {
                        if prev != &elem {
                            return None;
                        }
                    } else {
                        agreed = Some(elem);
                    }
                }
                agreed
            })
            .collect();

        let mut lowered_elems: Vec<&'hir HirExpr<'hir>> = Vec::with_capacity(argc);
        for (i, arg) in arguments.iter().enumerate() {
            let expected = expected_elems.get(i).and_then(Option::as_ref);
            let direct = self.direct_callee;
            self.direct_callee = false;
            let lowered = self.lower_expression_expected(&arg.value, expected);
            self.direct_callee = direct;
            lowered_elems.push(self.committed_value(lowered));
        }
        if let Some(block) = trailing_block {
            let expected = expected_elems.get(arguments.len()).and_then(Option::as_ref);
            let direct = self.direct_callee;
            self.direct_callee = false;
            let closure = self.lower_trailing_closure(block, expected);
            self.direct_callee = direct;
            lowered_elems.push(closure);
        }

        let (packed_expr, packed_ty) = if argc == 0 {
            (
                self.alloc_expression(
                    HirExprKind::Literal(HirLiteral::Unit),
                    ScriptType::Unit,
                    call_span,
                ),
                ScriptType::Unit,
            )
        } else {
            let elem_types: Vec<ScriptType> = lowered_elems
                .iter()
                .map(|e| self.expression_type(e).clone())
                .collect();
            let tuple_ty = ScriptType::TupleOf(elem_types);
            let tuple_expr = self.alloc_expression(
                HirExprKind::Tuple(self.arena.alloc_slice_copy(&lowered_elems)),
                tuple_ty.clone(),
                call_span,
            );
            (tuple_expr, tuple_ty)
        };

        let chosen = if arity_matches.len() == 1 {
            let candidate = arity_matches[0].clone();
            self.check_assignment(&candidate.2, &packed_ty, call_span);
            candidate
        } else {
            let exact: Vec<_> = arity_matches
                .iter()
                .filter(|(_, _, args_ty, _)| args_ty == &packed_ty)
                .cloned()
                .collect();
            let accepted: Vec<_> = if !exact.is_empty() {
                exact
            } else {
                arity_matches
                    .iter()
                    .filter(|(_, _, args_ty, _)| args_ty.accepts(&packed_ty))
                    .cloned()
                    .collect()
            };
            if accepted.len() == 1 {
                accepted[0].clone()
            } else if accepted.len() > 1 {
                self.error(
                    format!(
                        "ambiguous `Callable` call for arguments {}",
                        format_type_for_diagnostic(self, &packed_ty)
                    ),
                    call_span,
                );
                return self.alloc_expression(
                    HirExprKind::Literal(HirLiteral::Unit),
                    ScriptType::Never,
                    call_span,
                );
            } else {
                self.error(
                    format!(
                        "no `Callable` implementation matches arguments {}",
                        format_type_for_diagnostic(self, &packed_ty)
                    ),
                    call_span,
                );
                return self.alloc_expression(
                    HirExprKind::Literal(HirLiteral::Unit),
                    ScriptType::Never,
                    call_span,
                );
            }
        };

        let (call_fn, call_callee, _, result_ty) = chosen;
        let call_args = self.arena.alloc_slice_copy(&[
            HirArgument {
                label: None,
                value: receiver_val,
                span: receiver_val.span,
            },
            HirArgument {
                label: None,
                value: packed_expr,
                span: packed_expr.span,
            },
        ]);
        self.alloc_expression(
            HirExprKind::Call {
                type_bindings: &[],
                callee: call_callee,
                arguments: call_args,
                function: call_fn,
            },
            result_ty,
            call_span,
        )
    }

    fn lower_callable_dot_call_disambiguated(
        &mut self,
        call_span: Span,
        object: &'hir HirExpr<'hir>,
        arg_expr: &Expr,
    ) -> &'hir HirExpr<'hir> {
        let arg = self.lower_expression(arg_expr);
        let arg = self.committed_value(arg);
        let arg_ty = self.expression_type(arg).clone();
        let candidates = self.callable_protocol_candidates(object, call_span);
        let exact: Vec<_> = candidates
            .iter()
            .filter(|(_, _, args_ty, _)| args_ty == &arg_ty)
            .cloned()
            .collect();
        let accepted: Vec<_> = if !exact.is_empty() {
            exact
        } else {
            candidates
                .iter()
                .filter(|(_, _, args_ty, _)| args_ty.accepts(&arg_ty))
                .cloned()
                .collect()
        };
        if accepted.len() != 1 {
            let msg = if accepted.is_empty() {
                format!(
                    "no `Callable.call` implementation accepts {}",
                    format_type_for_diagnostic(self, &arg_ty)
                )
            } else {
                format!(
                    "ambiguous `Callable.call` for argument {}",
                    format_type_for_diagnostic(self, &arg_ty)
                )
            };
            self.error(msg, call_span);
            return self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Unit),
                ScriptType::Never,
                call_span,
            );
        }
        let (call_fn, call_callee, _, result_ty) = accepted[0].clone();
        let call_args = self.arena.alloc_slice_copy(&[
            HirArgument {
                label: None,
                value: object,
                span: object.span,
            },
            HirArgument {
                label: None,
                value: arg,
                span: arg.span,
            },
        ]);
        self.alloc_expression(
            HirExprKind::Call {
                type_bindings: &[],
                callee: call_callee,
                arguments: call_args,
                function: call_fn,
            },
            result_ty,
            call_span,
        )
    }

    /// Lowers `f.call(args)` on a closure or function pointer (`ScriptType::Callable`).
    fn lower_callable_value_dot_call(
        &mut self,
        call_span: Span,
        callee_obj: &'hir HirExpr<'hir>,
        arguments: &[crate::Argument],
        trailing_block: Option<&crate::Block>,
    ) -> &'hir HirExpr<'hir> {
        let ScriptType::Callable {
            contexts: fn_contexts,
            receiver: fn_recv,
            parameters: fn_params,
            result: fn_result,
        } = self.expression_type(callee_obj).clone()
        else {
            unreachable!("checked ScriptType::Callable");
        };
        if !fn_contexts.is_empty() {
            self.error(
                "context-bearing callables do not implement `Callable.call`; call the function value directly inside a matching context scope",
                call_span,
            );
            return self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Unit),
                ScriptType::Never,
                call_span,
            );
        }
        if arguments.len() != 1 || trailing_block.is_some() || arguments[0].label.is_some() {
            self.error(
                "`Callable.call` expects exactly 1 packed tuple argument (or `()` for 0 parameters)",
                call_span,
            );
            return self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Unit),
                ScriptType::Never,
                call_span,
            );
        }
        let mut all_params = Vec::with_capacity(usize::from(fn_recv.is_some()) + fn_params.len());
        if let Some(r) = fn_recv {
            all_params.push(*r);
        }
        all_params.extend(fn_params);
        let expected_args_ty = if all_params.is_empty() {
            ScriptType::Unit
        } else {
            ScriptType::TupleOf(all_params.clone())
        };
        let direct = self.direct_callee;
        self.direct_callee = false;
        let packed_arg = self.lower_expression_expected(&arguments[0].value, Some(&expected_args_ty));
        self.direct_callee = direct;
        let packed_arg = self.committed_value(packed_arg);
        self.check_assignment(
            &expected_args_ty,
            &self.expression_type(packed_arg).clone(),
            packed_arg.span,
        );
        let result_ty = *fn_result;
        if all_params.is_empty() {
            if matches!(packed_arg.kind, HirExprKind::Literal(HirLiteral::Unit)) {
                return self.alloc_expression(
                    HirExprKind::Call {
                        type_bindings: &[],
                        callee: callee_obj,
                        arguments: &[],
                        function: ResolvedFunction::Dynamic,
                    },
                    result_ty,
                    call_span,
                );
            }
            // Preserve left-to-right evaluation order: evaluate callee before packed argument.
            let fn_ty = self.expression_type(callee_obj).clone();
            let fn_local = self.declare_hidden_local(fn_ty, callee_obj.span);
            let fn_ty_id = self.locals[fn_local.0 as usize].ty;
            let fn_bind = self.arena.alloc(HirStmt {
                kind: HirStmtKind::Let {
                    local: fn_local,
                    value: callee_obj,
                    commit: None,
                },
                span: callee_obj.span,
            });
            let fn_ref = self.alloc_typed_expression(
                HirExprKind::Local(fn_local),
                fn_ty_id,
                callee_obj.span,
            );
            let call = self.alloc_expression(
                HirExprKind::Call {
                    type_bindings: &[],
                    callee: fn_ref,
                    arguments: &[],
                    function: ResolvedFunction::Dynamic,
                },
                result_ty.clone(),
                call_span,
            );
            let stmts = self.arena.alloc_slice_copy(&[
                fn_bind,
                self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Expr(packed_arg),
                    span: packed_arg.span,
                }),
                self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Expr(call),
                    span: call_span,
                }),
            ]);
            let block = self.arena.alloc(HirBlock {
                statements: stmts,
                span: call_span,
            });
            return self.alloc_inline_block(block, result_ty, call_span);
        }
        // Fast path: tuple literal with matching arity forwards elements directly without allocation.
        if let HirExprKind::Tuple(elems) = packed_arg.kind
            && elems.len() == all_params.len()
        {
            let call_args: Vec<HirArgument<'hir>> = elems
                .iter()
                .map(|&e| HirArgument {
                    label: None,
                    value: e,
                    span: e.span,
                })
                .collect();
            return self.alloc_expression(
                HirExprKind::Call {
                    type_bindings: &[],
                    callee: callee_obj,
                    arguments: self.arena.alloc_slice_copy(&call_args),
                    function: ResolvedFunction::Dynamic,
                },
                result_ty,
                call_span,
            );
        }
        // General path: evaluate callable first, then packed tuple once, then project `.0`, `.1`, ...
        let fn_ty = self.expression_type(callee_obj).clone();
        let fn_local = self.declare_hidden_local(fn_ty, callee_obj.span);
        let fn_ty_id = self.locals[fn_local.0 as usize].ty;
        let fn_bind = self.arena.alloc(HirStmt {
            kind: HirStmtKind::Let {
                local: fn_local,
                value: callee_obj,
                commit: None,
            },
            span: callee_obj.span,
        });
        let fn_ref = self.alloc_typed_expression(
            HirExprKind::Local(fn_local),
            fn_ty_id,
            callee_obj.span,
        );
        let tmp_local = self.declare_hidden_local(expected_args_ty, packed_arg.span);
        let tmp_ty = self.locals[tmp_local.0 as usize].ty;
        let bind_stmt = self.arena.alloc(HirStmt {
            kind: HirStmtKind::Let {
                local: tmp_local,
                value: packed_arg,
                commit: None,
            },
            span: packed_arg.span,
        });
        let call_args: Vec<HirArgument<'hir>> = all_params
            .iter()
            .enumerate()
            .map(|(idx, elem_ty)| {
                let tmp_ref = self.alloc_typed_expression(
                    HirExprKind::Local(tmp_local),
                    tmp_ty,
                    call_span,
                );
                let proj = self.alloc_expression(
                    HirExprKind::TupleIndex {
                        object: tmp_ref,
                        index: idx as u32,
                        safe: false,
                    },
                    elem_ty.clone(),
                    call_span,
                );
                HirArgument {
                    label: None,
                    value: proj,
                    span: call_span,
                }
            })
            .collect();
        let call = self.alloc_expression(
            HirExprKind::Call {
                type_bindings: &[],
                callee: fn_ref,
                arguments: self.arena.alloc_slice_copy(&call_args),
                function: ResolvedFunction::Dynamic,
            },
            result_ty.clone(),
            call_span,
        );
        let call_stmt = self.arena.alloc(HirStmt {
            kind: HirStmtKind::Expr(call),
            span: call_span,
        });
        let stmts = self.arena.alloc_slice_copy(&[fn_bind, bind_stmt, call_stmt]);
        let block = self.arena.alloc(HirBlock {
            statements: stmts,
            span: call_span,
        });
        self.alloc_inline_block(block, result_ty, call_span)
    }

    pub(super) fn alloc_inline_block(
        &mut self,
        block: &'hir HirBlock<'hir>,
        result_ty: ScriptType,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let cond = self.alloc_expression(
            HirExprKind::Literal(HirLiteral::Bool(true)),
            ScriptType::Bool,
            span,
        );
        let unit = self.alloc_expression(
            HirExprKind::Literal(HirLiteral::Unit),
            ScriptType::Unit,
            span,
        );
        let never = self.alloc_expression(HirExprKind::GuardNever(unit), ScriptType::Never, span);
        let else_stmt = self.arena.alloc(HirStmt {
            kind: HirStmtKind::Expr(never),
            span,
        });
        let else_block = self.arena.alloc(HirBlock {
            statements: self.arena.alloc_slice_copy(&[else_stmt]),
            span,
        });
        self.alloc_expression(
            HirExprKind::If {
                condition: cond,
                then_block: block,
                else_block,
            },
            result_ty,
            span,
        )
    }

    /// Synthesizes a stateless witness adapter lambda `(f, args) -> R` allowing a
    /// `ScriptType::Callable` closure or function pointer to satisfy `Callable<Args>`.
    fn synthesize_callable_witness_adapter(
        &mut self,
        callable_ty: &ScriptType,
        args_ty: &ScriptType,
        all_params: &[ScriptType],
        result_ty: &ScriptType,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let f_local = self.declare_hidden_local(callable_ty.clone(), span);
        let args_local = self.declare_hidden_local(args_ty.clone(), span);
        let f_ty_id = self.locals[f_local.0 as usize].ty;
        let args_ty_id = self.locals[args_local.0 as usize].ty;
        let f_ref = self.alloc_typed_expression(HirExprKind::Local(f_local), f_ty_id, span);
        let call_args: Vec<HirArgument<'hir>> = all_params
            .iter()
            .enumerate()
            .map(|(idx, param_ty)| {
                let args_ref =
                    self.alloc_typed_expression(HirExprKind::Local(args_local), args_ty_id, span);
                let proj = self.alloc_expression(
                    HirExprKind::TupleIndex {
                        object: args_ref,
                        index: idx as u32,
                        safe: false,
                    },
                    param_ty.clone(),
                    span,
                );
                HirArgument {
                    label: None,
                    value: proj,
                    span,
                }
            })
            .collect();
        let call = self.alloc_expression(
            HirExprKind::Call {
                type_bindings: &[],
                callee: f_ref,
                arguments: self.arena.alloc_slice_copy(&call_args),
                function: ResolvedFunction::Dynamic,
            },
            result_ty.clone(),
            span,
        );
        let body_stmt = self.arena.alloc(HirStmt {
            kind: HirStmtKind::Expr(call),
            span,
        });
        let body = self.arena.alloc(HirBlock {
            statements: self.arena.alloc_slice_copy(&[body_stmt]),
            span,
        });
        let adapter_sig = ScriptType::Callable {
            contexts: Vec::new(),
            receiver: None,
            parameters: vec![callable_ty.clone(), args_ty.clone()],
            result: Box::new(result_ty.clone()),
        };
        let params = self.arena.alloc_slice_copy(&[f_local, args_local]);
        self.alloc_expression(
            HirExprKind::Lambda {
                parameters: params,
                body,
                return_value: !matches!(result_ty, ScriptType::Unit | ScriptType::Never),
            },
            adapter_sig,
            span,
        )
    }

    fn type_references_any(ty: &ScriptType, targets: &BTreeSet<SymbolId>) -> bool {
        if targets.is_empty() {
            return false;
        }
        let mut params = BTreeSet::new();
        collect_type_parameters(ty, &mut params);
        params.into_iter().any(|sym| targets.contains(&sym))
    }

    fn resolve_witness_implementation(
        &mut self,
        actual: &ScriptType,
        witness: &FunctionWitness,
        bindings: &mut BTreeMap<SymbolId, ScriptType>,
        flexible: &BTreeSet<SymbolId>,
        call_span: Span,
    ) -> Result<Option<&'hir HirExpr<'hir>>, ()> {
        let pattern_sig = self.substituted_type(&witness.signature, bindings, call_span);
        let try_unify = |candidate_sig: &ScriptType| -> Option<BTreeMap<SymbolId, ScriptType>> {
            let mut trial = BTreeMap::new();
            infer_type_argument_flexible(&pattern_sig, candidate_sig, &mut trial, Some(flexible));
            let resolved = substitute_type(&pattern_sig, &trial).ok();
            if resolved.as_ref() == Some(candidate_sig)
                || resolved
                    .as_ref()
                    .is_some_and(|r| r.accepts(candidate_sig) && candidate_sig.accepts(r))
            {
                Some(trial)
            } else {
                None
            }
        };

        if let ScriptType::TypeParameter(parameter) = actual {
            let candidates: Vec<(FunctionWitness, HirLocalId)> = self
                .witness_locals
                .iter()
                .filter(|(candidate, _)| {
                    candidate.parameter == *parameter
                        && candidate.protocol == witness.protocol
                        && candidate.method == witness.method
                })
                .cloned()
                .collect();
            let mut matches = Vec::new();
            for (candidate, local) in candidates {
                if let Some(trial) = try_unify(&candidate.signature) {
                    matches.push((local, candidate.signature, trial));
                }
            }
            return match matches.len() {
                0 => Ok(None),
                1 => {
                    let (local, sig, trial) = matches.pop().unwrap();
                    bindings.extend(trial);
                    Ok(Some(self.alloc_expression(
                        HirExprKind::Local(local),
                        sig,
                        call_span,
                    )))
                }
                _ => Err(()),
            };
        }

        // Auto-conformance of closures & function pointers (`ScriptType::Callable`) to `Callable<Args>`.
        // Context-bearing callables cannot drop their context requirements, so they do not conform.
        if witness.protocol == "Callable"
            && self.symbols.resolve(witness.method) == Some("call")
            && let ScriptType::Callable {
                contexts: fn_contexts,
                receiver: fn_recv,
                parameters: fn_params,
                result: fn_result,
            } = actual
            && fn_contexts.is_empty()
        {
            let mut all_params = Vec::with_capacity(usize::from(fn_recv.is_some()) + fn_params.len());
            if let Some(r) = fn_recv {
                all_params.push((**r).clone());
            }
            all_params.extend(fn_params.iter().cloned());
            let args_ty = if all_params.is_empty() {
                ScriptType::Unit
            } else {
                ScriptType::TupleOf(all_params.clone())
            };
            let adapter_sig = ScriptType::Callable {
                contexts: Vec::new(),
                receiver: None,
                parameters: vec![actual.clone(), args_ty.clone()],
                result: fn_result.clone(),
            };
            if let Some(trial) = try_unify(&adapter_sig) {
                bindings.extend(trial);
                return Ok(Some(self.synthesize_callable_witness_adapter(
                    actual,
                    &args_ty,
                    &all_params,
                    fn_result,
                    call_span,
                )));
            }
            return Ok(None);
        }

        enum WitnessImpl {
            Local(HirFunctionId, ScriptType, BTreeMap<SymbolId, ScriptType>),
            External(SymbolId, ScriptType, BTreeMap<SymbolId, ScriptType>),
        }
        let mut matches: Vec<WitnessImpl> = Vec::new();
        let owner = self.types.intern(actual.clone());
        let raw_method = witness.method;
        if let Some(ids) = self.protocol_methods.get(&(owner, raw_method)).cloned() {
            for id in ids {
                let matches_proto = self
                    .symbols
                    .resolve(self.functions[id.0 as usize].name)
                    .and_then(Self::protocol_base_and_method)
                    .is_some_and(|(base, _)| base == witness.protocol);
                if !matches_proto {
                    continue;
                }
                let candidate_sig = self.function_type(id);
                if let Some(trial) = try_unify(&candidate_sig) {
                    matches.push(WitnessImpl::Local(id, candidate_sig, trial));
                }
            }
        }
        if let Some(syms) = self
            .external_protocol_methods
            .get(&(owner, raw_method))
            .cloned()
        {
            for sym in syms {
                let matches_proto = self
                    .symbols
                    .resolve(sym)
                    .and_then(Self::protocol_base_and_method)
                    .is_some_and(|(base, _)| base == witness.protocol);
                if !matches_proto {
                    continue;
                }
                let Some(ext_sig) = self.external_functions.get(&sym) else {
                    continue;
                };
                let candidate_sig = ScriptType::Callable {
                    contexts: Vec::new(),
                    receiver: None,
                    parameters: ext_sig.parameters.clone(),
                    result: Box::new(ext_sig.result.clone()),
                };
                if let Some(trial) = try_unify(&candidate_sig) {
                    matches.push(WitnessImpl::External(sym, candidate_sig, trial));
                }
            }
        }
        match matches.len() {
            0 => Ok(None),
            1 => match matches.pop().unwrap() {
                WitnessImpl::Local(id, sig, trial) => {
                    bindings.extend(trial);
                    Ok(Some(self.alloc_expression(
                        HirExprKind::Function(id),
                        sig,
                        call_span,
                    )))
                }
                WitnessImpl::External(sym, sig, trial) => {
                    bindings.extend(trial);
                    Ok(Some(self.alloc_expression(
                        HirExprKind::Unresolved(sym),
                        sig,
                        call_span,
                    )))
                }
            },
            _ => Err(()),
        }
    }

    fn eval_and_check_const_default(
        &mut self,
        expr: &Expr,
        expected_ty: &ScriptType,
        report_errors: bool,
    ) -> Option<crate::call_binding::ConstValue> {
        let raw = match crate::call_binding::eval_const_default_expr(expr) {
            Ok(v) => v,
            Err(msg) => {
                if report_errors {
                    self.error(msg, expr.span);
                }
                return None;
            }
        };
        match self.coerce_const_value(raw, expected_ty) {
            Ok(coerced) => Some(coerced),
            Err(msg) => {
                if report_errors {
                    self.error(msg, expr.span);
                }
                None
            }
        }
    }

    fn coerce_const_value(
        &mut self,
        value: crate::call_binding::ConstValue,
        expected_ty: &ScriptType,
    ) -> Result<crate::call_binding::ConstValue, String> {
        use crate::call_binding::{AuthoringFloat, ConstValue};
        if let ScriptType::Optional(inner) = expected_ty {
            return match value {
                ConstValue::Null => Ok(ConstValue::Null),
                ConstValue::EnumUnit(ref name) if name == "none" => Ok(ConstValue::Null),
                other => self.coerce_const_value(other, inner),
            };
        }
        if let ScriptType::Union(arms) = expected_ty {
            for arm in arms {
                if let Ok(coerced) = self.coerce_const_value(value.clone(), arm) {
                    return Ok(coerced);
                }
            }
            return Err(format!(
                "default value does not match expected union type `{expected_ty:?}`"
            ));
        }
        match (expected_ty, value) {
            (ScriptType::Any, ConstValue::EnumUnit(_)) => Err(
                "unit enum default `.variant` requires a concrete enum or `Symbol` parameter type"
                    .into(),
            ),
            (ScriptType::Any, other) if !matches!(other, ConstValue::Null) => Ok(other),
            (ScriptType::Unit, ConstValue::Unit) => Ok(ConstValue::Unit),
            (ScriptType::Bool, ConstValue::Bool(v)) => Ok(ConstValue::Bool(v)),
            (ScriptType::Int, ConstValue::Int(v)) => Ok(ConstValue::Int(v)),
            (ScriptType::UInt, ConstValue::UInt(v)) => Ok(ConstValue::UInt(v)),
            (ScriptType::UInt, ConstValue::Int(v)) if v >= 0 => Ok(ConstValue::UInt(v as u64)),
            (ScriptType::Float, ConstValue::Float(v)) => Ok(ConstValue::Float(v)),
            (ScriptType::Float, ConstValue::Int(v)) if v.unsigned_abs() <= (1u64 << 53) => {
                AuthoringFloat::new(v as f64)
                    .map(ConstValue::Float)
                    .ok_or_else(|| "floating-point default value must be finite".into())
            }
            (ScriptType::Float, ConstValue::UInt(v)) if v <= (1u64 << 53) => {
                AuthoringFloat::new(v as f64)
                    .map(ConstValue::Float)
                    .ok_or_else(|| "floating-point default value must be finite".into())
            }
            (ScriptType::Duration, ConstValue::Duration(v)) => Ok(ConstValue::Duration(v)),
            (ScriptType::String | ScriptType::TextTemplate, ConstValue::String(v)) => {
                Ok(ConstValue::String(v))
            }
            (ScriptType::Symbol, ConstValue::EnumUnit(v)) => Ok(ConstValue::EnumUnit(v)),
            (expected @ ScriptType::Enum { .. }, ConstValue::EnumUnit(variant_name)) => {
                let Some((enum_sym, variants)) = self.enum_shape(expected) else {
                    return Err(format!(
                        "default value `.{variant_name}` does not match `{expected:?}`"
                    ));
                };
                let Some(payload) = variants.get(&variant_name) else {
                    let enum_name = self.symbols.resolve(enum_sym).unwrap_or("<enum>");
                    return Err(format!(
                        "enum `{enum_name}` has no variant `{variant_name}`"
                    ));
                };
                if !payload.is_empty() {
                    return Err(format!(
                        "enum variant `.{variant_name}` requires {} payload argument(s) and cannot be used as a unit constant default",
                        payload.len()
                    ));
                }
                Ok(ConstValue::EnumUnit(variant_name))
            }
            (ScriptType::Named(owner), ConstValue::EnumUnit(member_name)) => {
                if self
                    .manifest
                    .and_then(|m| m.resolve_getter_for(*owner, &member_name))
                    .is_some()
                {
                    return Ok(ConstValue::EnumUnit(member_name));
                }
                if let Some(schema) = self.native_enum_schemas.get(owner).copied() {
                    let cloned = schema.clone();
                    return self.coerce_const_value(ConstValue::EnumUnit(member_name), &cloned);
                }
                let owner_name = self.symbols.resolve(*owner).unwrap_or("<type>");
                Err(format!(
                    "type `{owner_name}` has no unit constant `.{member_name}`"
                ))
            }
            (ScriptType::TupleOf(elem_types), ConstValue::Tuple(items))
                if elem_types.len() == items.len() =>
            {
                let mut out = Vec::with_capacity(items.len());
                for (item, elem_ty) in items.into_iter().zip(elem_types) {
                    out.push(self.coerce_const_value(item, elem_ty)?);
                }
                Ok(ConstValue::Tuple(out))
            }
            (_, ConstValue::Null) => Err(format!(
                "`null` default value requires an Optional (`T?`) type, got `{expected_ty:?}`"
            )),
            (_, other) => Err(format!(
                "default value `{other:?}` does not match expected type `{expected_ty:?}`"
            )),
        }
    }

    fn materialize_const_value(
        &mut self,
        value: &crate::call_binding::ConstValue,
        expected: &ScriptType,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        use crate::call_binding::ConstValue;
        if let ScriptType::Optional(inner) = expected {
            if matches!(value, ConstValue::Null)
                || matches!(value, ConstValue::EnumUnit(s) if s == "none")
            {
                return self.alloc_expression(
                    HirExprKind::Literal(HirLiteral::Null),
                    expected.clone(),
                    span,
                );
            }
            let inner_expr = self.materialize_const_value(value, inner, span);
            return self.alloc_expression(
                HirExprKind::OptionalSome(inner_expr),
                expected.clone(),
                span,
            );
        }
        if let ScriptType::Union(arms) = expected {
            for arm in arms {
                if self.coerce_const_value(value.clone(), arm).is_ok() {
                    return self.materialize_const_value(value, arm, span);
                }
            }
        }
        match value {
            ConstValue::Unit => {
                self.alloc_expression(HirExprKind::Literal(HirLiteral::Unit), ScriptType::Unit, span)
            }
            ConstValue::Null => {
                self.alloc_expression(HirExprKind::Literal(HirLiteral::Null), expected.clone(), span)
            }
            ConstValue::Bool(b) => self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Bool(*b)),
                ScriptType::Bool,
                span,
            ),
            ConstValue::Int(i) => {
                if expected == &ScriptType::Float {
                    self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::Number {
                            value: *i as f64,
                            unit: NumberUnit::Scalar,
                        }),
                        ScriptType::Float,
                        span,
                    )
                } else if expected == &ScriptType::UInt && *i >= 0 {
                    self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::UInt(*i as u64)),
                        ScriptType::UInt,
                        span,
                    )
                } else {
                    self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::Int(*i)),
                        ScriptType::Int,
                        span,
                    )
                }
            }
            ConstValue::UInt(u) => {
                if expected == &ScriptType::Float {
                    self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::Number {
                            value: *u as f64,
                            unit: NumberUnit::Scalar,
                        }),
                        ScriptType::Float,
                        span,
                    )
                } else {
                    self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::UInt(*u)),
                        ScriptType::UInt,
                        span,
                    )
                }
            }
            ConstValue::Float(f) => self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Number {
                    value: f.get(),
                    unit: NumberUnit::Scalar,
                }),
                ScriptType::Float,
                span,
            ),
            ConstValue::Duration(d) => self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Duration(*d)),
                ScriptType::Duration,
                span,
            ),
            ConstValue::String(s) => {
                let allocated = self.arena.alloc_str(s);
                if expected == &ScriptType::TextTemplate {
                    self.alloc_expression(
                        HirExprKind::TextTemplate {
                            source: allocated,
                            id: None,
                            captures: &[],
                        },
                        ScriptType::TextTemplate,
                        span,
                    )
                } else {
                    self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::String(allocated)),
                        ScriptType::String,
                        span,
                    )
                }
            }
            ConstValue::EnumUnit(variant_name) => {
                if let Some((enum_sym, _)) = self.enum_shape(expected) {
                    let variant_sym = self.symbol(variant_name);
                    return self.alloc_expression(
                        HirExprKind::Variant {
                            type_name: enum_sym,
                            variant: variant_sym,
                            values: &[],
                        },
                        expected.clone(),
                        span,
                    );
                }
                if let ScriptType::Named(owner) = expected {
                    if let Some(member) = self
                        .manifest
                        .and_then(|m| m.resolve_getter_for(*owner, variant_name))
                    {
                        let builtin = member.builtin;
                        let sym = self.symbol(variant_name);
                        let callee = self.alloc_expression(
                            HirExprKind::Symbol(sym),
                            ScriptType::Symbol,
                            span,
                        );
                        let result =
                            self.call_result(ResolvedFunction::Builtin(builtin), callee, &[], &[]);
                        return self.alloc_expression(
                            HirExprKind::Call {
                                type_bindings: &[],
                                callee,
                                arguments: &[],
                                function: ResolvedFunction::Builtin(builtin),
                            },
                            result,
                            span,
                        );
                    }
                    if let Some(schema) = self.native_enum_schemas.get(owner).copied() {
                        let cloned = schema.clone();
                        return self.materialize_const_value(value, &cloned, span);
                    }
                }
                let sym = self.symbol(variant_name);
                self.alloc_expression(HirExprKind::Symbol(sym), ScriptType::Symbol, span)
            }
            ConstValue::Tuple(items) => {
                let elem_types: &[ScriptType] = match expected {
                    ScriptType::TupleOf(types) => types.as_slice(),
                    _ => &[],
                };
                let lowered: Vec<&'hir HirExpr<'hir>> = items
                    .iter()
                    .enumerate()
                    .map(|(idx, item)| {
                        let elem_ty = elem_types.get(idx).unwrap_or(&ScriptType::Any);
                        self.materialize_const_value(item, elem_ty, span)
                    })
                    .collect();
                let ty = ScriptType::TupleOf(
                    lowered
                        .iter()
                        .map(|e| self.expression_type(e).clone())
                        .collect(),
                );
                self.alloc_expression(
                    HirExprKind::Tuple(self.arena.alloc_slice_copy(&lowered)),
                    ty,
                    span,
                )
            }
        }
    }

    fn lower_nominal_struct_literal(
        &mut self,
        name: SymbolId,
        arguments: &[ScriptType],
        expected_fields: &BTreeMap<String, ScriptType>,
        field_order: &[String],
        syntax_fields: &[crate::MapField],
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let mut actual_fields = BTreeMap::new();
        let mut seen_explicit = BTreeSet::new();
        let mut lowered_fields = Vec::with_capacity(expected_fields.len().max(syntax_fields.len()));
        for field in syntax_fields {
            let expected_field = expected_fields
                .get(&field.name)
                .map(|ty| self.unfold_recursive_struct_type(ty, Some((name, arguments)), field.span));
            if !seen_explicit.insert(field.name.as_str()) {
                self.error(
                    format!("duplicate field `{}` in struct literal", field.name),
                    field.span,
                );
                let _ = self.lower_expression_expected(&field.value, expected_field.as_ref());
                continue;
            }
            let field_sym = self.symbol(&field.name);
            let value = self.lower_expression_expected(&field.value, expected_field.as_ref());
            actual_fields.insert(field.name.clone(), self.expression_type(value).clone());
            lowered_fields.push((field_sym, value));
        }

        let spec = self.struct_constructions.get(&name).cloned();
        for field_name in field_order {
            if actual_fields.contains_key(field_name) {
                continue;
            }
            let Some(expected_field_ty) = expected_fields.get(field_name) else {
                continue;
            };
            if let Some(default_const) = spec
                .as_ref()
                .and_then(|s| s.field_default(field_name))
                .cloned()
            {
                let field_sym = self.symbol(field_name);
                let value = self.materialize_const_value(&default_const, expected_field_ty, span);
                actual_fields.insert(field_name.clone(), expected_field_ty.clone());
                lowered_fields.push((field_sym, value));
            } else if matches!(expected_field_ty, ScriptType::Optional(_)) {
                let field_sym = self.symbol(field_name);
                let value = self.alloc_expression(
                    HirExprKind::Literal(HirLiteral::Null),
                    expected_field_ty.clone(),
                    span,
                );
                actual_fields.insert(field_name.clone(), expected_field_ty.clone());
                lowered_fields.push((field_sym, value));
            }
        }

        self.check_assignment(
            &ScriptType::Record(expected_fields.clone()),
            &ScriptType::Record(actual_fields),
            span,
        );
        let ty = ScriptType::Struct {
            name,
            arguments: arguments.to_vec(),
            fields: expected_fields.clone(),
            field_order: field_order.to_vec(),
        };
        self.alloc_expression(
            HirExprKind::Map {
                type_name: Some(name),
                fields: self.arena.alloc_slice_copy(&lowered_fields),
            },
            ty,
            span,
        )
    }

    fn build_script_call_shape(
        non_receiver_params: &[ScriptType],
        call_spec: Option<&crate::call_binding::FunctionCallSpec>,
        variadic: Option<&ScriptType>,
        allow_labels: bool,
    ) -> crate::call_binding::CallShapeSignature {
        use crate::call_binding::{CallParamSpec, CallShapeSignature, ParameterOmission};
        let trailing_opt_start = non_receiver_params
            .iter()
            .rposition(|p| !matches!(p, ScriptType::Optional(_)))
            .map_or(0, |i| i + 1);
        let params = non_receiver_params
            .iter()
            .enumerate()
            .map(|(idx, param_ty)| {
                let spec_param = call_spec.and_then(|s| s.parameters.get(idx));
                let label = if allow_labels {
                    spec_param.map(|p| p.name.clone())
                } else {
                    None
                };
                let omission = if let Some(default) = spec_param.and_then(|p| p.default.clone()) {
                    ParameterOmission::DefaultConst(default)
                } else if idx >= trailing_opt_start && matches!(param_ty, ScriptType::Optional(_)) {
                    ParameterOmission::ImplicitNone
                } else {
                    ParameterOmission::Required
                };
                CallParamSpec {
                    label,
                    omission,
                    accepts_trailing_callable: Self::type_can_accept_callable(param_ty),
                }
            })
            .collect();
        CallShapeSignature {
            params,
            is_variadic: variadic.is_some(),
            variadic_accepts_callable: variadic.is_some_and(Self::type_can_accept_callable),
            allow_labels,
        }
    }

    fn build_native_call_shape(
        sig: &crate::FunctionSignature,
        param_meta: Option<&[crate::runtime::NativeParamAuthoringMeta]>,
    ) -> crate::call_binding::CallShapeSignature {
        use crate::call_binding::{CallParamSpec, CallShapeSignature, ParameterOmission};
        let trailing_opt_start = sig
            .parameters
            .iter()
            .rposition(|p| !matches!(p, ScriptType::Optional(_)))
            .map_or(0, |i| i + 1);
        let params = sig
            .parameters
            .iter()
            .enumerate()
            .map(|(idx, param_ty)| {
                let meta = param_meta.and_then(|list| list.get(idx));
                let label = meta
                    .map(|m| m.names.external_label.clone())
                    .filter(|s| !s.is_empty());
                let omission = if let Some(default) = meta.and_then(|m| m.default_value.clone()) {
                    ParameterOmission::DefaultConst(default)
                } else if idx >= trailing_opt_start && matches!(param_ty, ScriptType::Optional(_)) {
                    ParameterOmission::NativeOmission
                } else {
                    ParameterOmission::Required
                };
                CallParamSpec {
                    label,
                    omission,
                    accepts_trailing_callable: Self::type_can_accept_callable(param_ty),
                }
            })
            .collect();
        CallShapeSignature {
            params,
            is_variadic: sig.variadic.is_some(),
            variadic_accepts_callable: sig
                .variadic
                .as_ref()
                .is_some_and(Self::type_can_accept_callable),
            allow_labels: true,
        }
    }

    fn single_call_shape_signature(
        &self,
        function: ResolvedFunction,
        callee: &'hir HirExpr<'hir>,
        has_receiver_arg: bool,
        literal_signature: Option<&crate::FunctionSignature>,
    ) -> Option<crate::call_binding::CallShapeSignature> {
        if let Some(sig) = literal_signature {
            let meta = match function {
                ResolvedFunction::Builtin(id) => self
                    .manifest
                    .and_then(|m| m.authoring_metadata(id))
                    .map(|m| m.parameters.as_slice()),
                _ => None,
            };
            return Some(Self::build_native_call_shape(sig, meta));
        }
        match function {
            ResolvedFunction::Builtin(builtin) => {
                let manifest = self.manifest?;
                let sig = manifest.signature(builtin)?;
                let meta = manifest
                    .authoring_metadata(builtin)
                    .map(|m| m.parameters.as_slice());
                Some(Self::build_native_call_shape(sig, meta))
            }
            ResolvedFunction::User(id) => {
                let decl = self.functions.get(id.0 as usize)?;
                let skip = usize::from(has_receiver_arg && decl.has_self);
                let non_recv = decl.parameters.get(skip..).unwrap_or(&[]);
                let spec = (skip == usize::from(decl.has_self)).then_some(decl.call_spec.as_ref());
                let ctx_count = spec.map_or(0, |s| s.context_count as usize);
                if ctx_count > 0 {
                    let normal_params = non_recv.get(ctx_count..).unwrap_or(&[]);
                    let normal_spec = spec.map(|s| crate::call_binding::FunctionCallSpec {
                        parameters: s.parameters.get(ctx_count..).unwrap_or(&[]).to_vec(),
                        context_count: 0,
                    });
                    Some(Self::build_script_call_shape(
                        normal_params,
                        normal_spec.as_ref(),
                        None,
                        true,
                    ))
                } else {
                    Some(Self::build_script_call_shape(non_recv, spec, None, true))
                }
            }
            ResolvedFunction::External(symbol) => {
                if let Some(sig) = self.external_functions.get(&symbol) {
                    let is_recv_fn = self.external_receiver_functions.contains(&symbol);
                    let skip = usize::from(has_receiver_arg && is_recv_fn);
                    let non_recv = sig.parameters.get(skip..).unwrap_or(&[]);
                    let spec = (skip == usize::from(is_recv_fn))
                        .then(|| self.external_call_specs.get(&symbol).map(Arc::as_ref))
                        .flatten();
                    let ctx_count = spec.map_or(0, |s| s.context_count as usize);
                    if ctx_count > 0 {
                        let normal_params = non_recv.get(ctx_count..).unwrap_or(&[]);
                        let normal_spec = spec.map(|s| crate::call_binding::FunctionCallSpec {
                            parameters: s.parameters.get(ctx_count..).unwrap_or(&[]).to_vec(),
                            context_count: 0,
                        });
                        return Some(Self::build_script_call_shape(
                            normal_params,
                            normal_spec.as_ref(),
                            sig.variadic.as_ref(),
                            true,
                        ));
                    }
                    return Some(Self::build_script_call_shape(
                        non_recv,
                        spec,
                        sig.variadic.as_ref(),
                        true,
                    ));
                }
                if let ScriptType::Callable {
                    receiver: expected_recv,
                    parameters,
                    ..
                } = self.expression_type(callee)
                {
                    let mut full = Vec::with_capacity(
                        usize::from(expected_recv.is_some()) + parameters.len(),
                    );
                    if let Some(recv) = expected_recv {
                        full.push((**recv).clone());
                    }
                    full.extend(parameters.iter().cloned());
                    let skip = usize::from(has_receiver_arg).min(full.len());
                    return Some(Self::build_script_call_shape(&full[skip..], None, None, false));
                }
                None
            }
            ResolvedFunction::Dynamic => {
                if let ScriptType::Callable {
                    receiver: expected_recv,
                    parameters,
                    ..
                } = self.expression_type(callee)
                {
                    let mut full = Vec::with_capacity(
                        usize::from(expected_recv.is_some()) + parameters.len(),
                    );
                    if let Some(recv) = expected_recv {
                        full.push((**recv).clone());
                    }
                    full.extend(parameters.iter().cloned());
                    let skip = usize::from(has_receiver_arg).min(full.len());
                    Some(Self::build_script_call_shape(&full[skip..], None, None, false))
                } else {
                    None
                }
            }
        }
    }

    fn call_accepts_shape(
        &self,
        function: ResolvedFunction,
        callee: &'hir HirExpr<'hir>,
        has_receiver_arg: bool,
        literal_signature: Option<&crate::FunctionSignature>,
        paren_args: &[crate::Argument],
        trailing: Option<crate::call_binding::TrailingSyntax>,
    ) -> bool {
        let Some(shape) =
            self.single_call_shape_signature(function, callee, has_receiver_arg, literal_signature)
        else {
            return true;
        };
        if let Some((_, ctx_names, _, _)) =
            self.call_context_info(function, callee, has_receiver_arg)
        {
            let filtered: Vec<crate::Argument> = paren_args
                .iter()
                .filter(|arg| {
                    !arg.label.as_deref().is_some_and(|label| {
                        ctx_names
                            .iter()
                            .any(|name| name.as_deref() == Some(label))
                    })
                })
                .cloned()
                .collect();
            return crate::call_binding::bind_call_shape(&shape, &filtered, trailing).is_ok();
        }
        crate::call_binding::bind_call_shape(&shape, paren_args, trailing).is_ok()
    }

    fn emit_call_error_with_hint(&mut self, function: ResolvedFunction, message: String, span: Span) {
        let hint = match function {
            ResolvedFunction::Builtin(builtin) => self
                .manifest
                .and_then(|manifest| manifest.migration_hint(builtin)),
            _ => self.receiver_migration_hint(function),
        };
        let full = match hint {
            Some(h) => format!("{message}; {h}"),
            None => message,
        };
        self.error(full, span);
    }

    fn type_can_accept_callable(ty: &ScriptType) -> bool {
        match ty {
            ScriptType::Callable { .. }
            | ScriptType::Function
            | ScriptType::Any
            | ScriptType::TypeParameter(_) => true,
            ScriptType::Optional(inner) => Self::type_can_accept_callable(inner),
            ScriptType::Union(arms) => arms.iter().any(Self::type_can_accept_callable),
            _ => false,
        }
    }

    fn emit_unexpected_trailing_arity_error(
        &mut self,
        function: ResolvedFunction,
        callee: &'hir HirExpr<'hir>,
        literal_signature: Option<&crate::FunctionSignature>,
        base_arity: usize,
        direct_arity: usize,
        span: Span,
    ) {
        if let Some(sig) = literal_signature {
            self.error(
                format!(
                    "function expects {} arguments, got {direct_arity}",
                    sig.parameters.len()
                ),
                span,
            );
            return;
        }
        match function {
            ResolvedFunction::Builtin(builtin) => {
                if let Some(manifest) = self.manifest {
                    if let Some(signature) = manifest.signature(builtin) {
                        let required = signature
                            .parameters
                            .iter()
                            .rposition(|p| !matches!(p, ScriptType::Optional(_)))
                            .map_or(0, |index| index + 1);
                        let maximum = signature.variadic.as_ref().map_or_else(
                            || signature.parameters.len().to_string(),
                            |_| "unbounded".into(),
                        );
                        self.error(
                            format!(
                                "function expects {required} to {maximum} arguments, got {direct_arity}"
                            ),
                            span,
                        );
                        return;
                    }
                }
            }
            ResolvedFunction::User(id) => {
                if let Some(decl) = self.functions.get(id.0 as usize) {
                    self.error(
                        format!(
                            "function expects {} arguments, got {direct_arity}",
                            decl.parameters.len()
                        ),
                        span,
                    );
                    return;
                }
            }
            ResolvedFunction::External(symbol) => {
                if let Some(sig) = self.external_functions.get(&symbol) {
                    self.error(
                        format!(
                            "function expects {} arguments, got {direct_arity}",
                            sig.parameters.len()
                        ),
                        span,
                    );
                    return;
                }
            }
            ResolvedFunction::Dynamic => {
                if let ScriptType::Callable {
                    receiver,
                    parameters,
                    ..
                } = self.expression_type(callee)
                {
                    let expected_len = usize::from(receiver.is_some()) + parameters.len();
                    self.error(
                        format!("function expects {expected_len} arguments, got {direct_arity}"),
                        span,
                    );
                    return;
                }
            }
        }
        self.error(
            format!("function expects {base_arity} arguments, got {direct_arity}"),
            span,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_lowering_call(
        &mut self,
        call_span: Span,
        callee: &'hir HirExpr<'hir>,
        function: ResolvedFunction,
        receiver: Option<&'hir HirExpr<'hir>>,
        mut explicit_types: Vec<ScriptType>,
        literal_signature: Option<&crate::FunctionSignature>,
        arguments: &[crate::Argument],
        trailing_block: Option<&crate::Block>,
        expected_result: Option<&ScriptType>,
    ) -> &'hir HirExpr<'hir> {
        let mut expected_result_subs = BTreeMap::new();
        let mut unwrapped_expected_result = None;
        if literal_signature.is_none()
            && explicit_types.is_empty()
            && let Some(expected) = expected_result
            && let Some((type_parameters, _, result)) = self.generic_signature(function)
            && !type_parameters.is_empty()
        {
            let expected = match expected {
                ScriptType::Union(arms) => {
                    let mut plain = arms.iter().filter(|arm| {
                        !matches!(arm, ScriptType::Callable { contexts, receiver: None, parameters, .. } if contexts.is_empty() && parameters.is_empty())
                    });
                    match (plain.next(), plain.next()) {
                        (Some(single), None)
                            if arms.iter().any(|arm| {
                                matches!(arm, ScriptType::Callable { contexts, receiver: None, parameters, result } if contexts.is_empty() && parameters.is_empty() && result.as_ref() == single)
                            }) =>
                        {
                            single
                        }
                        _ => expected,
                    }
                }
                _ => expected,
            };
            unwrapped_expected_result = Some(expected);
            if *expected != ScriptType::Any {
                infer_type_argument(&result, expected, &mut expected_result_subs);
                let user_type_parameters: Vec<SymbolId> = type_parameters
                    .iter()
                    .copied()
                    .filter(|param| {
                        !self
                            .symbols
                            .resolve(*param)
                            .is_some_and(|name| name.starts_with("assoc#"))
                    })
                    .collect();
                if !user_type_parameters.is_empty()
                    && let Some(types) = user_type_parameters
                        .iter()
                        .map(|parameter| {
                            expected_result_subs
                                .get(parameter)
                                .filter(|ty| !type_contains_any(ty))
                                .cloned()
                        })
                        .collect::<Option<Vec<_>>>()
                {
                    explicit_types = types;
                }
            }
        }
        let (paren_args, trailing_syntax) =
            crate::call_binding::split_call_arguments(arguments, trailing_block);

        let (mut expected_parameters, expected_variadic) = match function {
            ResolvedFunction::Builtin(builtin) => literal_signature
                .or_else(|| {
                    self.manifest
                        .and_then(|manifest| manifest.signature(builtin))
                })
                .map(|signature| (signature.parameters.clone(), signature.variadic.clone()))
                .map_or((None, None), |(parameters, variadic)| {
                    (Some(parameters), variadic)
                }),
            ResolvedFunction::User(function) => self
                .functions
                .get(function.0 as usize)
                .map(|function| (Some(function.parameters.clone()), None))
                .unwrap_or((None, None)),
            ResolvedFunction::External(symbol) => {
                if let Some(sig) = self.external_functions.get(&symbol) {
                    (Some(sig.parameters.clone()), sig.variadic.clone())
                } else {
                    match self.expression_type(callee) {
                        ScriptType::Callable {
                            contexts,
                            receiver: expected_recv,
                            parameters,
                            ..
                        } => {
                            let mut full = Vec::with_capacity(
                                usize::from(expected_recv.is_some())
                                    + contexts.len()
                                    + parameters.len(),
                            );
                            if let Some(recv) = expected_recv {
                                full.push((**recv).clone());
                            }
                            full.extend(contexts.iter().cloned());
                            full.extend(parameters.iter().cloned());
                            (Some(full), None)
                        }
                        _ => (None, None),
                    }
                }
            }
            ResolvedFunction::Dynamic => match self.expression_type(callee) {
                ScriptType::Callable {
                    contexts,
                    receiver: expected_recv,
                    parameters,
                    ..
                } => {
                    let mut full = Vec::with_capacity(
                        usize::from(expected_recv.is_some())
                            + contexts.len()
                            + parameters.len(),
                    );
                    if let Some(recv) = expected_recv {
                        full.push((**recv).clone());
                    }
                    full.extend(contexts.iter().cloned());
                    full.extend(parameters.iter().cloned());
                    (Some(full), None)
                }
                _ => (None, None),
            },
        };
        if literal_signature.is_none()
            && !explicit_types.is_empty()
            && let Some((type_parameters, _, _)) = self.generic_signature(function)
            && let Some(parameters) = &mut expected_parameters
        {
            let substitutions = type_parameters
                .iter()
                .copied()
                .zip(explicit_types.iter().cloned())
                .collect();
            for parameter in parameters {
                *parameter = self.substituted_type(parameter, &substitutions, call_span);
            }
        }
        // Context flows left to right: the receiver and preceding
        // arguments determine the input types of subsequent closures.
        let mut contextual_bindings = if literal_signature.is_some() {
            BTreeMap::new()
        } else if let Some(recv) = receiver {
            self.infer_call_types(
                function,
                callee,
                &[HirArgument {
                    label: None,
                    value: recv,
                    span: recv.span,
                }],
            )
        } else {
            self.infer_call_types(function, callee, &[])
        };
        let mut literal_expected_subs = BTreeMap::new();
        if let Some(signature) = literal_signature {
            if let Some(expected) = expected_result.filter(|ty| **ty != ScriptType::Any) {
                infer_type_argument(&signature.result, expected, &mut literal_expected_subs);
                for (param, ty) in &literal_expected_subs {
                    if !type_contains_any(ty) {
                        contextual_bindings
                            .entry(*param)
                            .or_insert_with(|| ty.clone());
                    }
                }
            }
        } else if explicit_types.is_empty() {
            for (param, ty) in &expected_result_subs {
                if !type_contains_any(ty) {
                    contextual_bindings
                        .entry(*param)
                        .or_insert_with(|| ty.clone());
                }
            }
        }

        let call_shape = self.single_call_shape_signature(
            function,
            callee,
            receiver.is_some(),
            literal_signature,
        );
        let recv_offset = match function {
            ResolvedFunction::Builtin(_) => 0,
            _ => usize::from(receiver.is_some()),
        };

        enum SourceArgKind {
            ContextOverride(usize),
            Ordinary(usize),
            DuplicateContext,
        }
        let context_info = self.call_context_info(function, callee, receiver.is_some());
        let (
            ctx_count,
            ctx_names,
            ctx_overrides,
            ctx_override_src_pos,
            effective_paren_args,
            eff_paren_src_pos,
            source_arg_kinds,
        ): (
            usize,
            Vec<Option<String>>,
            Vec<Option<&crate::Argument>>,
            Vec<Option<usize>>,
            Vec<crate::Argument>,
            Vec<usize>,
            Vec<SourceArgKind>,
        ) = if let Some((count, names, _, _)) = &context_info {
            let mut overrides: Vec<Option<&crate::Argument>> = vec![None; *count];
            let mut override_pos: Vec<Option<usize>> = vec![None; *count];
            let mut remaining = Vec::with_capacity(paren_args.len());
            let mut remaining_pos = Vec::with_capacity(paren_args.len());
            let mut kinds = Vec::with_capacity(paren_args.len());
            for (src_pos, arg) in paren_args.iter().enumerate() {
                if let Some(label) = arg.label.as_deref()
                    && let Some(pos) = names
                        .iter()
                        .position(|n| n.as_deref() == Some(label))
                {
                    if overrides[pos].is_some() {
                        self.error(
                            format!("duplicate context argument `{label}`"),
                            arg.span,
                        );
                        kinds.push(SourceArgKind::DuplicateContext);
                    } else {
                        overrides[pos] = Some(arg);
                        override_pos[pos] = Some(src_pos);
                        kinds.push(SourceArgKind::ContextOverride(pos));
                    }
                } else {
                    let eff_idx = remaining.len();
                    remaining.push(arg.clone());
                    remaining_pos.push(src_pos);
                    kinds.push(SourceArgKind::Ordinary(eff_idx));
                }
            }
            (
                *count,
                names.clone(),
                overrides,
                override_pos,
                remaining,
                remaining_pos,
                kinds,
            )
        } else {
            let pos: Vec<usize> = (0..paren_args.len()).collect();
            let kinds: Vec<SourceArgKind> =
                (0..paren_args.len()).map(SourceArgKind::Ordinary).collect();
            (
                0,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                paren_args.to_vec(),
                pos,
                kinds,
            )
        };
        let dynamic_explicit_recv = function == ResolvedFunction::Dynamic
            && receiver.is_none()
            && ctx_count > 0
            && matches!(
                self.expression_type(callee),
                ScriptType::Callable {
                    receiver: Some(_),
                    ..
                }
            );
        let paren_args_slice: &[crate::Argument] = &effective_paren_args;

        let mut skip_post_arity_check = false;
        let mut ordered_src_pos: Vec<Option<usize>> = Vec::new();
        let mut lowered_arguments_vec: Vec<HirArgument<'hir>> = if let Some(shape) = call_shape {
            match crate::call_binding::bind_call_shape(&shape, paren_args_slice, trailing_syntax) {
                Ok(bound) => {
                    let non_recv_expected: &[ScriptType] = expected_parameters
                        .as_deref()
                        .and_then(|p| p.get(recv_offset..))
                        .unwrap_or(&[]);
                    let (ctx_expected, normal_expected_owned): (Vec<ScriptType>, Vec<ScriptType>) =
                        if dynamic_explicit_recv {
                            let recv_ty = non_recv_expected.first().cloned();
                            let ctxs = non_recv_expected
                                .get(1..1 + ctx_count)
                                .unwrap_or(&[])
                                .to_vec();
                            let mut normals = Vec::with_capacity(
                                usize::from(recv_ty.is_some())
                                    + non_recv_expected.len().saturating_sub(1 + ctx_count),
                            );
                            if let Some(r) = recv_ty {
                                normals.push(r);
                            }
                            if let Some(rest) = non_recv_expected.get(1 + ctx_count..) {
                                normals.extend_from_slice(rest);
                            }
                            (ctxs, normals)
                        } else {
                            (
                                non_recv_expected
                                    .get(..ctx_count)
                                    .unwrap_or(&[])
                                    .to_vec(),
                                non_recv_expected
                                    .get(ctx_count..)
                                    .unwrap_or(&[])
                                    .to_vec(),
                            )
                        };
                    let ctx_expected: &[ScriptType] = &ctx_expected;
                    let normal_expected: &[ScriptType] = &normal_expected_owned;

                    // Lower explicit arguments (context overrides and ordinary arguments) in exact source order.
                    let mut lowered_ctx_overrides: Vec<Option<&'hir HirExpr<'hir>>> =
                        vec![None; ctx_count];
                    let mut lowered_paren: Vec<Option<&'hir HirExpr<'hir>>> =
                        vec![None; paren_args_slice.len()];
                    for (src_pos, kind) in source_arg_kinds.iter().enumerate() {
                        match *kind {
                            SourceArgKind::ContextOverride(ctx_idx) => {
                                let arg = &paren_args[src_pos];
                                let param = ctx_expected.get(ctx_idx);
                                let expected = param.map(|ty| {
                                    self.substituted_type(ty, &contextual_bindings, arg.span)
                                });
                                let direct = self.direct_callee;
                                self.direct_callee = false;
                                let val =
                                    self.lower_expression_expected(&arg.value, expected.as_ref());
                                self.direct_callee = direct;
                                let val = self.committed_value(val);
                                if let Some(param) = param {
                                    infer_type_argument(
                                        param,
                                        self.expression_type(val),
                                        &mut contextual_bindings,
                                    );
                                }
                                lowered_ctx_overrides[ctx_idx] = Some(val);
                            }
                            SourceArgKind::Ordinary(eff_idx) => {
                                let argument = &paren_args_slice[eff_idx];
                                let formal_idx = bound.source_to_param[eff_idx].0;
                                let parameter = normal_expected
                                    .get(formal_idx)
                                    .or(expected_variadic.as_ref());
                                let expected = parameter.map(|ty| {
                                    self.substituted_type(ty, &contextual_bindings, argument.span)
                                });
                                let direct = self.direct_callee;
                                self.direct_callee = false;
                                let value = self
                                    .lower_expression_expected(&argument.value, expected.as_ref());
                                self.direct_callee = direct;
                                if let Some(parameter) = parameter {
                                    infer_type_argument(
                                        parameter,
                                        self.expression_type(value),
                                        &mut contextual_bindings,
                                    );
                                }
                                lowered_paren[eff_idx] = Some(value);
                            }
                            SourceArgKind::DuplicateContext => {}
                        }
                    }
                    let lowered_trailing = if let Some(tsyn) = trailing_syntax {
                        let ts_span = tsyn.span();
                        let raw_param = match bound.trailing {
                            Some(crate::call_binding::TrailingBinding::Param(p)) => {
                                normal_expected.get(p.0)
                            }
                            Some(crate::call_binding::TrailingBinding::Variadic(_)) => {
                                expected_variadic.as_ref()
                            }
                            None => None,
                        };
                        let expected = raw_param
                            .map(|ty| self.substituted_type(ty, &contextual_bindings, ts_span));
                        let direct = self.direct_callee;
                        self.direct_callee = false;
                        let closure = match tsyn {
                            crate::call_binding::TrailingSyntax::Block { .. } => {
                                self.lower_trailing_closure(
                                    trailing_block
                                        .expect("TrailingSyntax::Block has trailing_block"),
                                    expected.as_ref(),
                                )
                            }
                            crate::call_binding::TrailingSyntax::Lambda {
                                source_arg_index,
                                ..
                            } => self.lower_expression_expected(
                                &arguments[source_arg_index].value,
                                expected.as_ref(),
                            ),
                        };
                        self.direct_callee = direct;
                        if let Some(parameter) = raw_param {
                            infer_type_argument(
                                parameter,
                                self.expression_type(closure),
                                &mut contextual_bindings,
                            );
                        }
                        Some(closure)
                    } else {
                        None
                    };

                    let mut ordered = Vec::new();
                    if let Some(recv) = receiver {
                        ordered.push(HirArgument {
                            label: None,
                            value: recv,
                            span: recv.span,
                        });
                        ordered_src_pos.push(None);
                    }
                    // Build resolved `@:context(...)` arguments (explicit override or lexical scope resolution).
                    let mut resolved_ctx_args: Vec<(HirArgument<'hir>, Option<usize>)> =
                        Vec::with_capacity(ctx_count);
                    if let Some((_, _, _, ref fn_name)) = context_info {
                        for ctx_idx in 0..ctx_count {
                            if let Some(val) = lowered_ctx_overrides[ctx_idx] {
                                let arg_span = ctx_overrides[ctx_idx]
                                    .map_or(call_span, |a| a.span);
                                resolved_ctx_args.push((
                                    HirArgument {
                                        label: None,
                                        value: val,
                                        span: arg_span,
                                    },
                                    ctx_override_src_pos[ctx_idx],
                                ));
                            } else {
                                let raw_ty = ctx_expected
                                    .get(ctx_idx)
                                    .cloned()
                                    .unwrap_or(ScriptType::Any);
                                let resolved_expr = self.resolve_implicit_context(
                                    &raw_ty,
                                    ctx_names[ctx_idx].as_deref().unwrap_or(""),
                                    fn_name,
                                    &mut contextual_bindings,
                                    call_span,
                                );
                                resolved_ctx_args.push((
                                    HirArgument {
                                        label: None,
                                        value: resolved_expr,
                                        span: call_span,
                                    },
                                    None,
                                ));
                            }
                        }
                    }
                    if !dynamic_explicit_recv {
                        for (arg, pos) in resolved_ctx_args.drain(..) {
                            ordered.push(arg);
                            ordered_src_pos.push(pos);
                        }
                    }
                    let last_non_omitted = bound
                        .slots
                        .iter()
                        .rposition(|s| !matches!(s, crate::call_binding::BoundSlot::OmittedNative));
                    for (slot_idx, slot) in bound.slots.iter().enumerate() {
                        if dynamic_explicit_recv && slot_idx == 1 {
                            for (arg, pos) in resolved_ctx_args.drain(..) {
                                ordered.push(arg);
                                ordered_src_pos.push(pos);
                            }
                        }
                        let target_ty = normal_expected
                            .get(slot_idx)
                            .map(|ty| self.substituted_type(ty, &contextual_bindings, call_span))
                            .unwrap_or(ScriptType::Any);
                        match slot {
                            crate::call_binding::BoundSlot::Explicit {
                                source_arg_index,
                                argument_span,
                                ..
                            } => {
                                ordered.push(HirArgument {
                                    label: None,
                                    value: lowered_paren[*source_arg_index]
                                        .expect("ordinary argument was lowered"),
                                    span: *argument_span,
                                });
                                ordered_src_pos.push(Some(eff_paren_src_pos[*source_arg_index]));
                            }
                            crate::call_binding::BoundSlot::TrailingCallable { span, .. } => {
                                if let Some(closure) = lowered_trailing {
                                    ordered.push(HirArgument {
                                        label: None,
                                        value: closure,
                                        span: *span,
                                    });
                                    ordered_src_pos.push(Some(paren_args.len()));
                                }
                            }
                            crate::call_binding::BoundSlot::Defaulted { value } => {
                                let val =
                                    self.materialize_const_value(value, &target_ty, call_span);
                                ordered.push(HirArgument {
                                    label: None,
                                    value: val,
                                    span: call_span,
                                });
                                ordered_src_pos.push(None);
                            }
                            crate::call_binding::BoundSlot::ImplicitNone => {
                                let val = self.alloc_expression(
                                    HirExprKind::Literal(HirLiteral::Null),
                                    target_ty,
                                    call_span,
                                );
                                ordered.push(HirArgument {
                                    label: None,
                                    value: val,
                                    span: call_span,
                                });
                                ordered_src_pos.push(None);
                            }
                            crate::call_binding::BoundSlot::OmittedNative => {
                                if last_non_omitted.is_some_and(|last| slot_idx < last) {
                                    let val = self.alloc_expression(
                                        HirExprKind::Literal(HirLiteral::Null),
                                        target_ty,
                                        call_span,
                                    );
                                    ordered.push(HirArgument {
                                        label: None,
                                        value: val,
                                        span: call_span,
                                    });
                                    ordered_src_pos.push(None);
                                }
                            }
                        }
                    }
                    for varg in &bound.variadic_args {
                        if varg.is_trailing_callable {
                            if let Some(closure) = lowered_trailing {
                                ordered.push(HirArgument {
                                    label: None,
                                    value: closure,
                                    span: varg.argument_span,
                                });
                                ordered_src_pos.push(Some(paren_args.len()));
                            }
                        } else if let Some(src_idx) = varg.source_arg_index {
                            ordered.push(HirArgument {
                                label: None,
                                value: lowered_paren[src_idx]
                                    .expect("variadic argument was lowered"),
                                span: varg.argument_span,
                            });
                            ordered_src_pos.push(Some(eff_paren_src_pos[src_idx]));
                        }
                    }
                    if !resolved_ctx_args.is_empty() {
                        for (arg, pos) in resolved_ctx_args {
                            ordered.push(arg);
                            ordered_src_pos.push(pos);
                        }
                    }
                    ordered
                }
                Err(bind_err) => {
                    skip_post_arity_check = true;
                    let non_recv_expected: &[ScriptType] = expected_parameters
                        .as_deref()
                        .and_then(|p| p.get(recv_offset..))
                        .unwrap_or(&[]);
                    let mut fallback = Vec::new();
                    if let Some(recv) = receiver {
                        fallback.push(HirArgument {
                            label: None,
                            value: recv,
                            span: recv.span,
                        });
                    }
                    for (idx, argument) in paren_args.iter().enumerate() {
                        let expected = non_recv_expected
                            .get(idx)
                            .or(expected_variadic.as_ref())
                            .map(|ty| {
                                self.substituted_type(ty, &contextual_bindings, argument.span)
                            });
                        let direct = self.direct_callee;
                        self.direct_callee = false;
                        let value =
                            self.lower_expression_expected(&argument.value, expected.as_ref());
                        self.direct_callee = direct;
                        fallback.push(HirArgument {
                            label: None,
                            value,
                            span: argument.span,
                        });
                    }
                    if let Some(block) = trailing_block {
                        let closure = self.lower_trailing_closure(block, None);
                        fallback.push(HirArgument {
                            label: None,
                            value: closure,
                            span: block.span,
                        });
                    } else if let Some(crate::call_binding::TrailingSyntax::Lambda {
                        source_arg_index,
                        span,
                    }) = trailing_syntax
                    {
                        let closure = self.lower_expression(&arguments[source_arg_index].value);
                        fallback.push(HirArgument {
                            label: None,
                            value: closure,
                            span,
                        });
                    }
                    self.emit_call_error_with_hint(
                        function,
                        bind_err.message(),
                        bind_err.span(call_span),
                    );
                    fallback
                }
            }
        } else {
            if function == ResolvedFunction::Dynamic {
                for argument in arguments {
                    if let Some(label) = &argument.label {
                        let err = crate::call_binding::CallBindError::LabelsNotSupportedOnDynamicCall {
                            label: label.clone(),
                            span: Span {
                                start: argument.span.start,
                                end: (argument.span.start + label.len()).min(argument.span.end),
                            },
                        };
                        self.error(err.message(), err.span(argument.span));
                        skip_post_arity_check = true;
                        break;
                    }
                }
            }
            let mut untyped = arguments
                .iter()
                .enumerate()
                .map(|(index, argument)| {
                    let parameter = expected_parameters
                        .as_ref()
                        .and_then(|parameters| parameters.get(index + recv_offset))
                        .or(expected_variadic.as_ref());
                    let expected = parameter.map(|ty| {
                        self.substituted_type(ty, &contextual_bindings, argument.span)
                    });
                    let direct = self.direct_callee;
                    self.direct_callee = false;
                    let value = self.lower_expression_expected(&argument.value, expected.as_ref());
                    self.direct_callee = direct;
                    if let Some(parameter) = parameter {
                        infer_type_argument(
                            parameter,
                            self.expression_type(value),
                            &mut contextual_bindings,
                        );
                    }
                    HirArgument {
                        label: argument.label.as_deref().map(|label| self.symbol(label)),
                        value,
                        span: argument.span,
                    }
                })
                .collect::<Vec<_>>();
            if let Some(recv) = receiver {
                untyped.insert(
                    0,
                    HirArgument {
                        label: None,
                        value: recv,
                        span: recv.span,
                    },
                );
            }
            if let Some(block) = trailing_block {
                let expected = expected_parameters
                    .as_ref()
                    .and_then(|parameters| parameters.get(untyped.len()))
                    .map(|ty| self.substituted_type(ty, &contextual_bindings, block.span));
                let direct = self.direct_callee;
                self.direct_callee = false;
                let closure = self.lower_trailing_closure(block, expected.as_ref());
                self.direct_callee = direct;
                if let Some(parameter) = expected.as_ref() {
                    infer_type_argument(
                        parameter,
                        self.expression_type(closure),
                        &mut contextual_bindings,
                    );
                }
                untyped.push(HirArgument {
                    label: None,
                    value: closure,
                    span: block.span,
                });
            }
            untyped
        };

        for (param, ty) in &literal_expected_subs {
            contextual_bindings
                .entry(*param)
                .or_insert_with(|| ty.clone());
        }
        if literal_signature.is_none()
            && explicit_types.is_empty()
            && !expected_result_subs.is_empty()
            && let Some((type_parameters, parameters, result)) = self.generic_signature(function)
        {
            let user_type_parameters: Vec<SymbolId> = type_parameters
                .iter()
                .copied()
                .filter(|param| {
                    !self
                        .symbols
                        .resolve(*param)
                        .is_some_and(|name| name.starts_with("assoc#"))
                })
                .collect();
            if !user_type_parameters.is_empty() {
                let arg_bindings = self.infer_call_types(function, callee, &lowered_arguments_vec);
                let all_bound_by_args = user_type_parameters
                    .iter()
                    .all(|param| arg_bindings.contains_key(param));
                if !all_bound_by_args {
                    if let Some(types) = user_type_parameters
                        .iter()
                        .map(|param| {
                            arg_bindings
                                .get(param)
                                .or_else(|| expected_result_subs.get(param))
                                .cloned()
                        })
                        .collect::<Option<Vec<_>>>()
                    {
                        explicit_types = types;
                    }
                } else if let Some(expected) = unwrapped_expected_result {
                    let arg_result = self.substituted_type(&result, &arg_bindings, call_span);
                    if !expected.accepts(&arg_result)
                        && let Some(types) = user_type_parameters
                            .iter()
                            .map(|param| expected_result_subs.get(param).cloned())
                            .collect::<Option<Vec<_>>>()
                    {
                        let fallback_result =
                            self.substituted_type(&result, &expected_result_subs, call_span);
                        let params_accept_args = parameters.len() == lowered_arguments_vec.len()
                            && parameters.iter().zip(&lowered_arguments_vec).all(
                                |(param_ty, arg)| {
                                    let expected_param = self.substituted_type(
                                        param_ty,
                                        &expected_result_subs,
                                        arg.span,
                                    );
                                    expected_param.accepts(self.expression_type(arg.value))
                                },
                            );
                        if expected.accepts(&fallback_result) && params_accept_args {
                            explicit_types = types;
                        }
                    }
                }
            }
        }

        if !skip_post_arity_check
            && let Some(ref params) = expected_parameters
        {
            let mut preview_bindings = contextual_bindings.clone();
            if literal_signature.is_none()
                && let Some((type_parameters, _, _)) = self.generic_signature(function)
                && !type_parameters.is_empty()
            {
                if explicit_types.is_empty() {
                    for (k, v) in self.infer_call_types(function, callee, &lowered_arguments_vec) {
                        preview_bindings.entry(k).or_insert(v);
                    }
                } else {
                    for (param, ty) in type_parameters
                        .iter()
                        .copied()
                        .filter(|param| {
                            !self
                                .symbols
                                .resolve(*param)
                                .is_some_and(|name| name.starts_with("assoc#"))
                        })
                        .zip(explicit_types.iter().cloned())
                    {
                        preview_bindings.insert(param, ty);
                    }
                }
            }
            for (arg, expected_param) in lowered_arguments_vec.iter_mut().zip(params.iter()) {
                let expected_ty = self.substituted_type(expected_param, &preview_bindings, arg.span);
                arg.value = self.coerce_context_callable_order(arg.value, &expected_ty);
            }
        }

        let mut callee = callee;
        let mut eval_preamble: Vec<&'hir HirStmt<'hir>> = Vec::new();
        let needs_source_order_hoist = {
            let mut prev = None;
            ordered_src_pos.iter().flatten().any(|&pos| {
                let inverted = prev.is_some_and(|last| pos < last);
                prev = Some(pos);
                inverted
            })
        };
        if needs_source_order_hoist {
            if function == ResolvedFunction::Dynamic {
                let callee_ty = self.expression_type(callee).clone();
                let callee_local = self.declare_hidden_local(callee_ty, callee.span);
                let callee_ty_id = self.locals[callee_local.0 as usize].ty;
                eval_preamble.push(self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Let {
                        local: callee_local,
                        value: callee,
                        commit: None,
                    },
                    span: callee.span,
                }));
                callee = self.alloc_typed_expression(
                    HirExprKind::Local(callee_local),
                    callee_ty_id,
                    callee.span,
                );
            } else if let HirExprKind::Member {
                object,
                member,
                safe,
                optional_field,
            } = callee.kind
                && matches!(
                    function,
                    ResolvedFunction::Builtin(_) | ResolvedFunction::External(_)
                )
            {
                let obj_ty = self.expression_type(object).clone();
                let obj_local = self.declare_hidden_local(obj_ty, object.span);
                let obj_ty_id = self.locals[obj_local.0 as usize].ty;
                eval_preamble.push(self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Let {
                        local: obj_local,
                        value: object,
                        commit: None,
                    },
                    span: object.span,
                }));
                let obj_ref = self.alloc_typed_expression(
                    HirExprKind::Local(obj_local),
                    obj_ty_id,
                    object.span,
                );
                callee = self.alloc_typed_expression(
                    HirExprKind::Member {
                        object: obj_ref,
                        member,
                        safe,
                        optional_field,
                    },
                    callee.ty,
                    callee.span,
                );
            } else if receiver.is_some() && !lowered_arguments_vec.is_empty() {
                let recv_expr = lowered_arguments_vec[0].value;
                let recv_ty = self.expression_type(recv_expr).clone();
                let recv_local = self.declare_hidden_local(recv_ty, recv_expr.span);
                let recv_ty_id = self.locals[recv_local.0 as usize].ty;
                eval_preamble.push(self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Let {
                        local: recv_local,
                        value: recv_expr,
                        commit: None,
                    },
                    span: recv_expr.span,
                }));
                lowered_arguments_vec[0].value = self.alloc_typed_expression(
                    HirExprKind::Local(recv_local),
                    recv_ty_id,
                    recv_expr.span,
                );
            }
            let mut explicit_order: Vec<(usize, usize)> = ordered_src_pos
                .iter()
                .enumerate()
                .filter_map(|(ordered_idx, src_pos)| src_pos.map(|pos| (pos, ordered_idx)))
                .collect();
            explicit_order.sort_by_key(|&(src_pos, _)| src_pos);
            for (_, ordered_idx) in explicit_order {
                let expr = lowered_arguments_vec[ordered_idx].value;
                let expr_ty = self.expression_type(expr).clone();
                let tmp_local = self.declare_hidden_local(expr_ty, expr.span);
                let tmp_ty_id = self.locals[tmp_local.0 as usize].ty;
                eval_preamble.push(self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Let {
                        local: tmp_local,
                        value: expr,
                        commit: None,
                    },
                    span: expr.span,
                }));
                lowered_arguments_vec[ordered_idx].value = self.alloc_typed_expression(
                    HirExprKind::Local(tmp_local),
                    tmp_ty_id,
                    expr.span,
                );
            }
        }

        let arguments = self.arena.alloc_slice_copy(&lowered_arguments_vec);
        let user_has_witnesses = matches!(
            function,
            ResolvedFunction::User(id) if !self.functions[id.0 as usize].witnesses.is_empty()
        );
        let mut defer_user_arg_check = false;
        let mut defer_literal_sig_check = false;
        if skip_post_arity_check {
            // Shape error already emitted; still validate non-callable dynamic receiver if needed.
            if function == ResolvedFunction::Dynamic {
                match self.expression_type(callee) {
                    ScriptType::Any => {
                        self.error(
                            "cannot call Any; explicitly cast to a function type such as `(Int) -> Int` using `as`, `as?`, or `as!` before calling",
                            callee.span,
                        );
                    }
                    ScriptType::Callable { .. } | ScriptType::Function | ScriptType::Never => {}
                    ty => {
                        self.error(
                            format!("cannot call {ty:?}; expected a function value"),
                            callee.span,
                        );
                    }
                }
            }
        } else if let Some(ref signature) = literal_signature {
            if user_has_witnesses {
                defer_literal_sig_check = true;
            } else {
                if arguments.len() != signature.parameters.len() {
                    self.error(
                        format!(
                            "function expects {} arguments, got {}",
                            signature.parameters.len(),
                            arguments.len()
                        ),
                        call_span,
                    );
                }
                for (parameter, argument) in signature.parameters.iter().zip(arguments) {
                    let parameter =
                        self.substituted_type(parameter, &contextual_bindings, argument.span);
                    self.check_assignment(
                        &parameter,
                        &self.expression_type(argument.value).clone(),
                        argument.span,
                    );
                }
                if let Some(expected) = &signature.receiver
                    && let HirExprKind::Member { object, .. } = callee.kind
                {
                    self.check_assignment(
                        expected,
                        &self.expression_type(object).clone(),
                        object.span,
                    );
                }
            }
        } else if user_has_witnesses {
            defer_user_arg_check = true;
        } else {
            self.check_call(function, callee, arguments, &explicit_types, call_span);
        }
        let mut bindings = if literal_signature.is_some() {
            contextual_bindings.clone()
        } else if let Some((type_parameters, _, _)) = self.generic_signature(function) {
            if explicit_types.is_empty() {
                self.infer_call_types(function, callee, arguments)
            } else {
                type_parameters
                    .iter()
                    .copied()
                    .filter(|param| {
                        !self
                            .symbols
                            .resolve(*param)
                            .is_some_and(|name| name.starts_with("assoc#"))
                    })
                    .zip(explicit_types.iter().cloned())
                    .collect()
            }
        } else {
            BTreeMap::new()
        };
        if user_has_witnesses {
            let assoc_keys: Vec<SymbolId> = bindings
                .keys()
                .copied()
                .filter(|sym| {
                    self.symbols
                        .resolve(*sym)
                        .is_some_and(|name| name.starts_with("assoc#"))
                })
                .collect();
            for key in assoc_keys {
                bindings.remove(&key);
            }
        }
        let witnesses = match function {
            ResolvedFunction::User(id) => self.functions[id.0 as usize].witnesses.clone(),
            _ => Vec::new(),
        };
        let callee_type_params: Vec<SymbolId> = match function {
            ResolvedFunction::User(id) => self.functions[id.0 as usize].type_parameters.clone(),
            _ => Vec::new(),
        };
        let mut actual_arguments = arguments.to_vec();
        let mut witness_failed = false;
        for witness in witnesses {
            let Some(actual) = bindings.get(&witness.parameter).cloned() else {
                self.error(
                    "cannot infer the constrained generic argument; specify a type argument",
                    call_span,
                );
                witness_failed = true;
                continue;
            };
            let mut rigid_params = BTreeSet::new();
            for val in bindings.values() {
                collect_type_parameters(val, &mut rigid_params);
            }
            let flexible: BTreeSet<SymbolId> = callee_type_params
                .iter()
                .copied()
                .filter(|param| {
                    let is_assoc = self
                        .symbols
                        .resolve(*param)
                        .is_some_and(|name| name.starts_with("assoc#"));
                    !bindings.contains_key(param) && (is_assoc || !rigid_params.contains(param))
                })
                .collect();
            match self.resolve_witness_implementation(
                &actual,
                &witness,
                &mut bindings,
                &flexible,
                call_span,
            ) {
                Ok(Some(value)) => {
                    actual_arguments.push(HirArgument {
                        label: None,
                        value,
                        span: call_span,
                    });
                }
                Ok(None) => {
                    self.error(
                        format!(
                            "type {} does not satisfy protocol `{}` with the required method signature",
                            format_type_for_diagnostic(self, &actual),
                            witness.protocol
                        ),
                        call_span,
                    );
                    witness_failed = true;
                }
                Err(()) => {
                    self.error(
                        format!(
                            "ambiguous protocol `{}` implementation for type {}",
                            witness.protocol,
                            format_type_for_diagnostic(self, &actual)
                        ),
                        call_span,
                    );
                    witness_failed = true;
                }
            }
        }
        let unresolved_callee_assocs: BTreeSet<SymbolId> = callee_type_params
            .iter()
            .copied()
            .filter(|param| {
                self.symbols
                    .resolve(*param)
                    .is_some_and(|name| name.starts_with("assoc#"))
                    && !bindings.contains_key(param)
            })
            .collect();
        let auto_bounds: Vec<(SymbolId, String)> = match function {
            ResolvedFunction::User(id) => self.functions[id.0 as usize].auto_bounds.clone(),
            ResolvedFunction::External(symbol) => self
                .external_functions
                .get(&symbol)
                .map(|sig| sig.auto_bounds.clone())
                .unwrap_or_default(),
            ResolvedFunction::Builtin(id) => self
                .manifest
                .and_then(|m| m.signature(id))
                .map(|sig| sig.auto_bounds.clone())
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        for (parameter, protocol) in auto_bounds {
            let Some(actual) = bindings.get(&parameter) else {
                self.error(
                    format!(
                        "cannot infer generic type argument for auto protocol `{protocol}`; specify a type argument"
                    ),
                    call_span,
                );
                continue;
            };
            if let Err(reason) =
                satisfies_auto_protocol(actual, &protocol, &self.current_auto_bounds)
            {
                self.error(reason, call_span);
            }
        }
        if defer_literal_sig_check
            && let Some(ref signature) = literal_signature
        {
            if arguments.len() != signature.parameters.len() {
                self.error(
                    format!(
                        "function expects {} arguments, got {}",
                        signature.parameters.len(),
                        arguments.len()
                    ),
                    call_span,
                );
            }
            for (raw_parameter, argument) in signature.parameters.iter().zip(arguments) {
                if Self::type_references_any(raw_parameter, &unresolved_callee_assocs) {
                    if !witness_failed {
                        self.error(
                            "cannot resolve associated type for call argument",
                            argument.span,
                        );
                    }
                    continue;
                }
                let parameter = self.substituted_type(raw_parameter, &bindings, argument.span);
                self.check_assignment(
                    &parameter,
                    &self.expression_type(argument.value).clone(),
                    argument.span,
                );
            }
            if let Some(expected) = &signature.receiver
                && let HirExprKind::Member { object, .. } = callee.kind
            {
                self.check_assignment(
                    expected,
                    &self.expression_type(object).clone(),
                    object.span,
                );
            }
        } else if defer_user_arg_check
            && let ResolvedFunction::User(id) = function
            && let Some(declaration) = self.functions.get(id.0 as usize)
        {
            let parameters = declaration.parameters.clone();
            let user_generic_parameters: Vec<SymbolId> = declaration
                .type_parameters
                .iter()
                .copied()
                .filter(|param| {
                    !self
                        .symbols
                        .resolve(*param)
                        .is_some_and(|name| name.starts_with("assoc#"))
                })
                .collect();
            let mut shape_ok = true;
            if parameters.len() != arguments.len() {
                self.error(
                    format!(
                        "function expects {} arguments, got {}",
                        parameters.len(),
                        arguments.len()
                    ),
                    call_span,
                );
                shape_ok = false;
            }
            if shape_ok
                && !explicit_types.is_empty()
                && explicit_types.len() != user_generic_parameters.len()
            {
                self.error(
                    format!(
                        "generic function expects {} type arguments, got {}",
                        user_generic_parameters.len(),
                        explicit_types.len()
                    ),
                    call_span,
                );
                shape_ok = false;
            }
            if shape_ok {
                for parameter in &user_generic_parameters {
                    if !bindings.contains_key(parameter) {
                        let name = self.symbols.resolve(*parameter).unwrap_or("<unknown>");
                        self.error(
                            format!(
                                "cannot infer generic parameter `{name}` from this call; add a result type annotation, explicit type arguments, or a value whose type determines it"
                            ),
                            call_span,
                        );
                    }
                }
                for (raw_expected, actual) in parameters.iter().zip(arguments) {
                    if Self::type_references_any(raw_expected, &unresolved_callee_assocs) {
                        if !witness_failed {
                            self.error(
                                "cannot resolve associated type for call argument",
                                actual.span,
                            );
                        }
                        continue;
                    }
                    let expected = self.substituted_type(raw_expected, &bindings, actual.span);
                    if !expected.accepts(self.expression_type(actual.value)) {
                        self.error(
                            format!(
                                "argument expects {expected:?}, got {:?}",
                                self.expression_type(actual.value)
                            ),
                            actual.span,
                        );
                    }
                }
            }
        }
        let ty = if let Some(signature) = literal_signature {
            self.substituted_type(&signature.result, &bindings, call_span)
        } else if self.expression_type(callee) == &ScriptType::Never {
            ScriptType::Never
        } else if function == ResolvedFunction::Dynamic {
            match self.expression_type(callee) {
                ScriptType::Callable { result, .. } => (**result).clone(),
                ScriptType::Function => {
                    self.call_result(function, callee, arguments, &explicit_types)
                }
                _ => ScriptType::Never,
            }
        } else if let ResolvedFunction::User(id) = function {
            let result = self.functions[id.0 as usize].result.clone();
            self.substituted_type(&result, &bindings, call_span)
        } else {
            self.call_result(function, callee, arguments, &explicit_types)
        };
        let arguments = self.arena.alloc_slice_copy(&actual_arguments);
        let bindings = bindings
            .into_iter()
            .map(|(name, ty)| (name, self.types.intern(ty)))
            .collect::<Vec<_>>();
        let call_expr = self.alloc_expression(
            HirExprKind::Call {
                type_bindings: self.arena.alloc_slice_copy(&bindings),
                callee,
                arguments,
                function,
            },
            ty.clone(),
            call_span,
        );
        if eval_preamble.is_empty() {
            return call_expr;
        }
        eval_preamble.push(self.arena.alloc(HirStmt {
            kind: HirStmtKind::Expr(call_expr),
            span: call_span,
        }));
        let then_block = self.arena.alloc(HirBlock {
            statements: self.arena.alloc_slice_copy(&eval_preamble),
            span: call_span,
        });
        let cond = self.alloc_expression(
            HirExprKind::Literal(HirLiteral::Bool(true)),
            ScriptType::Bool,
            call_span,
        );
        let unit = self.alloc_expression(
            HirExprKind::Literal(HirLiteral::Unit),
            ScriptType::Unit,
            call_span,
        );
        let guard =
            self.alloc_expression(HirExprKind::GuardNever(unit), ScriptType::Never, call_span);
        let guard_stmt = self.arena.alloc(HirStmt {
            kind: HirStmtKind::Expr(guard),
            span: call_span,
        });
        let else_block = self.arena.alloc(HirBlock {
            statements: self.arena.alloc_slice_copy(&[guard_stmt]),
            span: call_span,
        });
        self.alloc_expression(
            HirExprKind::If {
                condition: cond,
                then_block,
                else_block,
            },
            ty,
            call_span,
        )
    }

    fn lower_trailing_closure(
        &mut self,
        block: &crate::Block,
        expected: Option<&ScriptType>,
    ) -> &'hir HirExpr<'hir> {
        let callable = match expected {
            Some(ScriptType::Optional(inner))
                if matches!(inner.as_ref(), ScriptType::Callable { .. }) =>
            {
                Some(inner.as_ref())
            }
            _ => expected,
        };
        if matches!(callable, Some(ScriptType::Callable { .. })) {
            return self.lower_expression_expected(
                &crate::Expr {
                    kind: ExprKind::Block(block.clone()),
                    span: block.span,
                },
                callable,
            );
        }
        self.return_context.push(None);
        let saved_loop_depth = std::mem::replace(&mut self.loop_depth, 0);
        let saved_implicit_receiver = self.implicit_receiver.take();
        let saved_mutable = self.enter_closure();
        let block = self.lower_statements(
            block.statements.iter(),
            block.span,
            true,
            StatementPosition::CommittedTail,
        );
        self.leave_closure(saved_mutable);
        self.implicit_receiver = saved_implicit_receiver;
        self.loop_depth = saved_loop_depth;
        self.return_context.pop();
        self.alloc_expression(HirExprKind::Block(block), ScriptType::Function, block.span)
    }

    fn lower_expression_expected(
        &mut self,
        expression: &Expr,
        expected: Option<&ScriptType>,
    ) -> &'hir HirExpr<'hir> {
        if !self.enter_lowering(expression.span) {
            return self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Unit),
                ScriptType::Never,
                expression.span,
            );
        }
        let result = self.lower_expression_expected_inner(expression, expected);
        let result = if let Some(expected) = expected {
            self.coerce_context_callable_order(result, expected)
        } else {
            result
        };
        self.lower_depth -= 1;
        result
    }

    fn lower_expression_expected_inner(
        &mut self,
        expression: &Expr,
        expected: Option<&ScriptType>,
    ) -> &'hir HirExpr<'hir> {
        if let Some(ScriptType::Named(sym)) = expected
            && let Some(unfolded) = self.resolve_recursive_struct_named(*sym, None, expression.span)
        {
            return self.lower_expression_expected_inner(expression, Some(&unfolded));
        }
        if let Some(ScriptType::Union(types)) = expected {
            let member = match &expression.kind {
                ExprKind::Symbol(name) => Some((name.as_str(), false)),
                ExprKind::Call { callee, .. } => match &callee.kind {
                    ExprKind::Symbol(name) => Some((name.as_str(), true)),
                    _ => None,
                },
                _ => None,
            };
            if let Some((name, called)) = member {
                // Bindings/callables defer evaluation, not ownership. Preserve
                // the established single-concrete-owner contextual conversion.
                let mut concrete = types.iter().filter(|ty| {
                    !matches!(ty, ScriptType::Callable { .. } | ScriptType::Function)
                });
                if let Some(owner) = concrete.next()
                    && concrete.next().is_none()
                {
                    return self.lower_expression_expected(expression, Some(owner));
                }
                let mut owner = None;
                let mut ambiguous = false;
                for candidate in types {
                    if self.has_contextual_member(candidate, name, called) {
                        ambiguous |= owner.is_some_and(|previous| previous != candidate);
                        owner = Some(candidate);
                    }
                }
                if let Some(owner) = owner.filter(|_| !ambiguous) {
                    return self.lower_expression_expected(expression, Some(owner));
                }
                if ambiguous {
                    self.error(
                        "contextual member has multiple union owners; qualify its type",
                        expression.span,
                    );
                }
            }
        }
        if expected == Some(&ScriptType::Symbol)
            && let ExprKind::Symbol(name) = &expression.kind
        {
            let symbol = self.symbol(name);
            return self.alloc_expression(
                HirExprKind::Symbol(symbol),
                ScriptType::Symbol,
                expression.span,
            );
        }
        if let ExprKind::Integer(value) = expression.kind {
            let literal = match expected {
                Some(ScriptType::UInt) => Some((HirLiteral::UInt(value), ScriptType::UInt)),
                Some(ScriptType::Float) => Some((
                    HirLiteral::Number {
                        value: value as f64,
                        unit: NumberUnit::Scalar,
                    },
                    ScriptType::Float,
                )),
                _ => None,
            };
            if let Some((literal, ty)) = literal {
                return self.alloc_expression(HirExprKind::Literal(literal), ty, expression.span);
            }
        }
        if let ExprKind::Elvis { value, fallback } = &expression.kind {
            return self.lower_elvis(value, fallback, expected, expression.span);
        }
        if matches!(
            expression.kind,
            ExprKind::If { .. } | ExprKind::IfLet { .. } | ExprKind::When { .. }
        ) {
            return self.lower_expression_in_context(expression, expected);
        }
        if let ExprKind::Call { callee, .. } = &expression.kind
            && self.is_with_context_intrinsic(callee)
        {
            let value = self.lower_expression_in_context(expression, expected);
            if let Some(expected @ ScriptType::Optional(inner)) = expected
                && !matches!(
                    self.expression_type(value),
                    ScriptType::Optional(_) | ScriptType::Never
                )
                && inner.accepts(self.expression_type(value))
            {
                return self.alloc_expression(
                    HirExprKind::OptionalSome(value),
                    expected.clone(),
                    expression.span,
                );
            }
            return value;
        }
        if let Some(value) = self.lower_contextual_static(expression, expected) {
            return value;
        }
        if let Some(value) = self.lower_enum_constructor(expression, expected) {
            return value;
        }
        if let ExprKind::Call { callee, .. } = &expression.kind
            && !matches!(callee.kind, ExprKind::Symbol(_))
            && {
                let function = self.resolve_call(expression);
                self.generic_signature(function)
                    .is_some_and(|(parameters, _, _)| !parameters.is_empty())
                    || matches!(&callee.kind, ExprKind::Member { name, .. } if {
                        let member_sym = self.symbol(name);
                        self.methods.iter().any(|(&(_, m), &id)| {
                            m == member_sym
                                && self
                                    .functions
                                    .get(id.0 as usize)
                                    .is_some_and(|f| !f.type_parameters.is_empty())
                        }) || self.external_methods.iter().any(|(&(_, m), &sym)| {
                            m == member_sym
                                && self
                                    .external_type_parameters
                                    .get(&sym)
                                    .is_some_and(|tps| !tps.is_empty())
                        })
                    })
            }
        {
            let value = self.lower_expression_in_context(expression, expected);
            if let Some(expected @ ScriptType::Optional(inner)) = expected
                && !matches!(
                    self.expression_type(value),
                    ScriptType::Optional(_) | ScriptType::Never
                )
                && inner.accepts(self.expression_type(value))
            {
                return self.alloc_expression(
                    HirExprKind::OptionalSome(value),
                    expected.clone(),
                    expression.span,
                );
            }
            return value;
        }
        if let Some(ScriptType::TupleOf(types)) = expected
            && let ExprKind::Tuple(values) = &expression.kind
        {
            if types.len() != values.len() {
                self.error(
                    format!(
                        "tuple expects {} elements, got {}",
                        types.len(),
                        values.len()
                    ),
                    expression.span,
                );
            }
            let values = values
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    let value = self.lower_expression_expected(value, types.get(index));
                    if let Some(expected) = types.get(index) {
                        self.check_assignment(
                            expected,
                            &self.expression_type(value).clone(),
                            value.span,
                        );
                    }
                    value
                })
                .collect::<Vec<_>>();
            return self.alloc_expression(
                HirExprKind::Tuple(self.arena.alloc_slice_copy(&values)),
                ScriptType::TupleOf(types.clone()),
                expression.span,
            );
        }
        if let Some(ScriptType::Callable {
            contexts: expected_contexts,
            receiver: expected_receiver,
            parameters: expected_parameters,
            result,
        }) = expected
        {
            let (parameters, body) = match &expression.kind {
                ExprKind::Lambda { parameters, body } => (parameters.as_slice(), body),
                ExprKind::Block(body) => (&[][..], body),
                _ => return self.lower_expression(expression),
            };
            if parameters.len() != expected_parameters.len() {
                self.error(
                    format!(
                        "closure expects {} parameters, got {}",
                        expected_parameters.len(),
                        parameters.len()
                    ),
                    expression.span,
                );
            }
            self.scopes.push(BTreeMap::new());
            let mut locals = Vec::with_capacity(
                usize::from(expected_receiver.is_some())
                    + expected_contexts.len()
                    + parameters.len(),
            );
            let next_implicit_receiver = expected_receiver.as_deref().map(|recv_ty| {
                let local = self.declare_local("self", recv_ty.clone(), false, expression.span);
                locals.push(local);
                (local, self.locals[local.0 as usize].ty)
            });
            let pushed_ctx_frame = if !expected_contexts.is_empty() {
                let mut frame = Vec::with_capacity(expected_contexts.len());
                for ctx_ty in expected_contexts {
                    let local = self.declare_hidden_local(ctx_ty.clone(), expression.span);
                    locals.push(local);
                    frame.push((ctx_ty.clone(), local));
                }
                self.context_scope.push(frame);
                true
            } else {
                false
            };
            for (index, parameter) in parameters.iter().enumerate() {
                let expected = expected_parameters
                    .get(index)
                    .cloned()
                    .unwrap_or(ScriptType::Any);
                let ty = parameter
                    .ty
                    .as_ref()
                    .and_then(|ty| self.type_from_ast(ty))
                    .unwrap_or_else(|| expected.clone());
                self.check_assignment(&ty, &expected, parameter.span);
                locals.push(self.declare_local(&parameter.name, ty, false, parameter.span));
            }
            let infer_result = result.has_type_parameters();
            self.return_context
                .push((!infer_result).then(|| (**result).clone()));
            let saved_loop_depth = std::mem::replace(&mut self.loop_depth, 0);
            let saved_implicit_receiver =
                std::mem::replace(&mut self.implicit_receiver, next_implicit_receiver);
            let tail = if **result == ScriptType::Unit {
                StatementPosition::Discard
            } else {
                StatementPosition::Value((!infer_result).then_some(result.as_ref()))
            };
            let saved_mutable = self.enter_closure();
            let body = self.lower_statements(body.statements.iter(), body.span, false, tail);
            self.leave_closure(saved_mutable);
            if pushed_ctx_frame {
                self.context_scope.pop();
            }
            self.implicit_receiver = saved_implicit_receiver;
            self.loop_depth = saved_loop_depth;
            self.return_context.pop();
            let actual_result = if infer_result {
                self.checked_callable_result(body, None)
            } else {
                if **result != ScriptType::Unit {
                    let actual = self.checked_callable_result(body, Some(result));
                    self.check_assignment(result, &actual, body.span);
                }
                (**result).clone()
            };
            self.scopes.pop();
            return self.alloc_expression(
                HirExprKind::Lambda {
                    parameters: self.arena.alloc_slice_copy(&locals),
                    body,
                    return_value: !matches!(actual_result, ScriptType::Unit | ScriptType::Never),
                },
                ScriptType::Callable {
                    contexts: expected_contexts.clone(),
                    receiver: expected_receiver.clone(),
                    parameters: expected_parameters.clone(),
                    result: Box::new(actual_result),
                },
                expression.span,
            );
        }
        if let Some(ScriptType::Union(types)) = expected
            && types.contains(&ScriptType::Float)
            && !types.contains(&ScriptType::Int)
            && matches!(
                expression.kind,
                ExprKind::Integer(_) | ExprKind::Number { .. } | ExprKind::UnaryMinus(_)
            )
        {
            return self.lower_expression_expected(expression, Some(&ScriptType::Float));
        }
        if let Some(ScriptType::Union(types)) = expected
            && types.contains(&ScriptType::UInt)
            && !types.contains(&ScriptType::Int)
            && !types.contains(&ScriptType::Float)
            && matches!(expression.kind, ExprKind::Integer(_))
        {
            return self.lower_expression_expected(expression, Some(&ScriptType::UInt));
        }
        if expected == Some(&ScriptType::UInt)
            && let ExprKind::Binary { left, op, right } = &expression.kind
            && matches!(
                op,
                BinaryOp::Add
                    | BinaryOp::Subtract
                    | BinaryOp::Multiply
                    | BinaryOp::Divide
                    | BinaryOp::Remainder
            )
        {
            let left = self.lower_expression_expected(left, expected);
            let right = self.lower_expression_expected(right, expected);
            self.check_assignment(
                &ScriptType::UInt,
                &self.expression_type(left).clone(),
                left.span,
            );
            self.check_assignment(
                &ScriptType::UInt,
                &self.expression_type(right).clone(),
                right.span,
            );
            return self.alloc_expression(
                HirExprKind::Binary {
                    left,
                    op: *op,
                    right,
                },
                ScriptType::UInt,
                expression.span,
            );
        }
        if expected == Some(&ScriptType::Float) {
            if let ExprKind::UnaryMinus(inner) = &expression.kind {
                if matches!(inner.kind, ExprKind::Duration(_)) {
                    return self.lower_expression(expression);
                }
                let value = self.lower_expression_expected(inner, expected);
                return self.alloc_expression(
                    HirExprKind::UnaryMinus(value),
                    self.expression_type(value).clone(),
                    expression.span,
                );
            }
            if let ExprKind::Binary { left, op, right } = &expression.kind
                && matches!(
                    op,
                    BinaryOp::Add
                        | BinaryOp::Subtract
                        | BinaryOp::Multiply
                        | BinaryOp::Divide
                        | BinaryOp::Remainder
                )
            {
                let left = self.lower_expression_expected(left, expected);
                let right = self.lower_expression_expected(right, expected);
                if self.expression_type(left) == &ScriptType::Duration
                    || self.expression_type(right) == &ScriptType::Duration
                {
                    let ty = duration_binary_type(
                        *op,
                        self.expression_type(left),
                        self.expression_type(right),
                    );
                    if ty.is_none() {
                        self.error(
                            format!(
                                "operator {op:?} cannot accept {:?} and {:?}",
                                self.expression_type(left),
                                self.expression_type(right)
                            ),
                            expression.span,
                        );
                    }
                    return self.alloc_expression(
                        HirExprKind::Binary {
                            left,
                            op: *op,
                            right,
                        },
                        ty.unwrap_or(ScriptType::Duration),
                        expression.span,
                    );
                }
                self.check_assignment(
                    &ScriptType::Float,
                    &self.expression_type(left).clone(),
                    left.span,
                );
                self.check_assignment(
                    &ScriptType::Float,
                    &self.expression_type(right).clone(),
                    right.span,
                );
                return self.alloc_expression(
                    HirExprKind::Binary {
                        left,
                        op: *op,
                        right,
                    },
                    ScriptType::Float,
                    expression.span,
                );
            }
            if let ExprKind::Number {
                value,
                unit: NumberUnit::Scalar,
            } = &expression.kind
            {
                return self.alloc_expression(
                    HirExprKind::Literal(HirLiteral::Number {
                        value: *value,
                        unit: NumberUnit::Scalar,
                    }),
                    ScriptType::Float,
                    expression.span,
                );
            }
            let value = self.lower_expression(expression);
            self.float_requirements.extend(self.numeric_sources(value));
            return value;
        }
        if (expected == Some(&ScriptType::TextTemplate)
            || matches!(expected, Some(ScriptType::Union(types)) if types.contains(&ScriptType::TextTemplate) && !types.contains(&ScriptType::String)))
            && let ExprKind::String { value, env, interpolations } = &expression.kind
        {
            return self.lower_text_literal(value, env, interpolations, expression.span);
        }
        if let Some(ScriptType::Struct {
            name,
            arguments,
            fields: expected_fields,
            field_order,
        }) = expected
            && let Some(fields) = match &expression.kind {
                ExprKind::StructLiteral(fields) => Some(fields.as_slice()),
                ExprKind::TypedStructLiteral { type_name, fields }
                    if self.nominal_symbol(type_name) == *name
                        || self.symbols.get(type_name) == Some(*name) =>
                {
                    Some(fields.as_slice())
                }
                _ => None,
            }
        {
            return self.lower_nominal_struct_literal(
                *name,
                arguments,
                expected_fields,
                field_order,
                fields,
                expression.span,
            );
        }
        if let Some(ScriptType::Map(key, element)) = expected
            && let ExprKind::StructLiteral(fields) = &expression.kind
        {
            let fields = fields
                .iter()
                .map(|field| {
                    let name = self.symbol(&field.name);
                    let value = self.lower_expression_expected(&field.value, Some(element));
                    (name, value)
                })
                .collect::<Vec<_>>();
            return self.alloc_expression(
                HirExprKind::Map {
                    type_name: None,
                    fields: self.arena.alloc_slice_copy(&fields),
                },
                ScriptType::Map(key.clone(), element.clone()),
                expression.span,
            );
        }
        if let Some(
            expected_record @ (ScriptType::Record(expected_fields)
            | ScriptType::PartialRecord(expected_fields)),
        ) = expected
            && let ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } =
                &expression.kind
        {
            let type_name = match &expression.kind {
                ExprKind::TypedStructLiteral { type_name, .. } => Some(self.symbol(type_name)),
                _ => None,
            };
            let mut actual_fields = BTreeMap::new();
            let mut fields = fields
                .iter()
                .map(|field| {
                    let name = self.symbol(&field.name);
                    let value = self
                        .lower_expression_expected(&field.value, expected_fields.get(&field.name));
                    actual_fields.insert(field.name.clone(), self.expression_type(value).clone());
                    (name, value)
                })
                .collect::<Vec<_>>();
            if matches!(expected_record, ScriptType::Record(_))
                && let Some(type_sym) = type_name
                && let Some(spec) = self.struct_constructions.get(&type_sym).cloned()
            {
                for fspec in &spec.fields {
                    if !actual_fields.contains_key(&fspec.name)
                        && let Some(const_val) = &fspec.default
                    {
                        let target_ty = expected_fields
                            .get(&fspec.name)
                            .cloned()
                            .unwrap_or_else(|| {
                                if matches!(const_val, crate::call_binding::ConstValue::Null) {
                                    ScriptType::Optional(Box::new(ScriptType::Never))
                                } else {
                                    ScriptType::Any
                                }
                            });
                        let val =
                            self.materialize_const_value(const_val, &target_ty, expression.span);
                        actual_fields
                            .insert(fspec.name.clone(), self.expression_type(val).clone());
                        fields.push((self.symbol(&fspec.name), val));
                    }
                }
            }
            // A contextually typed record may omit optional fields. Materialize
            // them as none so its runtime shape still matches the full schema.
            for (name, ty) in expected_fields {
                if matches!(expected_record, ScriptType::Record(_))
                    && !actual_fields.contains_key(name)
                    && matches!(ty, ScriptType::Optional(_))
                {
                    let symbol = self.symbol(name);
                    let value = self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::Null),
                        ty.clone(),
                        expression.span,
                    );
                    fields.push((symbol, value));
                    actual_fields.insert(name.clone(), ty.clone());
                }
            }
            let actual_record = ScriptType::Record(actual_fields);
            self.check_assignment(expected_record, &actual_record, expression.span);
            return self.alloc_expression(
                HirExprKind::Map {
                    type_name,
                    fields: self.arena.alloc_slice_copy(&fields),
                },
                if matches!(expected_record, ScriptType::PartialRecord(_)) {
                    actual_record
                } else {
                    expected_record.clone()
                },
                expression.span,
            );
        }
        if let Some(ScriptType::Optional(inner)) = expected
            && (matches!(expression.kind, ExprKind::Null)
                || matches!(&expression.kind, ExprKind::Symbol(name) if name == "none"))
        {
            return self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Null),
                ScriptType::Optional(inner.clone()),
                expression.span,
            );
        }
        if let Some(ScriptType::List(element)) = expected
            && let ExprKind::List(values) = &expression.kind
        {
            // An unresolved T is not evidence of an element's type. Infer from
            // the literal, then unify at the call site instead of relabelling it.
            if element.has_type_parameters() {
                return self.lower_expression(expression);
            }
            let values = values
                .iter()
                .map(|value| {
                    let value = self.lower_expression_expected(value, Some(element));
                    self.check_assignment(
                        element,
                        &self.expression_type(value).clone(),
                        value.span,
                    );
                    value
                })
                .collect::<Vec<_>>();
            let values = self.arena.alloc_slice_copy(&values);
            return self.alloc_expression(
                HirExprKind::List(values),
                ScriptType::List(element.clone()),
                expression.span,
            );
        }
        let Some(ScriptType::Named(owner)) = expected else {
            // Optional injection happens after contextual inference. Otherwise
            // a literal such as `6` is prematurely fixed to Int when the host
            // expects Float?, and compound literals lose their element context.
            // Null and explicit .some(...) were handled above.
            let value = if let Some(ScriptType::Optional(inner)) = expected {
                self.lower_expression_expected(expression, Some(inner))
            } else {
                self.lower_expression(expression)
            };
            if let Some(expected @ ScriptType::Optional(inner)) = expected
                && !matches!(self.expression_type(value), ScriptType::Optional(_) | ScriptType::Never)
                && inner.accepts(self.expression_type(value))
            {
                return self.alloc_expression(
                    HirExprKind::OptionalSome(value),
                    expected.clone(),
                    expression.span,
                );
            }
            return value;
        };
        if let ExprKind::Symbol(name) = &expression.kind
            && let Some(member) = self
                .manifest
                .and_then(|manifest| manifest.resolve_getter_for(*owner, name))
        {
            let builtin = member.builtin;
            let name = self.symbol(name);
            let callee = self.alloc_expression(
                HirExprKind::Symbol(name),
                ScriptType::Symbol,
                expression.span,
            );
            let result = self.call_result(ResolvedFunction::Builtin(builtin), callee, &[], &[]);
            return self.alloc_expression(
                HirExprKind::Call {
                    type_bindings: &[],
                    callee,
                    arguments: &[],
                    function: ResolvedFunction::Builtin(builtin),
                },
                result,
                expression.span,
            );
        }
        let ExprKind::Call {
            callee,
            type_arguments,
            arguments,
            trailing_block,
        } = &expression.kind
        else {
            return self.lower_expression(expression);
        };
        if !type_arguments.is_empty() {
            self.error(
                "engine static methods do not accept script type arguments",
                expression.span,
            );
        }
        let ExprKind::Symbol(name) = &callee.kind else {
            return self.lower_expression(expression);
        };
        let Some(builtin) = self
            .manifest
            .and_then(|manifest| manifest.resolve_static_method_for(*owner, name))
            .map(|member| member.builtin)
        else {
            return self.lower_expression(expression);
        };
        let name = self.symbol(name);
        let callee =
            self.alloc_expression(HirExprKind::Symbol(name), ScriptType::Symbol, callee.span);
        self.finish_lowering_call(
            expression.span,
            callee,
            ResolvedFunction::Builtin(builtin),
            None,
            Vec::new(),
            None,
            arguments,
            trailing_block.as_ref(),
            expected,
        )
    }

    fn check_call(
        &mut self,
        function: ResolvedFunction,
        callee: &HirExpr<'_>,
        arguments: &[HirArgument<'_>],
        explicit_types: &[ScriptType],
        span: Span,
    ) {
        let start = self.errors.len();
        self.check_call_signature(function, callee, arguments, explicit_types, span);
        let hint = match function {
            ResolvedFunction::Builtin(builtin) => self
                .manifest
                .and_then(|manifest| manifest.migration_hint(builtin)),
            _ => self.receiver_migration_hint(function),
        };
        if self.errors.len() > start
            && let Some(hint) = hint
        {
            for error in &mut self.errors[start..] {
                error.message.push_str("; ");
                error.message.push_str(hint);
            }
        }
    }

    fn receiver_migration_hint(&self, function: ResolvedFunction) -> Option<&'manifest str> {
        let (name, receiver) = match function {
            ResolvedFunction::User(id) if self.methods.values().any(|method| *method == id) => {
                let declaration = self.functions.get(id.0 as usize)?;
                (declaration.name, declaration.parameters.first()?)
            }
            ResolvedFunction::External(symbol)
                if self.external_receiver_functions.contains(&symbol) =>
            {
                (
                    symbol,
                    self.external_functions.get(&symbol)?.parameters.first()?,
                )
            }
            _ => return None,
        };
        let (_, selector) = self.symbols.resolve(name)?.rsplit_once("::")?;
        let owner = match receiver {
            ScriptType::Named(owner)
            | ScriptType::Struct { name: owner, .. }
            | ScriptType::Enum { name: owner, .. } => self.symbols.resolve(*owner)?,
            _ => return None,
        };
        self.manifest?.selector_migration_hint(owner, selector)
    }

    fn check_call_signature(
        &mut self,
        function: ResolvedFunction,
        callee: &HirExpr<'_>,
        arguments: &[HirArgument<'_>],
        explicit_types: &[ScriptType],
        span: Span,
    ) {
        if !explicit_types.is_empty()
            && (function == ResolvedFunction::Dynamic
                || matches!(function, ResolvedFunction::External(_))
                    && self
                        .generic_signature(function)
                        .is_none_or(|(parameters, _, _)| parameters.is_empty()))
        {
            self.error("non-generic callable does not accept type arguments", span);
        }
        if matches!(
            function,
            ResolvedFunction::External(_) | ResolvedFunction::Builtin(_)
        ) && let Some((type_parameters, parameters, _)) = self.generic_signature(function)
            && !type_parameters.is_empty()
        {
            let bindings = if explicit_types.is_empty() {
                self.infer_call_types(function, callee, arguments)
            } else {
                if explicit_types.len() != type_parameters.len() {
                    self.error("wrong number of generic type arguments", span);
                }
                type_parameters
                    .iter()
                    .copied()
                    .zip(explicit_types.iter().cloned())
                    .collect()
            };
            if parameters.len() != arguments.len() {
                self.error("wrong number of function arguments", span);
            }
            for parameter in type_parameters {
                if !bindings.contains_key(&parameter) {
                    self.error("cannot infer generic parameter; add a result annotation or explicit type arguments", span);
                }
            }
            if let ResolvedFunction::Builtin(id) = function
                && let Some(expected) = self
                    .manifest
                    .and_then(|m| m.signature(id))
                    .and_then(|s| s.receiver.as_ref())
                && let HirExprKind::Member { object, .. } = callee.kind
            {
                let expected = self.substituted_type(expected, &bindings, object.span);
                self.check_assignment(
                    &expected,
                    &self.expression_type(object).clone(),
                    object.span,
                );
            }
            for (expected, actual) in parameters.iter().zip(arguments) {
                let expected = self.substituted_type(expected, &bindings, actual.span);
                self.check_assignment(
                    &expected,
                    &self.expression_type(actual.value).clone(),
                    actual.span,
                );
            }
            return;
        }
        if function == ResolvedFunction::Dynamic {
            match self.expression_type(callee) {
                ScriptType::Any => {
                    self.error(
                        "cannot call Any; explicitly cast to a function type such as `(Int) -> Int` using `as`, `as?`, or `as!` before calling",
                        callee.span,
                    );
                    return;
                }
                ScriptType::Callable { .. } | ScriptType::Function | ScriptType::Never => {}
                ty => {
                    self.error(
                        format!("cannot call {ty:?}; expected a function value"),
                        callee.span,
                    );
                    return;
                }
            }
        }
        if let ResolvedFunction::External(symbol) = function
            && let Some(signature) = self.external_functions.get(&symbol).cloned()
        {
            let expected_len = signature.parameters.len();
            if expected_len != arguments.len() {
                self.error(
                    format!(
                        "function expects {} arguments, got {}",
                        expected_len,
                        arguments.len()
                    ),
                    span,
                );
            }
            for (expected, actual) in signature.parameters.iter().zip(arguments) {
                self.check_assignment(
                    expected,
                    &self.expression_type(actual.value).clone(),
                    actual.span,
                );
            }
            return;
        }
        if matches!(
            function,
            ResolvedFunction::Dynamic | ResolvedFunction::External(_)
        ) && let ScriptType::Callable {
            contexts,
            receiver,
            parameters,
            ..
        } = self.expression_type(callee).clone()
        {
            let expected_len =
                usize::from(receiver.is_some()) + contexts.len() + parameters.len();
            if expected_len != arguments.len() {
                self.error(
                    format!(
                        "function expects {} arguments, got {}",
                        expected_len,
                        arguments.len()
                    ),
                    span,
                );
            }
            for (expected, actual) in receiver
                .as_deref()
                .into_iter()
                .chain(contexts.iter())
                .chain(parameters.iter())
                .zip(arguments)
            {
                self.check_assignment(
                    expected,
                    &self.expression_type(actual.value).clone(),
                    actual.span,
                );
            }
            return;
        }
        if let ResolvedFunction::User(function) = function {
            let Some(declaration) = self.functions.get(function.0 as usize) else {
                return;
            };
            let parameters = declaration.parameters.clone();
            let generic_parameters = declaration.type_parameters.clone();
            if parameters.len() != arguments.len() {
                self.error(
                    format!(
                        "function expects {} arguments, got {}",
                        parameters.len(),
                        arguments.len()
                    ),
                    span,
                );
                return;
            }
            let user_generic_parameters: Vec<SymbolId> = generic_parameters
                .iter()
                .copied()
                .filter(|param| {
                    !self
                        .symbols
                        .resolve(*param)
                        .is_some_and(|name| name.starts_with("assoc#"))
                })
                .collect();
            if !explicit_types.is_empty() && explicit_types.len() != user_generic_parameters.len() {
                self.error(
                    format!(
                        "generic function expects {} type arguments, got {}",
                        user_generic_parameters.len(),
                        explicit_types.len()
                    ),
                    span,
                );
                return;
            }
            let substitutions = if explicit_types.is_empty() {
                infer_type_arguments(&parameters, arguments, |value| {
                    self.expression_type(value).clone()
                })
            } else {
                user_generic_parameters
                    .iter()
                    .copied()
                    .zip(explicit_types.iter().cloned())
                    .collect()
            };
            for parameter in &user_generic_parameters {
                if !substitutions.contains_key(parameter) {
                    let name = self.symbols.resolve(*parameter).unwrap_or("<unknown>");
                    self.error(
                        format!(
                            "cannot infer generic parameter `{name}` from this call; add a result type annotation, explicit type arguments, or a value whose type determines it"
                        ),
                        span,
                    );
                }
            }
            for (expected, actual) in parameters.iter().zip(arguments) {
                let expected = self.substituted_type(expected, &substitutions, actual.span);
                if !expected.accepts(self.expression_type(actual.value)) {
                    self.error(
                        format!(
                            "argument expects {expected:?}, got {:?}",
                            self.expression_type(actual.value)
                        ),
                        actual.span,
                    );
                }
            }
            return;
        }
        let ResolvedFunction::Builtin(builtin) = function else {
            return;
        };
        if !explicit_types.is_empty() {
            self.error("native functions do not accept script type arguments", span);
        }
        let Some(signature) = self
            .manifest
            .and_then(|manifest| manifest.signature(builtin))
        else {
            return;
        };
        let required = signature
            .parameters
            .iter()
            .rposition(|parameter| !matches!(parameter, ScriptType::Optional(_)))
            .map_or(0, |index| index + 1);
        if arguments.len() < required
            || (signature.variadic.is_none() && arguments.len() > signature.parameters.len())
        {
            let maximum = signature.variadic.as_ref().map_or_else(
                || signature.parameters.len().to_string(),
                |_| "unbounded".into(),
            );
            self.error(
                format!(
                    "function expects {required} to {maximum} arguments, got {}",
                    arguments.len()
                ),
                span,
            );
            return;
        }
        if let Some(expected) = &signature.receiver
            && let HirExprKind::Member { object, .. } = callee.kind
            && !expected.accepts_native_argument(self.expression_type(object))
        {
            self.error(
                format!(
                    "receiver expects {expected:?}, got {:?}",
                    self.expression_type(object)
                ),
                callee.span,
            );
        }
        for (index, actual) in arguments.iter().enumerate() {
            let Some(expected) = signature
                .parameters
                .get(index)
                .or(signature.variadic.as_ref())
            else {
                continue;
            };
            if !expected.accepts_native_argument(self.expression_type(actual.value)) {
                self.error(
                    format!(
                        "argument expects {expected:?}, got {:?}",
                        self.expression_type(actual.value)
                    ),
                    actual.span,
                );
            }
        }
    }

    fn accessor_call(
        &mut self,
        function: HirFunctionId,
        values: &[&'hir HirExpr<'hir>],
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let callee =
            self.alloc_expression(HirExprKind::Function(function), ScriptType::Function, span);
        let arguments = values
            .iter()
            .map(|value| HirArgument {
                label: None,
                value,
                span: value.span,
            })
            .collect::<Vec<_>>();
        let arguments = self.arena.alloc_slice_copy(&arguments);
        let result = self.functions[function.0 as usize].result.clone();
        self.alloc_expression(
            HirExprKind::Call {
                type_bindings: &[],
                callee,
                arguments,
                function: ResolvedFunction::User(function),
            },
            result,
            span,
        )
    }

    fn external_accessor_call(
        &mut self,
        function: SymbolId,
        values: &[&'hir HirExpr<'hir>],
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let callee = self.alloc_expression(
            HirExprKind::Unresolved(function),
            ScriptType::Function,
            span,
        );
        let arguments = values
            .iter()
            .map(|value| HirArgument {
                label: None,
                value,
                span: value.span,
            })
            .collect::<Vec<_>>();
        let result = self.external_functions[&function].result.clone();
        self.alloc_expression(
            HirExprKind::Call {
                type_bindings: &[],
                callee,
                arguments: self.arena.alloc_slice_copy(&arguments),
                function: ResolvedFunction::External(function),
            },
            result,
            span,
        )
    }

    fn has_contextual_member(&self, ty: &ScriptType, name: &str, called: bool) -> bool {
        if let ScriptType::Enum { variants, .. } = ty
            && variants.contains_key(name)
        {
            return true;
        }
        let matches_member =
            |member: &str| member == name || (!called && member.strip_prefix("get#") == Some(name));
        if self.static_methods.keys().any(|(owner, member)| {
            self.types.get(*owner) == Some(ty)
                && self.symbols.resolve(*member).is_some_and(matches_member)
        }) {
            return true;
        }
        let owner = match ty {
            ScriptType::Named(owner)
            | ScriptType::Struct { name: owner, .. }
            | ScriptType::Enum { name: owner, .. } => *owner,
            _ => return false,
        };
        if self.manifest.is_some_and(|manifest| {
            if called {
                manifest.resolve_static_method_for(owner, name).is_some()
            } else {
                manifest.resolve_getter_for(owner, name).is_some()
            }
        }) {
            return true;
        }
        let Some(owner) = self.symbols.resolve(owner) else {
            return false;
        };
        let statics = self.external_statics.clone();
        statics
            .get_or_init(|| self.index_external_statics())
            .members
            .get(owner)
            .is_some_and(|members| members.iter().any(|member| matches_member(member)))
    }

    /// Resolve leading-dot members from their expected owner type, then use
    /// ordinary function-call lowering (including generic/closure arguments).
    fn lower_contextual_static(
        &mut self,
        expression: &Expr,
        expected: Option<&ScriptType>,
    ) -> Option<&'hir HirExpr<'hir>> {
        let expected = expected?;
        let owner = self.types.intern(expected.clone());
        let (name, called) = match &expression.kind {
            ExprKind::Symbol(name) => (name, false),
            ExprKind::Call { callee, .. } => match &callee.kind {
                ExprKind::Symbol(name) => (name, true),
                _ => return None,
            },
            _ => return None,
        };
        let member = self.symbol(&if called {
            name.clone()
        } else {
            format!("get#{name}")
        });
        let function_name =
            if let Some(function) = self.static_methods.get(&(owner, member)).copied() {
                if !called {
                    return Some(self.accessor_call(function, &[], expression.span));
                }
                self.symbols
                    .resolve(self.functions[function.0 as usize].name)
                    .expect("static method name is interned")
                    .to_owned()
            } else {
                let owner_name = match expected {
                    ScriptType::Struct { name, .. }
                    | ScriptType::Enum { name, .. }
                    | ScriptType::Named(name) => *name,
                    _ => return None,
                };
                let qualified = Expr {
                    kind: ExprKind::Member {
                        object: Box::new(Expr {
                            kind: ExprKind::Ident(self.symbols.resolve(owner_name)?.to_owned()),
                            span: expression.span,
                        }),
                        name: name.clone(),
                    },
                    span: expression.span,
                };
                let symbol = self.external_selector(&qualified)?;
                self.symbols.resolve(symbol)?.to_owned()
            };
        if !called {
            let qualified = Expr {
                kind: ExprKind::Call {
                    callee: Box::new(Expr {
                        kind: ExprKind::Ident(function_name),
                        span: expression.span,
                    }),
                    type_arguments: Vec::new(),
                    arguments: Vec::new(),
                    trailing_block: None,
                },
                span: expression.span,
            };
            return Some(self.lower_expression_in_context(&qualified, Some(expected)));
        }
        let mut qualified = expression.clone();
        if let ExprKind::Call { callee, .. } = &mut qualified.kind {
            callee.kind = ExprKind::Ident(function_name);
        }
        Some(self.lower_expression_in_context(&qualified, Some(expected)))
    }

    fn resolve_static_script_method(
        &mut self,
        object: &Expr,
        method: &str,
        span: Span,
    ) -> Option<HirFunctionId> {
        let ExprKind::Ident(name) = &object.kind else {
            return None;
        };
        let symbol = self.symbol(name);
        // Value bindings take precedence over type names in expressions.
        if self.resolve_local(symbol).is_some() || self.global_names.contains_key(&symbol) {
            return None;
        }
        // A namespace/value name is not necessarily a type. This is a lookup,
        // not a type annotation, so a miss must not emit an unknown-type error.
        let owner = self
            .type_parameters
            .iter()
            .rev()
            .find_map(|scope| scope.get(name))
            .cloned()
            .or_else(|| self.instantiate_named_type(name, &[], object.span))?;
        let owner = self.types.intern(owner);
        let method_symbol = self.symbol(method);
        let getter = self.symbol(&format!("get#{method}"));
        if let Some(function) = self.static_methods.get(&(owner, getter)) {
            return Some(*function);
        }
        if let Some(function) = self.static_methods.get(&(owner, method_symbol)) {
            return Some(*function);
        }
        if self.methods.contains_key(&(owner, method_symbol))
            || self.protocol_methods.contains_key(&(owner, method_symbol))
            || self.external_methods.contains_key(&(owner, method_symbol))
            || self
                .external_protocol_methods
                .contains_key(&(owner, method_symbol))
        {
            self.error(
                format!(
                    "instance method `{method}` requires a receiver; call it on a {name} value"
                ),
                span,
            );
        } else if self.alias_declaration(name).is_some() {
            self.error(
                format!("type `{name}` has no static method `{method}`"),
                span,
            );
        }
        None
    }

    fn check_literal_reference(&mut self, builtin: BuiltinId, span: Span) {
        if !self.direct_callee
            && self
                .manifest
                .is_some_and(|manifest| manifest.literal_argument(builtin).is_some())
        {
            self.error("literal-dependent native functions must be called directly; they cannot be used as values", span);
        }
    }

    fn native_callable_type(&self, builtin: BuiltinId) -> ScriptType {
        self.manifest
            .and_then(|manifest| manifest.signature(builtin))
            .map_or(ScriptType::Any, |signature| ScriptType::Callable {
                contexts: Vec::new(),
                receiver: None,
                parameters: signature
                    .receiver
                    .iter()
                    .cloned()
                    .chain(signature.parameters.iter().cloned())
                    .collect(),
                result: Box::new(signature.result.clone()),
            })
    }

    fn implicit_receiver_has_member(&mut self, name: &str, is_call: bool) -> bool {
        let Some((_, recv_ty_id)) = self.implicit_receiver else {
            return false;
        };
        let Some(recv_ty) = self.types.get(recv_ty_id).cloned() else {
            return false;
        };
        let member_sym = self.symbol(name);
        let getter_sym = self.symbol(&format!("get#{name}"));
        if is_call {
            if let ScriptType::Named(owner) = &recv_ty
                && let Some(manifest) = self.manifest
                && let Some(owner_name) = self.symbols.resolve(*owner)
                && let Some(builtin) = manifest.resolve_selector(owner_name, name)
                && manifest
                    .signature(builtin)
                    .is_some_and(|s| s.receiver.is_some())
            {
                return true;
            }
            if self.methods.contains_key(&(recv_ty_id, member_sym))
                || self.protocol_methods.contains_key(&(recv_ty_id, member_sym))
                || self.external_methods.contains_key(&(recv_ty_id, member_sym))
                || self
                    .external_protocol_methods
                    .contains_key(&(recv_ty_id, member_sym))
            {
                return true;
            }
        }
        if self.methods.contains_key(&(recv_ty_id, getter_sym))
            || self.external_methods.contains_key(&(recv_ty_id, getter_sym))
        {
            return true;
        }
        match &recv_ty {
            ScriptType::Struct { fields, .. }
            | ScriptType::Record(fields)
            | ScriptType::PartialRecord(fields) => fields.contains_key(name),
            _ => false,
        }
    }

    fn call_context_info(
        &self,
        function: ResolvedFunction,
        callee: &'hir HirExpr<'hir>,
        has_receiver_arg: bool,
    ) -> Option<(usize, Vec<Option<String>>, Vec<ScriptType>, String)> {
        match function {
            ResolvedFunction::User(id) => {
                let decl = self.functions.get(id.0 as usize)?;
                let count = decl.call_spec.context_count as usize;
                if count == 0 {
                    return None;
                }
                let skip = usize::from(has_receiver_arg && decl.has_self);
                let names = decl
                    .call_spec
                    .parameters
                    .get(..count)?
                    .iter()
                    .map(|p| Some(p.name.clone()))
                    .collect();
                let types = decl.parameters.get(skip..skip + count)?.to_vec();
                let fn_name = self.symbols.resolve(decl.name).unwrap_or("<fn>").to_owned();
                Some((count, names, types, fn_name))
            }
            ResolvedFunction::External(symbol) => {
                let spec = self.external_call_specs.get(&symbol)?;
                let count = spec.context_count as usize;
                if count == 0 {
                    return None;
                }
                let sig = self.external_functions.get(&symbol)?;
                let is_recv_fn = self.external_receiver_functions.contains(&symbol);
                let skip = usize::from(has_receiver_arg && is_recv_fn);
                let names = spec
                    .parameters
                    .get(..count)?
                    .iter()
                    .map(|p| Some(p.name.clone()))
                    .collect();
                let types = sig.parameters.get(skip..skip + count)?.to_vec();
                let fn_name = self.symbols.resolve(symbol).unwrap_or("<fn>").to_owned();
                Some((count, names, types, fn_name))
            }
            ResolvedFunction::Dynamic => {
                if let ScriptType::Callable { contexts, .. } = self.expression_type(callee)
                    && !contexts.is_empty()
                {
                    let fn_name = match callee.kind {
                        HirExprKind::Local(local) => self
                            .symbols
                            .resolve(self.locals[local.0 as usize].name)
                            .unwrap_or("<callable>")
                            .to_owned(),
                        _ => "<callable>".to_owned(),
                    };
                    Some((
                        contexts.len(),
                        vec![None; contexts.len()],
                        contexts.clone(),
                        fn_name,
                    ))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn resolve_implicit_context(
        &mut self,
        raw_ty: &ScriptType,
        _param_name: &str,
        fn_name: &str,
        contextual_bindings: &mut BTreeMap<SymbolId, ScriptType>,
        call_span: Span,
    ) -> &'hir HirExpr<'hir> {
        let expected = self.substituted_type(raw_ty, contextual_bindings, call_span);
        let has_tp = expected.has_type_parameters();
        for frame in self.context_scope.iter().rev() {
            let mut matches: Vec<(ScriptType, HirLocalId, BTreeMap<SymbolId, ScriptType>)> =
                Vec::new();
            for (cand_ty, cand_local) in frame {
                if !has_tp {
                    if *cand_ty == expected {
                        matches.push((cand_ty.clone(), *cand_local, contextual_bindings.clone()));
                    }
                } else {
                    let mut trial = contextual_bindings.clone();
                    infer_type_argument(&expected, cand_ty, &mut trial);
                    if let Ok(resolved) = substitute_type(&expected, &trial)
                        && resolved == *cand_ty
                    {
                        matches.push((cand_ty.clone(), *cand_local, trial));
                    }
                }
            }
            if matches.len() == 1 {
                let (matched_ty, local, next_bindings) = matches.remove(0);
                *contextual_bindings = next_bindings;
                return self.alloc_expression(HirExprKind::Local(local), matched_ty, call_span);
            }
            if matches.len() > 1 {
                self.error(
                    format!(
                        "ambiguous context `{}` for `{fn_name}`; multiple values of this type exist in the same scope",
                        format_type_for_diagnostic(self, &expected)
                    ),
                    call_span,
                );
                return self.alloc_expression(
                    HirExprKind::Literal(HirLiteral::Unit),
                    ScriptType::Never,
                    call_span,
                );
            }
        }
        self.error(
            format!(
                "missing required context `{}` for `{fn_name}`; provide it with `withContext(...) {{ ... }}` or declare `@:context(...)` on the enclosing function",
                format_type_for_diagnostic(self, &expected)
            ),
            call_span,
        );
        self.alloc_expression(
            HirExprKind::Literal(HirLiteral::Unit),
            ScriptType::Never,
            call_span,
        )
    }

    fn is_with_context_intrinsic(&mut self, callee: &Expr) -> bool {
        if let ExprKind::Ident(name) = &callee.kind
            && name == "withContext"
        {
            let sym = self.symbol("withContext");
            return self.resolve_local(sym).is_none()
                && !self.function_names.contains_key(&sym)
                && !self.external_functions.contains_key(&sym)
                && !self.global_names.contains_key(&sym);
        }
        false
    }

    fn lower_with_context(
        &mut self,
        call_span: Span,
        arguments: &[crate::Argument],
        trailing_block: Option<&crate::Block>,
        expected_result: Option<&ScriptType>,
    ) -> &'hir HirExpr<'hir> {
        let Some(body_block) = trailing_block else {
            self.error(
                "`withContext` requires a trailing `{ ... }` block, e.g. `withContext(value) { ... }`",
                call_span,
            );
            for arg in arguments {
                let _ = self.lower_expression(&arg.value);
            }
            return self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Unit),
                ScriptType::Never,
                call_span,
            );
        };
        if arguments.is_empty() {
            self.error(
                "`withContext` requires at least one context value argument, e.g. `withContext(value) { ... }`",
                call_span,
            );
            return self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Unit),
                ScriptType::Never,
                call_span,
            );
        }
        let mut preamble: Vec<&'hir HirStmt<'hir>> = Vec::with_capacity(arguments.len());
        let mut frame: Vec<(ScriptType, HirLocalId)> = Vec::with_capacity(arguments.len());
        for arg in arguments {
            if arg.label.is_some() {
                self.error(
                    "`withContext` arguments cannot be labeled",
                    arg.span,
                );
            }
            let direct = self.direct_callee;
            self.direct_callee = false;
            let val = self.lower_expression(&arg.value);
            self.direct_callee = direct;
            let val = self.committed_value(val);
            let val_ty = self.expression_type(val).clone();
            let local = self.declare_hidden_local(val_ty.clone(), arg.span);
            preamble.push(self.arena.alloc(HirStmt {
                kind: HirStmtKind::Let {
                    local,
                    value: val,
                    commit: None,
                },
                span: arg.span,
            }));
            frame.push((val_ty, local));
        }
        self.context_scope.push(frame);
        let tail = StatementPosition::Value(expected_result);
        let lowered_body = self.lower_statements(body_block.statements.iter(), body_block.span, true, tail);
        self.context_scope.pop();
        preamble.extend_from_slice(lowered_body.statements);
        let combined = self.arena.alloc(HirBlock {
            statements: self.arena.alloc_slice_copy(&preamble),
            span: call_span,
        });
        let result_ty = self.branch_type(combined);
        self.alloc_inline_block(combined, result_ty, call_span)
    }

    fn lower_identifier(&mut self, name: &str, span: Span) -> &'hir HirExpr<'hir> {
        let symbol = self.symbol(name);
        if let Some(local) = self.resolve_local(symbol) {
            let refined = self
                .refinements
                .iter()
                .rev()
                .find_map(|refinements| refinements.get(&local))
                .cloned();
            if let Some(refined) = refined {
                let declared = self.locals[local.0 as usize].ty;
                let declared_ty = self.types.get(declared).cloned();
                let declared_depth = declared_ty.as_ref().map_or(0, optional_depth);
                let refined_depth = optional_depth(&refined);
                if declared_depth > refined_depth {
                    let peels = declared_depth - refined_depth;
                    let mut cur_ty = declared_ty.unwrap_or(ScriptType::Any);
                    let mut expr =
                        self.alloc_typed_expression(HirExprKind::Local(local), declared, span);
                    for step in 0..peels {
                        let next_ty = if step + 1 == peels {
                            refined.clone()
                        } else if let ScriptType::Optional(inner) = cur_ty {
                            *inner
                        } else {
                            refined.clone()
                        };
                        cur_ty = next_ty.clone();
                        expr = self.alloc_expression(HirExprKind::NonNull(expr), next_ty, span);
                    }
                    return expr;
                }
                if declared_depth < refined_depth {
                    let value =
                        self.alloc_typed_expression(HirExprKind::Local(local), declared, span);
                    return self.alloc_expression(
                        HirExprKind::Cast {
                            value,
                            target: self.arena.alloc(refined.clone()),
                            mode: CastMode::Static,
                        },
                        refined,
                        span,
                    );
                }
                return self.alloc_expression(HirExprKind::Local(local), refined, span);
            }
            return self.alloc_typed_expression(
                HirExprKind::Local(local),
                self.locals[local.0 as usize].ty,
                span,
            );
        }
        if self.implicit_receiver_has_member(name, false) {
            let synthetic = Expr {
                kind: ExprKind::Member {
                    object: Box::new(Expr {
                        kind: ExprKind::Ident("self".into()),
                        span,
                    }),
                    name: name.to_owned(),
                },
                span,
            };
            return self.lower_expression(&synthetic);
        }
        if let Some(global) = self.global_names.get(&symbol).copied() {
            return self.alloc_typed_expression(
                HirExprKind::Global(global),
                self.globals[global.0 as usize].ty,
                span,
            );
        }
        if let Some(function) = self.function_names.get(&symbol).copied() {
            if !self.direct_callee && !self.functions[function.0 as usize].witnesses.is_empty() {
                self.error("a constrained generic function must be called directly; use a typed closure to bind its type arguments before passing it as a value", span);
            }
            return self.alloc_expression(
                HirExprKind::Function(function),
                self.function_type(function),
                span,
            );
        }
        if let Some(builtin) = self.manifest.and_then(|manifest| manifest.resolve(name)) {
            self.check_literal_reference(builtin, span);
            let ty = self.native_callable_type(builtin);
            return self.alloc_expression(HirExprKind::Builtin(builtin), ty, span);
        }
        if self
            .manifest
            .is_some_and(|manifest| manifest.has_selector(name))
        {
            return self.alloc_expression(
                HirExprKind::Selector(symbol),
                ScriptType::Selector,
                span,
            );
        }
        if let Some(global) = self.global_names.get(&symbol).copied() {
            return self.alloc_typed_expression(
                HirExprKind::Global(global),
                self.globals[global.0 as usize].ty,
                span,
            );
        }
        if !self.external_functions.contains_key(&symbol) {
            self.error(
                format!(
                    "unknown identifier `{name}`; declare it or bind its module with `@` before use"
                ),
                span,
            );
            return self.alloc_expression(HirExprKind::Unresolved(symbol), ScriptType::Never, span);
        }
        let ty = self.external_function_type(symbol);
        self.alloc_expression(HirExprKind::Unresolved(symbol), ty, span)
    }

    fn lower_place(&mut self, expression: &Expr) -> Option<&'hir HirPlace<'hir>> {
        if matches!(expression.kind, ExprKind::Member { .. })
            && let Some(name) = flatten_selector(expression)
        {
            let symbol = self.symbol(&name);
            let root = self.symbol(name.split('.').next().unwrap_or(&name));
            if self.resolve_local(root).is_none()
                && !self.global_names.contains_key(&root)
                && let Some(global) = self.global_names.get(&symbol).copied()
            {
                return Some(self.arena.alloc(HirPlace::Global(global)));
            }
        }
        let place = match &expression.kind {
            ExprKind::Ident(name) => {
                let symbol = self.symbol(name);
                if let Some(local) = self.resolve_local(symbol) {
                    HirPlace::Local(local)
                } else if let Some((recv_local, _)) = self.implicit_receiver
                    && self.implicit_receiver_has_member(name, false)
                {
                    let object = self.arena.alloc(HirPlace::Local(recv_local));
                    HirPlace::Member {
                        object,
                        member: symbol,
                    }
                } else if let Some(global) = self.global_names.get(&symbol).copied() {
                    HirPlace::Global(global)
                } else {
                    self.error(format!("unknown assignment root `{name}`"), expression.span);
                    return None;
                }
            }
            ExprKind::Member { object, name } => {
                let object = self.lower_place(object)?;
                if let Some(ty) = self.place_read_type(object) {
                    let inner = match &ty {
                        ScriptType::Optional(inner) => inner.as_ref(),
                        other => other,
                    };
                    if inner == &ScriptType::Any {
                        self.error(
                            format!(
                                "cannot assign member `{name}` on value of type Any; narrow with `as!`, `as?`, or `is` first"
                            ),
                            expression.span,
                        );
                        return None;
                    }
                    if let ScriptType::Union(arms) = inner {
                        match self.resolve_union_member_write(arms, name, expression.span) {
                            UnionMemberWrite::Assignable(_) => {}
                            UnionMemberWrite::MissingField => {
                                self.error(
                                    format!(
                                        "cannot assign member `{name}` on union type {}; narrow with `is` or `when` first",
                                        format_type_for_diagnostic(self, inner)
                                    ),
                                    expression.span,
                                );
                                return None;
                            }
                            UnionMemberWrite::IncompatibleTypes => {
                                self.error(
                                    format!(
                                        "cannot assign member `{name}` on union type {} with incompatible field types; narrow with `is` or `when` first",
                                        format_type_for_diagnostic(self, inner)
                                    ),
                                    expression.span,
                                );
                                return None;
                            }
                        }
                    }
                    if let Some(fields) = partial_record_fields(&ty)
                        && !fields.contains_key(name)
                    {
                        self.error(
                            format!("unknown partial record field `{name}`"),
                            expression.span,
                        );
                        return None;
                    }
                    if !matches!(inner, ScriptType::Never | ScriptType::Union(_)) {
                        let resolved = match inner {
                            ScriptType::Named(sym) => self
                                .resolve_recursive_struct_named(*sym, None, expression.span)
                                .unwrap_or_else(|| inner.clone()),
                            _ => inner.clone(),
                        };
                        if member_type(&resolved, name).is_none() {
                            let ty_name = format_type_for_diagnostic(self, inner);
                            self.error(
                                format!("type `{ty_name}` has no field or property `{name}`"),
                                expression.span,
                            );
                            return None;
                        }
                    }
                }
                HirPlace::Member {
                    object,
                    member: self.symbol(name),
                }
            }
            ExprKind::TupleIndex { .. } => {
                self.error(
                    "cannot assign to tuple element; tuples are immutable",
                    expression.span,
                );
                return None;
            }
            _ => {
                self.error(
                    "assignment target must be a local, global, or member expression",
                    expression.span,
                );
                return None;
            }
        };
        Some(self.arena.alloc(place))
    }

    fn place_type(&self, place: &HirPlace<'hir>) -> Option<ScriptType> {
        match place {
            HirPlace::Local(local) => self
                .types
                .get(self.locals.get(local.0 as usize)?.ty)
                .cloned(),
            HirPlace::Global(global) => self
                .types
                .get(self.globals.get(global.0 as usize)?.ty)
                .cloned(),
            HirPlace::Member { object, member } => {
                let object = self.place_read_type(object)?;
                let name = self.symbols.resolve(*member)?;
                member_type(&object, name)
            }
        }
    }

    fn place_read_type(&self, place: &HirPlace<'hir>) -> Option<ScriptType> {
        match place {
            HirPlace::Local(local) => {
                self.locals.get(local.0 as usize)?;
                Some(self.effective_local_type(*local))
            }
            HirPlace::Global(global) => self
                .types
                .get(self.globals.get(global.0 as usize)?.ty)
                .cloned(),
            HirPlace::Member { object, member } => {
                let object = self.place_read_type(object)?;
                let name = self.symbols.resolve(*member)?;
                member_type(&object, name)
            }
        }
    }

    fn resolve_union_member_read(
        &mut self,
        arms: &[ScriptType],
        member: &str,
        safe: bool,
        span: Span,
    ) -> Option<(ScriptType, bool)> {
        let mut field_types = Vec::new();
        let mut any_partial = false;
        let mut any_non_partial = false;
        let mut saw_arm = false;
        for arm in arms {
            if matches!(arm, ScriptType::Never) {
                continue;
            }
            saw_arm = true;
            let resolved_arm = match arm {
                ScriptType::Named(sym) => self
                    .resolve_recursive_struct_named(*sym, None, span)
                    .unwrap_or_else(|| arm.clone()),
                other => other.clone(),
            };
            match &resolved_arm {
                ScriptType::Struct {
                    name,
                    arguments,
                    fields,
                    ..
                } => {
                    let field_ty = fields.get(member)?;
                    let unfolded = self.unfold_recursive_struct_type(
                        field_ty,
                        Some((*name, arguments.as_slice())),
                        span,
                    );
                    any_non_partial = true;
                    field_types.push(unfolded);
                }
                ScriptType::Record(fields) => {
                    let field_ty = fields.get(member)?;
                    let unfolded = self.unfold_recursive_struct_type(field_ty, None, span);
                    any_non_partial = true;
                    field_types.push(unfolded);
                }
                ScriptType::PartialRecord(fields) => {
                    let field_ty = fields.get(member)?;
                    let unfolded = self.unfold_recursive_struct_type(field_ty, None, span);
                    any_partial = true;
                    field_types.push(unfolded);
                }
                ScriptType::Optional(inner) if safe => {
                    let (inner_ty, inner_partial) = self.resolve_union_member_read(
                        std::slice::from_ref(inner.as_ref()),
                        member,
                        true,
                        span,
                    )?;
                    if inner_partial {
                        any_partial = true;
                    } else {
                        any_non_partial = true;
                    }
                    field_types.push(inner_ty);
                }
                ScriptType::Union(nested) => {
                    let (nested_ty, nested_partial) =
                        self.resolve_union_member_read(nested, member, safe, span)?;
                    if nested_partial {
                        any_partial = true;
                    } else {
                        any_non_partial = true;
                    }
                    field_types.push(nested_ty);
                }
                _ => return None,
            }
        }
        if !saw_arm || (any_partial && any_non_partial) {
            return None;
        }
        Some((assemble_type(field_types, false), any_partial))
    }

    fn resolve_union_member_write(
        &mut self,
        arms: &[ScriptType],
        member: &str,
        span: Span,
    ) -> UnionMemberWrite {
        let mut field_types = Vec::new();
        for arm in arms {
            if matches!(arm, ScriptType::Never) {
                continue;
            }
            let resolved_arm = match arm {
                ScriptType::Named(sym) => self
                    .resolve_recursive_struct_named(*sym, None, span)
                    .unwrap_or_else(|| arm.clone()),
                other => other.clone(),
            };
            match &resolved_arm {
                ScriptType::Struct {
                    name,
                    arguments,
                    fields,
                    ..
                } => {
                    let Some(field_ty) = fields.get(member) else {
                        return UnionMemberWrite::MissingField;
                    };
                    field_types.push(self.unfold_recursive_struct_type(
                        field_ty,
                        Some((*name, arguments.as_slice())),
                        span,
                    ));
                }
                ScriptType::Record(fields) => {
                    let Some(field_ty) = fields.get(member) else {
                        return UnionMemberWrite::MissingField;
                    };
                    field_types.push(self.unfold_recursive_struct_type(field_ty, None, span));
                }
                ScriptType::Union(nested) => {
                    match self.resolve_union_member_write(nested, member, span) {
                        UnionMemberWrite::Assignable(ty) => field_types.push(ty),
                        other => return other,
                    }
                }
                _ => return UnionMemberWrite::MissingField,
            }
        }
        if field_types.is_empty() {
            return UnionMemberWrite::MissingField;
        }
        if let Some(common) = field_types
            .iter()
            .find(|candidate| field_types.iter().all(|target| target.accepts(candidate)))
        {
            UnionMemberWrite::Assignable(common.clone())
        } else {
            UnionMemberWrite::IncompatibleTypes
        }
    }

    fn condition_refinements(
        &mut self,
        condition: &Expr,
    ) -> (
        BTreeMap<HirLocalId, ScriptType>,
        BTreeMap<HirLocalId, ScriptType>,
    ) {
        if let ExprKind::Not(value) = &condition.kind {
            let (truthy, falsy) = self.condition_refinements(value);
            return (falsy, truthy);
        }
        if let ExprKind::Cast { value, ty, mode } = &condition.kind
            && mode.is_type_test()
        {
            let ExprKind::Ident(name) = &value.kind else {
                return (BTreeMap::new(), BTreeMap::new());
            };
            let symbol = self.symbol(name);
            let Some(local) = self.resolve_local(symbol) else {
                return (BTreeMap::new(), BTreeMap::new());
            };
            if !self.can_smart_cast_local(local) {
                return (BTreeMap::new(), BTreeMap::new());
            }
            let Some(target) = self.type_from_ast_quiet(ty) else {
                return (BTreeMap::new(), BTreeMap::new());
            };
            let current = self.effective_local_type(local);
            let mut pos = BTreeMap::new();
            if let Some(narrowed) = narrow_positive(&current, &target) {
                pos.insert(local, narrowed);
            }
            let mut neg = BTreeMap::new();
            if let Some(narrowed) = narrow_negative(&current, &target) {
                neg.insert(local, narrowed);
            }
            return if *mode == CastMode::Is {
                (pos, neg)
            } else {
                (neg, pos)
            };
        }
        let ExprKind::Binary { left, op, right } = &condition.kind else {
            return (BTreeMap::new(), BTreeMap::new());
        };
        if *op == BinaryOp::And {
            let (mut lt, lf) = self.condition_refinements(left);
            self.refinements.push(lt.clone());
            let (rt, rf) = self.condition_refinements(right);
            self.refinements.pop();
            let mut falsy = BTreeMap::new();
            for (id, left_false_ty) in &lf {
                if let Some(right_false_ty) = rf.get(id).or_else(|| lt.get(id)) {
                    let joined = union_refinement_types(left_false_ty.clone(), right_false_ty.clone());
                    if joined != self.effective_local_type(*id) {
                        falsy.insert(*id, joined);
                    }
                }
            }
            lt.extend(rt);
            return (lt, falsy);
        }
        if *op == BinaryOp::Or {
            let (lt, mut lf) = self.condition_refinements(left);
            self.refinements.push(lf.clone());
            let (rt, rf) = self.condition_refinements(right);
            self.refinements.pop();
            let mut truthy = BTreeMap::new();
            for (id, left_true_ty) in &lt {
                if let Some(right_true_ty) = rt.get(id).or_else(|| lf.get(id)) {
                    let joined = union_refinement_types(left_true_ty.clone(), right_true_ty.clone());
                    if joined != self.effective_local_type(*id) {
                        truthy.insert(*id, joined);
                    }
                }
            }
            lf.extend(rf);
            return (truthy, lf);
        }
        let name = match (&left.kind, &right.kind) {
            (ExprKind::Ident(name), _) if is_null_literal_expr(right) => name,
            (_, ExprKind::Ident(name)) if is_null_literal_expr(left) => name,
            _ => return (BTreeMap::new(), BTreeMap::new()),
        };
        let symbol = self.symbol(name);
        let Some(local) = self.resolve_local(symbol) else {
            return (BTreeMap::new(), BTreeMap::new());
        };
        if !self.can_smart_cast_local(local) {
            return (BTreeMap::new(), BTreeMap::new());
        }
        let current = self.effective_local_type(local);
        let Some(non_null) = strip_one_optional(&current) else {
            return (BTreeMap::new(), BTreeMap::new());
        };
        let narrowed = BTreeMap::from([(local, non_null)]);
        match op {
            BinaryOp::NotEqual => (narrowed, BTreeMap::new()),
            BinaryOp::Equal => (BTreeMap::new(), narrowed),
            _ => (BTreeMap::new(), BTreeMap::new()),
        }
    }

    pub(super) fn type_from_ast_quiet(&mut self, ty: &TypeExpr) -> Option<ScriptType> {
        let saved_errors = self.errors.len();
        let resolved = self.type_from_ast(ty);
        self.errors.truncate(saved_errors);
        resolved
    }

    pub(super) fn effective_local_type(&self, local: HirLocalId) -> ScriptType {
        self.refinements
            .iter()
            .rev()
            .find_map(|frame| frame.get(&local))
            .cloned()
            .or_else(|| self.types.get(self.locals[local.0 as usize].ty).cloned())
            .unwrap_or(ScriptType::Any)
    }

    pub(super) fn can_smart_cast_local(&self, local: HirLocalId) -> bool {
        let slot = &self.locals[local.0 as usize];
        if !slot.mutable {
            return true;
        }
        if self.closure_depth > 0 || self.closure_mutated_locals.contains(&local) {
            return false;
        }
        if self.current_function.is_some() {
            !self.function_closure_mutated_names.contains(&slot.name)
        } else {
            !self.entry_closure_mutated_names.contains(&slot.name)
        }
    }

    fn enter_closure(&mut self) -> Vec<Vec<(HirLocalId, ScriptType)>> {
        self.closure_depth += 1;
        let mut suspended = Vec::with_capacity(self.refinements.len());
        for frame in &mut self.refinements {
            let mut removed = Vec::new();
            let mutable_ids = frame
                .keys()
                .copied()
                .filter(|id| self.locals[id.0 as usize].mutable)
                .collect::<Vec<_>>();
            for id in mutable_ids {
                if let Some(ty) = frame.remove(&id) {
                    removed.push((id, ty));
                }
            }
            suspended.push(removed);
        }
        suspended
    }

    fn leave_closure(&mut self, suspended: Vec<Vec<(HirLocalId, ScriptType)>>) {
        self.closure_depth -= 1;
        for (frame, entries) in self.refinements.iter_mut().zip(suspended) {
            for (id, ty) in entries {
                if !self.closure_mutated_locals.contains(&id) {
                    frame.insert(id, ty);
                }
            }
        }
    }

    pub(super) fn prepare_entry_closure_mutations(&mut self, source: &Program) {
        let mut names = BTreeSet::new();
        for stmt in &source.statements {
            if !matches!(
                stmt,
                Stmt::Enum { .. }
                    | Stmt::TypeAlias { .. }
                    | Stmt::Struct { .. }
                    | Stmt::Function { .. }
            ) {
                collect_closure_mutated_in_stmt(stmt, false, &mut Vec::new(), &mut names);
            }
        }
        self.entry_closure_mutated_names = names
            .into_iter()
            .filter_map(|name| self.symbols.get(&name))
            .collect();
    }

    fn prepare_function_closure_mutations(&mut self, statements: &[Stmt]) {
        let mut names = BTreeSet::new();
        let mut scopes = Vec::new();
        for stmt in statements {
            collect_closure_mutated_in_stmt(stmt, false, &mut scopes, &mut names);
        }
        self.function_closure_mutated_names = names
            .into_iter()
            .filter_map(|name| self.symbols.get(&name))
            .collect();
    }

    fn invalidate_loop_mutated_refinements(&mut self, condition: &Expr, body: &Block) {
        let mut names = BTreeSet::new();
        collect_assigned_names_in_expr(condition, &mut names);
        collect_assigned_names_in_block(body, &mut names);
        self.invalidate_mutated_local_names(&names);
    }

    fn invalidate_loop_mutated_refinements_for_clauses(
        &mut self,
        clauses: &[crate::ast::IfLetClause],
        body: &Block,
    ) {
        let mut names = BTreeSet::new();
        for clause in clauses {
            match clause {
                crate::ast::IfLetClause::Let { value, .. }
                | crate::ast::IfLetClause::Condition(value) => {
                    collect_assigned_names_in_expr(value, &mut names);
                }
            }
        }
        collect_assigned_names_in_block(body, &mut names);
        self.invalidate_mutated_local_names(&names);
    }

    fn invalidate_mutated_local_names(&mut self, names: &BTreeSet<String>) {
        for name in names {
            let Some(symbol) = self.symbols.get(name) else {
                continue;
            };
            let Some(local) = self.resolve_local(symbol) else {
                continue;
            };
            if self.locals[local.0 as usize].mutable {
                for frame in &mut self.refinements {
                    frame.remove(&local);
                }
            }
        }
    }

    fn post_if_let_refinements(
        &mut self,
        clauses: &[crate::ast::IfLetClause],
        ast_else: Option<&Block>,
        hir_then: &HirBlock<'hir>,
        hir_else: Option<&HirBlock<'hir>>,
    ) -> BTreeMap<HirLocalId, ScriptType> {
        let then_falls = hir_then.flow(&self.types).falls_through;
        let else_falls = hir_else.is_none_or(|b| b.flow(&self.types).falls_through);
        if then_falls || !else_falls {
            return BTreeMap::new();
        }
        let [
            crate::ast::IfLetClause::Let {
                pattern,
                value: Expr {
                    kind: ExprKind::Ident(name),
                    ..
                },
                ..
            },
        ] = clauses
        else {
            return BTreeMap::new();
        };
        let is_null_pattern = matches!(pattern, crate::ast::Pattern::Null(_))
            || matches!(
                pattern,
                crate::ast::Pattern::Variant { name, payload, .. }
                    if name == "none" && payload.is_empty()
            );
        if !is_null_pattern {
            return BTreeMap::new();
        }
        let symbol = self.symbol(name);
        let Some(local) = self.resolve_local(symbol) else {
            return BTreeMap::new();
        };
        if !self.can_smart_cast_local(local) {
            return BTreeMap::new();
        }
        if let Some(else_blk) = ast_else {
            let mut assigned = BTreeSet::new();
            collect_assigned_names_in_block(else_blk, &mut assigned);
            if assigned.contains(name.as_str()) {
                return BTreeMap::new();
            }
        }
        let current = self.effective_local_type(local);
        let Some(non_null) = strip_one_optional(&current) else {
            return BTreeMap::new();
        };
        BTreeMap::from([(local, non_null)])
    }

    fn post_if_refinements(
        &mut self,
        condition: &Expr,
        ast_then: &Block,
        ast_else: Option<&Block>,
        hir_then: &HirBlock<'hir>,
        hir_else: Option<&HirBlock<'hir>>,
    ) -> BTreeMap<HirLocalId, ScriptType> {
        let then_falls = hir_then.flow(&self.types).falls_through;
        let else_falls = hir_else.is_none_or(|b| b.flow(&self.types).falls_through);
        if then_falls == else_falls {
            return BTreeMap::new();
        }
        let (mut truthy, mut falsy) = self.condition_refinements(condition);
        if !then_falls && else_falls {
            if let Some(else_blk) = ast_else {
                let mut assigned = BTreeSet::new();
                collect_assigned_names_in_block(else_blk, &mut assigned);
                falsy.retain(|id, _| {
                    self.can_smart_cast_local(*id)
                        && self
                            .symbols
                            .resolve(self.locals[id.0 as usize].name)
                            .is_none_or(|n| !assigned.contains(n))
                });
                if let [
                    Stmt::Expr(Expr {
                        kind:
                            ExprKind::If {
                                condition: inner_cond,
                                then_block: inner_ast_then,
                                else_block: inner_ast_else,
                            },
                        ..
                    }),
                ] = else_blk.statements.as_slice()
                    && let Some(hir_else_blk) = hir_else
                    && let [
                        HirStmt {
                            kind:
                                HirStmtKind::If {
                                    then_block: inner_hir_then,
                                    else_block: inner_hir_else,
                                    ..
                                },
                            ..
                        },
                    ] = hir_else_blk.statements
                {
                    self.refinements.push(falsy.clone());
                    let nested = self.post_if_refinements(
                        inner_cond,
                        inner_ast_then,
                        inner_ast_else.as_ref(),
                        inner_hir_then,
                        *inner_hir_else,
                    );
                    self.refinements.pop();
                    falsy.extend(nested);
                }
            } else {
                falsy.retain(|id, _| self.can_smart_cast_local(*id));
            }
            falsy
        } else {
            let mut assigned = BTreeSet::new();
            collect_assigned_names_in_block(ast_then, &mut assigned);
            truthy.retain(|id, _| {
                self.can_smart_cast_local(*id)
                    && self
                        .symbols
                        .resolve(self.locals[id.0 as usize].name)
                        .is_none_or(|n| !assigned.contains(n))
            });
            truthy
        }
    }

    pub(super) fn validate_type_test(
        &mut self,
        source: &ScriptType,
        target: &ScriptType,
        span: Span,
    ) {
        if *source == ScriptType::Never {
            return;
        }
        if *target == ScriptType::Never {
            self.error("cannot test for uninhabited type `Never` at runtime", span);
            return;
        }
        if !types_can_overlap_at_runtime(source, target)
            && !(is_numeric_scalar_type(source) && is_numeric_scalar_type(target))
        {
            self.error(
                format!(
                    "cannot test whether {} is {}; types are disjoint",
                    format_type_for_diagnostic(self, source),
                    format_type_for_diagnostic(self, target)
                ),
                span,
            );
            return;
        }
        if let Some(erased) = find_erased_type_test_error(self, source, target) {
            self.error(erased, span);
        }
    }

    fn numeric_sources(&self, value: &HirExpr<'hir>) -> BTreeSet<usize> {
        match value.kind {
            HirExprKind::Local(id) if self.inferred_numeric.contains(&id) => {
                BTreeSet::from([self.locals[id.0 as usize].span.start])
            }
            HirExprKind::UnaryMinus(value) => self.numeric_sources(value),
            HirExprKind::If { then_block, else_block, .. } => [then_block, else_block]
                .into_iter()
                .filter_map(HirBlock::tail_expression)
                .flat_map(|value| self.numeric_sources(value))
                .collect(),
            HirExprKind::Binary {
                left,
                right,
                op:
                    BinaryOp::Add
                    | BinaryOp::Subtract
                    | BinaryOp::Multiply
                    | BinaryOp::Divide
                    | BinaryOp::Remainder,
            } => {
                let mut sources = self.numeric_sources(left);
                sources.extend(self.numeric_sources(right));
                sources
            }
            _ => BTreeSet::new(),
        }
    }

    fn cast_source_type(&self, value: &HirExpr<'_>) -> ScriptType {
        if self.expression_type(value) == &ScriptType::Any {
            if let HirExprKind::Local(id) = value.kind
                && let Some(ty) = self.immutable_any_types.get(&id)
            {
                return ty.clone();
            }
            if let HirExprKind::Cast {
                value,
                target: ScriptType::Any,
                ..
            } = value.kind
            {
                return self.cast_source_type(value);
            }
        }
        self.expression_type(value).clone()
    }

    fn check_assignment(&mut self, expected: &ScriptType, actual: &ScriptType, span: Span) {
        if !expected.accepts(actual) {
            let help = if expected == &ScriptType::Int && actual == &ScriptType::Float {
                "; use `.toInt()` for an explicit numeric conversion"
            } else if expected == &ScriptType::Float && actual == &ScriptType::Int {
                "; use `.toFloat()` for an explicit numeric conversion"
            } else if actual == &ScriptType::Any {
                "; narrow Any with `as?` or validate it with `as!`"
            } else {
                ""
            };
            self.error(format!("expected {expected:?}, got {actual:?}{help}"), span);
        }
    }

    fn resolve_call(&mut self, expression: &Expr) -> ResolvedFunction {
        let ExprKind::Call { callee, .. } = &expression.kind else {
            return ResolvedFunction::Dynamic;
        };
        if let ExprKind::Ident(name) = &callee.kind {
            let name_sym = self.symbol(name);
            if self.resolve_local(name_sym).is_none()
                && self.implicit_receiver_has_member(name, true)
            {
                return ResolvedFunction::Dynamic;
            }
        }
        self.resolve_call_callee(callee)
    }

    fn resolve_call_callee(&mut self, callee: &Expr) -> ResolvedFunction {
        if let Some(builtin) = self.native_module_member(callee) {
            return ResolvedFunction::Builtin(builtin);
        }
        if matches!(callee.kind, ExprKind::Member { .. })
            && let Some(symbol) = self.external_selector(callee)
        {
            return ResolvedFunction::External(symbol);
        }
        if let ExprKind::Ident(name) = &callee.kind {
            let symbol = self.symbol(name);
            // Resolve calls in the same lexical order as ordinary identifiers.
            // A callable binding is a value invocation, even when it shadows a
            // function/native name or occupies a project-global slot.
            if self.resolve_local(symbol).is_some() || self.global_names.contains_key(&symbol) {
                return ResolvedFunction::Dynamic;
            }
            if let Some(function) = self.function_names.get(&symbol).copied() {
                return ResolvedFunction::User(function);
            }
            if let Some(builtin) = self.manifest.and_then(|manifest| manifest.resolve(name)) {
                return ResolvedFunction::Builtin(builtin);
            }
            return ResolvedFunction::External(symbol);
        }
        if let ExprKind::Symbol(name) = &callee.kind
            && let Some(member) = self
                .manifest
                .and_then(|manifest| manifest.resolve_static_method(name).ok())
        {
            return ResolvedFunction::Builtin(member.builtin);
        }
        if let ExprKind::Member { object, name } = &callee.kind
            && let Some(builtin) = flatten_selector(object)
                .and_then(|selector| {
                    self.manifest
                        .and_then(|manifest| manifest.resolve_selector(&selector, name))
                })
                .or_else(|| self.manifest.and_then(|manifest| manifest.resolve(name)))
        {
            return ResolvedFunction::Builtin(builtin);
        }
        ResolvedFunction::Dynamic
    }

    fn call_result(
        &mut self,
        function: ResolvedFunction,
        callee: &HirExpr<'_>,
        arguments: &[HirArgument<'hir>],
        explicit_types: &[ScriptType],
    ) -> ScriptType {
        if matches!(
            function,
            ResolvedFunction::External(_) | ResolvedFunction::Builtin(_)
        ) && let Some((type_parameters, _, result)) = self.generic_signature(function)
            && !type_parameters.is_empty()
        {
            let bindings = if explicit_types.is_empty() {
                self.infer_call_types(function, callee, arguments)
            } else {
                type_parameters
                    .into_iter()
                    .zip(explicit_types.iter().cloned())
                    .collect()
            };
            return self.substituted_type(&result, &bindings, callee.span);
        }
        match function {
            ResolvedFunction::User(_) => {
                let Some((parameters, inputs, result)) = self.generic_signature(function) else {
                    return ScriptType::Any;
                };
                let substitutions = if explicit_types.is_empty() {
                    infer_type_arguments(&inputs, arguments, |value| {
                        self.expression_type(value).clone()
                    })
                } else {
                    parameters
                        .into_iter()
                        .zip(explicit_types.iter().cloned())
                        .collect()
                };
                self.substituted_type(&result, &substitutions, callee.span)
            }
            ResolvedFunction::Builtin(builtin) => self
                .manifest
                .and_then(|manifest| manifest.signature(builtin))
                .map(|signature| signature.result.clone())
                .unwrap_or(ScriptType::Any),
            ResolvedFunction::External(symbol) => self
                .external_functions
                .get(&symbol)
                .map_or(ScriptType::Any, |signature| signature.result.clone()),
            ResolvedFunction::Dynamic => ScriptType::Any,
        }
    }

    fn generic_signature(
        &self,
        function: ResolvedFunction,
    ) -> Option<(Vec<SymbolId>, Vec<ScriptType>, ScriptType)> {
        match function {
            ResolvedFunction::Builtin(id) => self.manifest?.signature(id).and_then(|signature| {
                // Variadic generic inference is separate from fixed-arity calls.
                (signature.variadic.is_none()).then(|| {
                    (
                        signature.type_parameters(),
                        signature.parameters.clone(),
                        signature.result.clone(),
                    )
                })
            }),
            ResolvedFunction::User(id) => self.functions.get(id.0 as usize).map(|f| {
                (
                    f.type_parameters.clone(),
                    f.parameters.clone(),
                    f.result.clone(),
                )
            }),
            ResolvedFunction::External(symbol) => self.external_functions.get(&symbol).map(|f| {
                (
                    self.external_type_parameters
                        .get(&symbol)
                        .map_or_else(Vec::new, |parameters| parameters.to_vec()),
                    f.parameters.clone(),
                    f.result.clone(),
                )
            }),
            _ => None,
        }
    }

    fn infer_call_types(
        &self,
        function: ResolvedFunction,
        callee: &HirExpr<'_>,
        arguments: &[HirArgument<'_>],
    ) -> BTreeMap<SymbolId, ScriptType> {
        let mut bindings = BTreeMap::new();
        if let ResolvedFunction::Builtin(id) = function
            && let Some(receiver) = self
                .manifest
                .and_then(|m| m.signature(id))
                .and_then(|s| s.receiver.as_ref())
            && let HirExprKind::Member { object, .. } = callee.kind
        {
            infer_type_argument(receiver, self.expression_type(object), &mut bindings);
        }
        if let Some((_, parameters, _)) = self.generic_signature(function) {
            for (parameter, argument) in parameters.iter().zip(arguments) {
                infer_type_argument(
                    parameter,
                    self.expression_type(argument.value),
                    &mut bindings,
                );
            }
        }
        bindings
    }

    fn external_selector(&mut self, expression: &Expr) -> Option<SymbolId> {
        let name = flatten_selector(expression)?;
        if let Some(root) = self.symbols.get(name.split('.').next()?)
            && (self.resolve_local(root).is_some() || self.global_names.contains_key(&root))
        {
            return None;
        }
        if let Some(symbol) = self.symbols.get(&name)
            && self.external_functions.contains_key(&symbol)
        {
            return Some(symbol);
        }
        let ExprKind::Member { object, name } = &expression.kind else {
            return None;
        };
        let ExprKind::Ident(owner) = &object.kind else {
            return None;
        };
        if let Some(root) = self.symbols.get(owner)
            && (self.resolve_local(root).is_some() || self.global_names.contains_key(&root))
        {
            return None;
        }
        let statics = self.external_statics.clone();
        let candidates = statics
            .get_or_init(|| self.index_external_statics())
            .statics
            .get(owner.as_str())
            .map_or(&[][..], Vec::as_slice);
        for member in [format!("get#{name}"), name.clone()] {
            let mut matches = candidates
                .iter()
                .filter(|(candidate, _)| **candidate == *member)
                .map(|(_, symbol)| *symbol);
            let found = matches.next();
            if matches.next().is_some() {
                self.error(
                    format!("ambiguous imported extension `{owner}.{name}`"),
                    expression.span,
                );
                return None;
            }
            if found.is_some() {
                return found;
            }
        }
        None
    }

    fn index_external_statics(&self) -> ExternalStatics {
        let mut index = ExternalStatics::default();
        for symbol in self.external_functions.keys() {
            if self.external_receiver_functions.contains(symbol) {
                continue;
            }
            let Some(qualified) = self.symbols.resolve(*symbol) else {
                continue;
            };
            let extended = |owner: &str| -> Box<str> {
                owner
                    .split_once(".__extend#")
                    .map_or(owner, |(_, owner)| owner)
                    .into()
            };
            if let Some((owner, member)) = qualified.split_once("::") {
                index
                    .statics
                    .entry(extended(owner))
                    .or_default()
                    .push((member.into(), *symbol));
            }
            if let Some((owner, member)) = qualified.rsplit_once('.') {
                index
                    .members
                    .entry(owner.into())
                    .or_default()
                    .push(member.into());
            }
            if let Some((owner, member)) = qualified.rsplit_once("::") {
                index
                    .members
                    .entry(extended(owner))
                    .or_default()
                    .push(member.into());
            }
        }
        index
    }

    /// A qualified native name is a module member only when its root is not
    /// shadowed by a value binding. No host module name has special semantics.
    fn native_module_member(&self, expression: &Expr) -> Option<BuiltinId> {
        if !matches!(expression.kind, ExprKind::Member { .. }) {
            return None;
        }
        let name = flatten_selector(expression)?;
        if let Some(root) = self.symbols.get(name.split('.').next()?) {
            if self.resolve_local(root).is_some() || self.global_names.contains_key(&root) {
                return None;
            }
        }
        self.manifest?.resolve(&name)
    }

    /// `owner.name` backed by natives registered as `owner::get#name` /
    /// `owner::set#name` (accessor is `get` or `set`).
    fn native_property(&self, expression: &Expr, accessor: &str) -> Option<BuiltinId> {
        let ExprKind::Member { object, name } = &expression.kind else { return None };
        let ExprKind::Ident(owner) = &object.kind else { return None };
        if let Some(root) = self.symbols.get(owner)
            && (self.resolve_local(root).is_some() || self.global_names.contains_key(&root))
        {
            return None;
        }
        self.manifest?.resolve(&format!("{owner}::{accessor}#{name}"))
    }

    fn native_accessor_call(
        &mut self,
        builtin: BuiltinId,
        values: &[&'hir HirExpr<'hir>],
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let callee = self.alloc_expression(HirExprKind::Builtin(builtin), self.native_callable_type(builtin), span);
        let arguments = values
            .iter()
            .map(|value| HirArgument { label: None, value, span: value.span })
            .collect::<Vec<_>>();
        let result = self.manifest
            .and_then(|manifest| manifest.signature(builtin))
            .map_or(ScriptType::Any, |signature| signature.result.clone());
        self.alloc_expression(
            HirExprKind::Call {
                type_bindings: &[],
                callee,
                arguments: self.arena.alloc_slice_copy(&arguments),
                function: ResolvedFunction::Builtin(builtin),
            },
            result,
            span,
        )
    }

    pub(super) fn declare_hidden_local(&mut self, ty: ScriptType, span: Span) -> HirLocalId {
        let name = self.symbol("$tuple");
        let ty = self.types.intern(ty);
        let id = HirLocalId(self.locals.len() as u32);
        self.locals.push(HirLocal {
            name,
            ty,
            mutable: false,
            owner: self.current_function,
            span,
        });
        id
    }

    fn declare_pattern_error_bindings(
        &mut self,
        pattern: &crate::ast::TuplePattern,
        stmt_mutable: bool,
    ) {
        pattern.for_each_binding(|name, pat_mut, pat_span| {
            self.declare_local(name, ScriptType::Never, stmt_mutable || pat_mut, pat_span);
        });
    }

    fn lower_let_tuple(
        &mut self,
        mutable: bool,
        pattern: &crate::ast::TuplePattern,
        type_annotation: Option<&TypeExpr>,
        value: &Expr,
        span: Span,
        out: &mut Vec<&'hir HirStmt<'hir>>,
    ) {
        let mut seen = BTreeSet::new();
        pattern.for_each_binding(|name, _, pat_span| {
            if !seen.insert(name.to_owned()) {
                self.error(
                    format!("duplicate binding `{name}` in tuple pattern"),
                    pat_span,
                );
            }
        });
        let annotation = type_annotation.and_then(|ty| self.type_from_ast(ty));
        let value = self.lower_expression_expected(value, annotation.as_ref());
        let input_type = value.ty;
        let value = self.committed_value(value);
        let inferred = self.expression_type(value).clone();
        let ty = if let Some(ref expected) = annotation {
            self.check_assignment(expected, &inferred, value.span);
            expected.clone()
        } else {
            inferred
        };
        match pattern {
            crate::ast::TuplePattern::Wildcard(_) => {
                let tmp = self.declare_hidden_local(ty, span);
                let reference = self.alloc_typed_expression(
                    HirExprKind::Local(tmp),
                    self.locals[tmp.0 as usize].ty,
                    span,
                );
                let commit = (input_type == value.ty)
                    .then(|| self.statement_commit_call(reference))
                    .flatten();
                out.push(self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Let {
                        local: tmp,
                        value,
                        commit,
                    },
                    span,
                }));
            }
            crate::ast::TuplePattern::Unit(pat_span) => {
                if ty == ScriptType::Any {
                    self.error(
                        "cannot destructure value of type Any with unit pattern `()`; narrow with `as!`, `as?`, or `is` first",
                        *pat_span,
                    );
                } else if !matches!(ty, ScriptType::Unit | ScriptType::Never) {
                    self.error(
                        format!(
                            "cannot destructure value of type {} with unit pattern `()`",
                            format_type_for_diagnostic(self, &ty)
                        ),
                        *pat_span,
                    );
                }
                let tmp = self.declare_hidden_local(ty.clone(), span);
                let reference = self.alloc_typed_expression(
                    HirExprKind::Local(tmp),
                    self.locals[tmp.0 as usize].ty,
                    span,
                );
                let commit = (input_type == value.ty)
                    .then(|| self.statement_commit_call(reference))
                    .flatten();
                out.push(self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Let {
                        local: tmp,
                        value,
                        commit,
                    },
                    span,
                }));
            }
            crate::ast::TuplePattern::Ident {
                name,
                mutable: pat_mut,
                span: pat_span,
            } => {
                if annotation.is_none() && is_untyped_none(&ty) {
                    self.error(
                        format!(
                            "cannot infer the element type of `{name}` from `null`; add an explicit optional type"
                        ),
                        value.span,
                    );
                }
                let local = self.declare_local(name, ty, mutable || *pat_mut, *pat_span);
                let reference = self.alloc_typed_expression(
                    HirExprKind::Local(local),
                    self.locals[local.0 as usize].ty,
                    span,
                );
                let commit = (input_type == value.ty)
                    .then(|| self.statement_commit_call(reference))
                    .flatten();
                out.push(self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Let {
                        local,
                        value,
                        commit,
                    },
                    span,
                }));
            }
            crate::ast::TuplePattern::Tuple { .. } => {
                let root_local = self.declare_hidden_local(ty.clone(), span);
                let reference = self.alloc_typed_expression(
                    HirExprKind::Local(root_local),
                    self.locals[root_local.0 as usize].ty,
                    span,
                );
                let commit = (input_type == value.ty)
                    .then(|| self.statement_commit_call(reference))
                    .flatten();
                out.push(self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Let {
                        local: root_local,
                        value,
                        commit,
                    },
                    span,
                }));
                self.bind_tuple_pattern(
                    pattern,
                    root_local,
                    &ty,
                    mutable,
                    annotation.is_some(),
                    out,
                );
            }
        }
    }

    fn tuple_pattern_shape_type(pattern: &crate::ast::TuplePattern) -> ScriptType {
        match pattern {
            crate::ast::TuplePattern::Wildcard(_) | crate::ast::TuplePattern::Ident { .. } => {
                ScriptType::Any
            }
            crate::ast::TuplePattern::Unit(_) => ScriptType::Unit,
            crate::ast::TuplePattern::Tuple { elements, .. } => ScriptType::TupleOf(
                elements
                    .iter()
                    .map(Self::tuple_pattern_shape_type)
                    .collect(),
            ),
        }
    }

    fn bind_tuple_pattern(
        &mut self,
        pattern: &crate::ast::TuplePattern,
        source_local: HirLocalId,
        source_ty: &ScriptType,
        stmt_mutable: bool,
        has_annotation: bool,
        out: &mut Vec<&'hir HirStmt<'hir>>,
    ) {
        let crate::ast::TuplePattern::Tuple {
            elements,
            span: pat_span,
        } = pattern
        else {
            return;
        };
        match source_ty {
            ScriptType::TupleOf(elem_types) => {
                if elem_types.len() != elements.len() {
                    self.error(
                        format!(
                            "tuple pattern has {} elements, but value has tuple type of length {}",
                            elements.len(),
                            elem_types.len()
                        ),
                        *pat_span,
                    );
                    self.declare_pattern_error_bindings(pattern, stmt_mutable);
                    return;
                }
                for (index, sub_pattern) in elements.iter().enumerate() {
                    self.bind_tuple_element(
                        sub_pattern,
                        source_local,
                        index as u32,
                        &elem_types[index],
                        stmt_mutable,
                        has_annotation,
                        out,
                    );
                }
            }
            ScriptType::Tuple => {
                let shape_elems: Vec<ScriptType> = elements
                    .iter()
                    .map(Self::tuple_pattern_shape_type)
                    .collect();
                let shape_ty = ScriptType::TupleOf(shape_elems.clone());
                let source_ref = self.alloc_typed_expression(
                    HirExprKind::Local(source_local),
                    self.locals[source_local.0 as usize].ty,
                    *pat_span,
                );
                let check = self.alloc_expression(
                    HirExprKind::Cast {
                        value: source_ref,
                        target: self.arena.alloc(shape_ty.clone()),
                        mode: CastMode::Forced,
                    },
                    shape_ty.clone(),
                    *pat_span,
                );
                let checked_local = self.declare_hidden_local(shape_ty, *pat_span);
                out.push(self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Let {
                        local: checked_local,
                        value: check,
                        commit: None,
                    },
                    span: *pat_span,
                }));
                for (index, (sub_pattern, elem_ty)) in
                    elements.iter().zip(shape_elems.iter()).enumerate()
                {
                    self.bind_tuple_element(
                        sub_pattern,
                        checked_local,
                        index as u32,
                        elem_ty,
                        stmt_mutable,
                        has_annotation,
                        out,
                    );
                }
            }
            ScriptType::Any => {
                self.error(
                    "cannot destructure value of type Any with tuple pattern; narrow with `as!`, `as?`, or `is` first",
                    *pat_span,
                );
                self.declare_pattern_error_bindings(pattern, stmt_mutable);
            }
            ScriptType::Never => {
                self.declare_pattern_error_bindings(pattern, stmt_mutable);
            }
            other => {
                self.error(
                    format!(
                        "cannot destructure non-tuple type {} with tuple pattern",
                        format_type_for_diagnostic(self, other)
                    ),
                    *pat_span,
                );
                self.declare_pattern_error_bindings(pattern, stmt_mutable);
            }
        }
    }

    fn bind_tuple_element(
        &mut self,
        sub_pattern: &crate::ast::TuplePattern,
        parent_local: HirLocalId,
        index: u32,
        elem_ty: &ScriptType,
        stmt_mutable: bool,
        has_annotation: bool,
        out: &mut Vec<&'hir HirStmt<'hir>>,
    ) {
        match sub_pattern {
            crate::ast::TuplePattern::Wildcard(_) => {}
            crate::ast::TuplePattern::Unit(pat_span) => {
                if *elem_ty == ScriptType::Any {
                    self.error(
                        "cannot destructure value of type Any with unit pattern `()`; narrow with `as!`, `as?`, or `is` first",
                        *pat_span,
                    );
                } else if !matches!(elem_ty, ScriptType::Unit | ScriptType::Never) {
                    self.error(
                        format!(
                            "cannot destructure value of type {} with unit pattern `()`",
                            format_type_for_diagnostic(self, elem_ty)
                        ),
                        *pat_span,
                    );
                }
            }
            crate::ast::TuplePattern::Ident {
                name,
                mutable: pat_mut,
                span: pat_span,
            } => {
                if !has_annotation && is_untyped_none(elem_ty) {
                    self.error(
                        format!(
                            "cannot infer the element type of `{name}` from `null`; add an explicit optional type"
                        ),
                        *pat_span,
                    );
                }
                let parent_ref = self.alloc_typed_expression(
                    HirExprKind::Local(parent_local),
                    self.locals[parent_local.0 as usize].ty,
                    *pat_span,
                );
                let elem_expr = self.alloc_expression(
                    HirExprKind::TupleIndex {
                        object: parent_ref,
                        index,
                        safe: false,
                    },
                    elem_ty.clone(),
                    *pat_span,
                );
                let local = self.declare_local(
                    name,
                    elem_ty.clone(),
                    stmt_mutable || *pat_mut,
                    *pat_span,
                );
                out.push(self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Let {
                        local,
                        value: elem_expr,
                        commit: None,
                    },
                    span: *pat_span,
                }));
            }
            crate::ast::TuplePattern::Tuple { span: pat_span, .. } => {
                let parent_ref = self.alloc_typed_expression(
                    HirExprKind::Local(parent_local),
                    self.locals[parent_local.0 as usize].ty,
                    *pat_span,
                );
                let elem_expr = self.alloc_expression(
                    HirExprKind::TupleIndex {
                        object: parent_ref,
                        index,
                        safe: false,
                    },
                    elem_ty.clone(),
                    *pat_span,
                );
                let sub_local = self.declare_hidden_local(elem_ty.clone(), *pat_span);
                out.push(self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Let {
                        local: sub_local,
                        value: elem_expr,
                        commit: None,
                    },
                    span: *pat_span,
                }));
                self.bind_tuple_pattern(
                    sub_pattern,
                    sub_local,
                    elem_ty,
                    stmt_mutable,
                    has_annotation,
                    out,
                );
            }
        }
    }

    fn declare_local(
        &mut self,
        name: &str,
        ty: ScriptType,
        mutable: bool,
        span: Span,
    ) -> HirLocalId {
        let name = self.symbol(name);
        let ty = self.types.intern(ty);
        if self.current_function.is_none()
            && let Some(slot) = self.entry_slots.get(&span.start).copied()
            && self.locals[slot.0 as usize].name == name
            && self.locals[slot.0 as usize].span == span
        {
            self.locals[slot.0 as usize].ty = ty;
            self.scopes
                .last_mut()
                .expect("entry scope")
                .insert(name, slot);
            return slot;
        }
        let id = HirLocalId(self.locals.len() as u32);
        self.locals.push(HirLocal {
            name,
            ty,
            mutable,
            owner: self.current_function,
            span,
        });
        self.scopes
            .last_mut()
            .expect("HIR lowering always has a lexical scope")
            .insert(name, id);
        id
    }

    fn resolve_local(&self, name: SymbolId) -> Option<HirLocalId> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(&name).copied())
            .or_else(|| {
                if self.current_function.is_some() {
                    return None;
                }
                let position = self.inference_entry?;
                self.entry_bindings
                    .get(&name)?
                    .iter()
                    .rev()
                    .find_map(|(declaration, id)| (*declaration < position).then_some(*id))
            })
    }

    fn type_from_ast(&mut self, ty: &TypeExpr) -> Option<ScriptType> {
        if self.type_depth == 0 {
            let mut work = self.type_work;
            let admission = type_admission::admit(self, ty, &mut work);
            self.type_work = work;
            if let Err(error) = admission {
                self.errors.push(error);
                return None;
            }
        }
        if !self.charge_work(ty.span) {
            return None;
        }
        if self.type_depth >= crate::limits::MAX_SYNTAX_DEPTH {
            self.error("compiler type nesting budget exceeded", ty.span);
            return None;
        }
        self.type_depth += 1;
        let result = self.type_from_ast_inner(ty);
        self.type_depth -= 1;
        if let Some(result) = &result
            && let Err(errors) = inference::check_type(result, &mut self.type_work, ty.span)
        {
            self.errors.extend(errors);
            return None;
        }
        result
    }

    fn type_from_ast_inner(&mut self, ty: &TypeExpr) -> Option<ScriptType> {
        match &ty.kind {
            TypeExprKind::Member { .. } => {
                self.error(
                    "associated type projection requires a known protocol implementation context",
                    ty.span,
                );
                None
            }
            TypeExprKind::Qualified { owner, .. } => self.type_from_ast(owner),
            TypeExprKind::Unit => Some(ScriptType::Unit),
            TypeExprKind::Tuple(values) if values.is_empty() => Some(ScriptType::Unit),
            TypeExprKind::Tuple(values) => Some(ScriptType::TupleOf(
                values
                    .iter()
                    .map(|ty| self.type_from_ast(ty))
                    .collect::<Option<_>>()?,
            )),
            TypeExprKind::Union(values) => {
                let is_indirection = values.len() >= 2;
                if is_indirection {
                    self.type_indirection_depth += 1;
                }
                let mut alternatives = Vec::with_capacity(values.len());
                for value in values {
                    let Some(ty) = self.type_from_ast(value) else {
                        if is_indirection {
                            self.type_indirection_depth -= 1;
                        }
                        return None;
                    };
                    match ty {
                        ScriptType::Union(types) => {
                            for ty in types {
                                if !alternatives.contains(&ty) {
                                    alternatives.push(ty);
                                }
                            }
                        }
                        ScriptType::Never => {}
                        ty => {
                            if !alternatives.contains(&ty) {
                                alternatives.push(ty);
                            }
                        }
                    }
                }
                if is_indirection {
                    self.type_indirection_depth -= 1;
                }
                Some(match alternatives.len() {
                    0 => ScriptType::Never,
                    1 => alternatives.pop().expect("one union alternative"),
                    _ => ScriptType::Union(alternatives),
                })
            }
            TypeExprKind::Function {
                contexts,
                receiver,
                parameters,
                result,
            } => {
                self.type_indirection_depth += 1;
                let checked_contexts: Vec<ScriptType> = if contexts.len() > u8::MAX as usize {
                    self.error("too many `@:context` types (maximum 255)", ty.span);
                    Vec::new()
                } else {
                    match contexts
                        .iter()
                        .map(|ctx_ty| self.type_from_ast(ctx_ty))
                        .collect::<Option<Vec<_>>>()
                    {
                        Some(v) => v,
                        None => {
                            self.type_indirection_depth -= 1;
                            return None;
                        }
                    }
                };
                for j in 1..checked_contexts.len() {
                    if (0..j).any(|i| {
                        checked_contexts[i] == checked_contexts[j]
                            || (checked_contexts[i] != ScriptType::Any
                                && checked_contexts[j] != ScriptType::Any
                                && checked_contexts[i].accepts(&checked_contexts[j])
                                && checked_contexts[j].accepts(&checked_contexts[i]))
                    }) {
                        self.error(
                            format!(
                                "duplicate context type `{}` in `@:context(...)` function type",
                                format_type_for_diagnostic(self, &checked_contexts[j])
                            ),
                            contexts[j].span,
                        );
                    }
                }
                let lowered_receiver = match receiver {
                    Some(receiver) => match self.type_from_ast(receiver) {
                        Some(r) => Some(Box::new(r)),
                        None => {
                            self.type_indirection_depth -= 1;
                            return None;
                        }
                    },
                    None => None,
                };
                let lowered_parameters = match parameters
                    .iter()
                    .map(|ty| self.type_from_ast(ty))
                    .collect::<Option<Vec<_>>>()
                {
                    Some(p) => p,
                    None => {
                        self.type_indirection_depth -= 1;
                        return None;
                    }
                };
                let lowered_result = match self.type_from_ast(result) {
                    Some(r) => Box::new(r),
                    None => {
                        self.type_indirection_depth -= 1;
                        return None;
                    }
                };
                self.type_indirection_depth -= 1;
                Some(ScriptType::Callable {
                    contexts: checked_contexts,
                    receiver: lowered_receiver,
                    parameters: lowered_parameters,
                    result: lowered_result,
                })
            }
            TypeExprKind::Named(name) => {
                if let Some(parameter) = self
                    .type_parameters
                    .iter()
                    .rev()
                    .find_map(|parameters| parameters.get(name))
                {
                    if let Err(errors) =
                        inference::check_type(parameter, &mut self.type_work, ty.span)
                    {
                        self.errors.extend(errors);
                        return None;
                    }
                    return Some(parameter.clone());
                }
                self.require_named_type(name, &[], ty.span)
            }
            TypeExprKind::Applied { name, arguments } => {
                if name.starts_with("Self.") {
                    self.error(
                        "associated type projection requires a known protocol implementation context",
                        ty.span,
                    );
                    return None;
                }
                let is_indirection = matches!(name.as_str(), "Optional" | "List" | "Map");
                if is_indirection {
                    self.type_indirection_depth += 1;
                }
                let arguments = arguments
                    .iter()
                    .map(|argument| self.type_from_ast(argument))
                    .collect::<Option<Vec<_>>>();
                if is_indirection {
                    self.type_indirection_depth -= 1;
                }
                let arguments = arguments?;
                self.require_named_type(name, &arguments, ty.span)
            }
            TypeExprKind::Nullable(inner) => {
                self.type_indirection_depth += 1;
                let inner = self.type_from_ast(inner);
                self.type_indirection_depth -= 1;
                let inner = inner?;
                Some(match inner {
                    ScriptType::Optional(inner) => ScriptType::Optional(inner),
                    inner => ScriptType::Optional(Box::new(inner)),
                })
            }
            TypeExprKind::List(inner) => {
                self.type_indirection_depth += 1;
                let inner = self.type_from_ast(inner);
                self.type_indirection_depth -= 1;
                Some(ScriptType::List(Box::new(inner?)))
            }
            TypeExprKind::Record(fields) => Some(ScriptType::Record(
                fields
                    .iter()
                    .map(|field| Some((field.name.clone(), self.type_from_ast(&field.ty)?)))
                    .collect::<Option<_>>()?,
            )),
        }
    }

    fn require_named_type(
        &mut self,
        name: &str,
        arguments: &[ScriptType],
        span: Span,
    ) -> Option<ScriptType> {
        let previous_errors = self.errors.len();
        let resolved = self.instantiate_named_type(name, arguments, span);
        if resolved.is_none() && self.errors.len() == previous_errors {
            let assoc_hint = self.current_function.and_then(|fn_id| {
                let fn_sym = self.functions.get(fn_id.0 as usize)?.name;
                let fn_name = self.symbols.resolve(fn_sym)?;
                let (_, rest) = fn_name.split_once("::protocol#")?;
                let (proto, _) = rest.split_once('#')?;
                let proto = proto.split_once('<').map_or(proto, |(base, _)| base);
                self.protocol_associated_types
                    .get(proto)
                    .is_some_and(|assocs| assocs.contains(name))
                    .then_some(())
            });
            if assoc_hint.is_some() {
                self.error(
                    format!(
                        "unknown type `{name}`; use `Self.{name}` to refer to associated type `{name}`"
                    ),
                    span,
                );
            } else {
                self.error(
                    format!(
                        "unknown type `{name}`; declare or import the type before using it"
                    ),
                    span,
                );
            }
        }
        resolved
    }

    fn instantiate_named_type(
        &mut self,
        name: &str,
        arguments: &[ScriptType],
        span: Span,
    ) -> Option<ScriptType> {
        if !self.charge_work(span) {
            return None;
        }
        for argument in arguments {
            if let Err(errors) = inference::check_type(argument, &mut self.type_work, span) {
                self.errors.extend(errors);
                return None;
            }
        }
        if let Some(symbol) = self
            .manifest
            .and_then(|manifest| manifest.native_enum(name))
            && let Some(schema) = self.native_enum_schemas.get(&symbol).copied()
        {
            let ScriptType::Enum {
                arguments: parameters,
                ..
            } = schema
            else {
                unreachable!("enum schema index")
            };
            if parameters.len() != arguments.len() {
                self.error(
                    format!(
                        "native enum `{name}` expects {} type arguments",
                        parameters.len()
                    ),
                    span,
                );
                return None;
            }
            if parameters.is_empty() {
                return Some((*schema).clone());
            }
            let mut substitutions = BTreeMap::new();
            for (parameter, argument) in parameters.iter().zip(arguments) {
                if let ScriptType::TypeParameter(name) = parameter {
                    substitutions.insert(*name, argument.clone());
                } else if parameter != argument {
                    self.error(
                        format!("native enum `{name}` has incompatible type arguments"),
                        span,
                    );
                    return None;
                }
            }
            return Some(self.substituted_type(schema, &substitutions, span));
        }
        if let Some(declaration) = self.enum_declaration(name).cloned() {
            let Stmt::Enum {
                type_parameters: parameters,
                variants,
                ..
            } = declaration.as_ref()
            else {
                unreachable!("enum declaration lookup");
            };
            if parameters.len() != arguments.len() {
                self.error(
                    format!(
                        "enum `{name}` expects {} type arguments; provide an explicit type context",
                        parameters.len()
                    ),
                    span,
                );
                return None;
            }
            if self.type_expansions.iter().any(|(v, _)| v == name) {
                self.error("recursive enum payloads are not supported yet", span);
                return None;
            }
            self.type_expansions
                .push((name.to_string(), self.type_indirection_depth));
            self.type_parameters.push(
                parameters
                    .iter()
                    .cloned()
                    .zip(arguments.iter().cloned())
                    .collect(),
            );
            let mut payloads = BTreeMap::new();
            for variant in variants {
                let fields = variant
                    .fields
                    .iter()
                    .filter_map(|field| self.type_from_ast(field))
                    .collect();
                payloads.insert(variant.name.clone(), fields);
            }
            self.type_parameters.pop();
            self.type_expansions.pop();
            // Preserve the native Option ABI while the optional bytecode
            // operations are migrated to ordinary enum operations. The schema
            // itself is owned by std, just like every other enum declaration.
            if name == "Optional" {
                let [argument] = arguments else {
                    self.error("Optional<T> requires exactly one type argument", span);
                    return None;
                };
                return Some(ScriptType::Optional(Box::new(argument.clone())));
            }
            return Some(ScriptType::Enum {
                name: self.nominal_symbol(name),
                arguments: arguments.to_vec(),
                variants: payloads,
            });
        }
        let builtin = match name {
            "Any" => Some(ScriptType::Any),
            "Never" => Some(ScriptType::Never),
            "Bool" => Some(ScriptType::Bool),
            "Int" => Some(ScriptType::Int),
            "UInt" => Some(ScriptType::UInt),
            "Float" => Some(ScriptType::Float),
            "Duration" => Some(ScriptType::Duration),
            "String" => Some(ScriptType::String),
            "TextTemplate" => Some(ScriptType::TextTemplate),
            "Ellipsis" => Some(ScriptType::Ellipsis),
            "Symbol" => Some(ScriptType::Symbol),
            "Selector" => Some(ScriptType::Selector),
            "Module" => Some(ScriptType::Module),
            "Function" => Some(ScriptType::Function),
            "Task" => Some(ScriptType::Task),
            _ => None,
        };
        if let Some(builtin) = builtin {
            if !arguments.is_empty() {
                self.error(
                    format!("type `{name}` does not accept type arguments"),
                    span,
                );
                return None;
            }
            return Some(builtin);
        }
        if name == "List" {
            if arguments.len() != 1 {
                self.error(
                    format!("type `{name}` expects exactly one type argument"),
                    span,
                );
                return None;
            }
            return Some(ScriptType::List(Box::new(arguments[0].clone())));
        }
        if name == "Map" {
            if arguments.len() != 2 {
                self.error(
                    "type `Map` expects exactly two type arguments; raw Map is not allowed",
                    span,
                );
                return None;
            }
            if arguments[0] != ScriptType::String {
                self.error("HKS maps currently require String keys", span);
                return None;
            }
            return Some(ScriptType::Map(
                Box::new(arguments[0].clone()),
                Box::new(arguments[1].clone()),
            ));
        }
        if let Some(declaration) = self.alias_declaration(name).cloned() {
            let (Stmt::Struct {
                type_parameters: parameters,
                ty,
                ..
            }
            | Stmt::TypeAlias {
                type_parameters: parameters,
                ty,
                ..
            }) = declaration.as_ref()
            else {
                unreachable!("alias declaration lookup");
            };
            if parameters.len() != arguments.len() {
                self.error(
                    format!(
                        "type `{name}` expects {} type arguments; raw generic types are not allowed",
                        parameters.len()
                    ),
                    span,
                );
                return None;
            }
            if self.invalid_type_declarations.contains(name) {
                return Some(ScriptType::Never);
            }
            if let Some((_, entry_indirection)) = self
                .type_expansions
                .iter()
                .rev()
                .find(|(expanded, _)| expanded == name)
            {
                if matches!(declaration.as_ref(), Stmt::Struct { .. })
                    && self.type_indirection_depth > *entry_indirection
                {
                    return Some(ScriptType::Named(self.nominal_symbol(name)));
                }
                self.error(
                    format!("recursive type alias `{name}` requires an indirection type"),
                    span,
                );
                return None;
            }
            self.type_expansions
                .push((name.to_string(), self.type_indirection_depth));
            self.type_parameters.push(
                parameters
                    .iter()
                    .cloned()
                    .zip(arguments.iter().cloned())
                    .collect(),
            );
            let body = self.type_from_ast(ty);
            self.type_parameters.pop();
            self.type_expansions.pop();
            let body = body?;
            let fields = match body {
                ScriptType::Record(fields) => fields,
                other => return Some(other),
            };
            let field_order = match &ty.kind {
                TypeExprKind::Record(ast_fields) => {
                    let mut seen = std::collections::HashSet::with_capacity(ast_fields.len());
                    ast_fields
                        .iter()
                        .filter(|field| seen.insert(field.name.as_str()))
                        .map(|field| field.name.clone())
                        .collect()
                }
                _ => fields.keys().cloned().collect(),
            };
            return Some(ScriptType::Struct {
                name: self.nominal_symbol(name),
                arguments: arguments.to_vec(),
                fields,
                field_order,
            });
        }
        if let Some(manifest) = self.manifest
            && let Some(symbol) = manifest.symbols().find(name)
            && let Some(ty) = manifest.foreign_nominal(symbol)
            && arguments.is_empty()
        {
            return Some(ty.clone());
        }
        let resolved = self
            .manifest
            .and_then(|manifest| manifest.symbols().find(name))
            .map(ScriptType::Named);
        resolved
    }

    fn alloc_expression(
        &mut self,
        kind: HirExprKind<'hir>,
        ty: ScriptType,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        if let Err(errors) = inference::check_type(&ty, &mut self.type_work, span) {
            self.errors.extend(errors);
            let ty = self.types.intern(ScriptType::Never);
            return self.alloc_typed_expression(kind, ty, span);
        }
        let ty = self.types.intern(ty);
        self.alloc_typed_expression(kind, ty, span)
    }

    fn alloc_typed_expression(
        &self,
        kind: HirExprKind<'hir>,
        ty: TypeId,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let expression = self.arena.alloc(HirExpr { kind, ty, span });
        if self.types.get(ty) == Some(&ScriptType::Never)
            && matches!(kind, HirExprKind::Call { .. })
        {
            self.arena.alloc(HirExpr {
                kind: HirExprKind::GuardNever(expression),
                ty,
                span,
            })
        } else {
            expression
        }
    }

    fn function_type(&self, function: HirFunctionId) -> ScriptType {
        let declaration = &self.functions[function.0 as usize];
        let ctx_count = declaration.call_spec.context_count as usize;
        if ctx_count > 0 {
            let skip = usize::from(declaration.has_self);
            let ctx_end = (skip + ctx_count).min(declaration.parameters.len());
            let contexts = declaration.parameters[skip..ctx_end].to_vec();
            let mut parameters = Vec::with_capacity(declaration.parameters.len() - contexts.len());
            if skip > 0 && !declaration.parameters.is_empty() {
                parameters.push(declaration.parameters[0].clone());
            }
            parameters.extend_from_slice(&declaration.parameters[ctx_end..]);
            ScriptType::Callable {
                contexts,
                receiver: None,
                parameters,
                result: Box::new(declaration.result.clone()),
            }
        } else {
            ScriptType::Callable {
                contexts: Vec::new(),
                receiver: None,
                parameters: declaration.parameters.clone(),
                result: Box::new(declaration.result.clone()),
            }
        }
    }

    fn external_function_type(&self, symbol: SymbolId) -> ScriptType {
        let Some(signature) = self.external_functions.get(&symbol) else {
            return ScriptType::Any;
        };
        let ctx_count = self
            .external_call_specs
            .get(&symbol)
            .map_or(0, |spec| spec.context_count as usize);
        if ctx_count > 0 {
            let is_recv = self.external_receiver_functions.contains(&symbol);
            let skip = usize::from(is_recv);
            let ctx_end = (skip + ctx_count).min(signature.parameters.len());
            let contexts = signature.parameters[skip..ctx_end].to_vec();
            let mut parameters = Vec::with_capacity(signature.parameters.len() - contexts.len());
            if skip > 0 && !signature.parameters.is_empty() {
                parameters.push(signature.parameters[0].clone());
            }
            parameters.extend_from_slice(&signature.parameters[ctx_end..]);
            ScriptType::Callable {
                contexts,
                receiver: None,
                parameters,
                result: Box::new(signature.result.clone()),
            }
        } else {
            ScriptType::Callable {
                contexts: Vec::new(),
                receiver: None,
                parameters: signature.parameters.clone(),
                result: Box::new(signature.result.clone()),
            }
        }
    }

    /// Synthesizes a tiny reordering wrapper lambda when a context-bearing callable value
    /// has the exact same set of context types as `expected`, but in a different order
    /// (e.g., `@:context(B, A) (P) -> R` passed to `@:context(A, B) (P) -> R`).
    fn coerce_context_callable_order(
        &mut self,
        expr: &'hir HirExpr<'hir>,
        expected: &ScriptType,
    ) -> &'hir HirExpr<'hir> {
        let expected_callable = match expected {
            ScriptType::Callable { .. } => expected,
            ScriptType::Optional(inner) if matches!(inner.as_ref(), ScriptType::Callable { .. }) => {
                inner.as_ref()
            }
            _ => return expr,
        };
        let ScriptType::Callable {
            contexts: exp_ctx,
            receiver: exp_recv,
            parameters: exp_params,
            result: exp_res,
        } = expected_callable
        else {
            return expr;
        };
        let ScriptType::Callable {
            contexts: act_ctx,
            receiver: act_recv,
            parameters: act_params,
            result: act_res,
        } = self.expression_type(expr).clone()
        else {
            return expr;
        };
        let Some(perm) = find_context_reorder_permutation(exp_ctx, &act_ctx) else {
            return expr;
        };
        let recv_ok = match (exp_recv, &act_recv) {
            (None, None) => true,
            (Some(e), Some(a)) => a.accepts(e),
            _ => false,
        };
        let params_ok = exp_params.len() == act_params.len()
            && exp_params
                .iter()
                .zip(&act_params)
                .all(|(e, a)| a.accepts(e));
        if !recv_ok || !params_ok || !exp_res.accepts(&act_res) {
            return expr;
        }
        let span = expr.span;
        let is_stateless_fn_ref = matches!(
            expr.kind,
            HirExprKind::Function(_) | HirExprKind::Unresolved(_)
        );
        let (fn_binding_stmt, inner_callee, call_function) = if is_stateless_fn_ref {
            let call_fn = match expr.kind {
                HirExprKind::Function(id) => ResolvedFunction::User(id),
                HirExprKind::Unresolved(sym) => ResolvedFunction::External(sym),
                _ => unreachable!(),
            };
            (None, expr, call_fn)
        } else {
            let fn_ty = self.expression_type(expr).clone();
            let fn_local = self.declare_hidden_local(fn_ty, span);
            let fn_ty_id = self.locals[fn_local.0 as usize].ty;
            let let_stmt = self.arena.alloc(HirStmt {
                kind: HirStmtKind::Let {
                    local: fn_local,
                    value: expr,
                    commit: None,
                },
                span,
            });
            let fn_ref = self.alloc_typed_expression(HirExprKind::Local(fn_local), fn_ty_id, span);
            (Some(let_stmt), fn_ref, ResolvedFunction::Dynamic)
        };

        let mut lambda_params =
            Vec::with_capacity(usize::from(exp_recv.is_some()) + exp_ctx.len() + exp_params.len());
        let recv_local = exp_recv.as_deref().map(|r| {
            let local = self.declare_hidden_local(r.clone(), span);
            lambda_params.push(local);
            local
        });
        let ctx_locals: Vec<HirLocalId> = exp_ctx
            .iter()
            .map(|c| {
                let local = self.declare_hidden_local(c.clone(), span);
                lambda_params.push(local);
                local
            })
            .collect();
        let param_locals: Vec<HirLocalId> = exp_params
            .iter()
            .map(|p| {
                let local = self.declare_hidden_local(p.clone(), span);
                lambda_params.push(local);
                local
            })
            .collect();

        let mut call_args = Vec::with_capacity(lambda_params.len());
        if let Some(r_local) = recv_local {
            let ty_id = self.locals[r_local.0 as usize].ty;
            call_args.push(HirArgument {
                label: None,
                value: self.alloc_typed_expression(HirExprKind::Local(r_local), ty_id, span),
                span,
            });
        }
        for exp_idx in perm {
            let c_local = ctx_locals[exp_idx];
            let ty_id = self.locals[c_local.0 as usize].ty;
            call_args.push(HirArgument {
                label: None,
                value: self.alloc_typed_expression(HirExprKind::Local(c_local), ty_id, span),
                span,
            });
        }
        for p_local in param_locals {
            let ty_id = self.locals[p_local.0 as usize].ty;
            call_args.push(HirArgument {
                label: None,
                value: self.alloc_typed_expression(HirExprKind::Local(p_local), ty_id, span),
                span,
            });
        }

        let call = self.alloc_expression(
            HirExprKind::Call {
                type_bindings: &[],
                callee: inner_callee,
                arguments: self.arena.alloc_slice_copy(&call_args),
                function: call_function,
            },
            (*act_res).clone(),
            span,
        );
        let body_stmt = self.arena.alloc(HirStmt {
            kind: HirStmtKind::Expr(call),
            span,
        });
        let body = self.arena.alloc(HirBlock {
            statements: self.arena.alloc_slice_copy(&[body_stmt]),
            span,
        });
        let wrapper_ty = ScriptType::Callable {
            contexts: exp_ctx.clone(),
            receiver: exp_recv.clone(),
            parameters: exp_params.clone(),
            result: act_res.clone(),
        };
        let wrapper = self.alloc_expression(
            HirExprKind::Lambda {
                parameters: self.arena.alloc_slice_copy(&lambda_params),
                body,
                return_value: !matches!(act_res.as_ref(), ScriptType::Unit | ScriptType::Never),
            },
            wrapper_ty.clone(),
            span,
        );
        if let Some(let_stmt) = fn_binding_stmt {
            let tail_stmt = self.arena.alloc(HirStmt {
                kind: HirStmtKind::Expr(wrapper),
                span,
            });
            let block = self.arena.alloc(HirBlock {
                statements: self.arena.alloc_slice_copy(&[let_stmt, tail_stmt]),
                span,
            });
            self.alloc_inline_block(block, wrapper_ty, span)
        } else {
            wrapper
        }
    }

    fn closure_result(&self, body: &HirBlock<'hir>) -> ScriptType {
        let flow = body.flow(&self.types);
        if let Some(result) = flow.returns.first() {
            return (*result).clone();
        }
        if !flow.falls_through {
            return ScriptType::Never;
        }
        body.tail_expression()
            .map_or(ScriptType::Unit, |value| self.expression_type(value).clone())
    }

    fn checked_callable_result(
        &mut self,
        body: &HirBlock<'hir>,
        expected: Option<&ScriptType>,
    ) -> ScriptType {
        let flow = body.flow(&self.types);
        let mut results = flow.returns.into_iter().cloned().collect::<Vec<_>>();
        if flow.falls_through {
            let tail = body.tail_expression()
                .map_or(ScriptType::Unit, |value| self.expression_type(value).clone());
            results.push(if expected == Some(&ScriptType::Unit) {
                ScriptType::Unit
            } else {
                tail
            });
        }
        let result = expected.cloned().unwrap_or_else(|| {
            results
                .iter()
                .find(|ty| **ty != ScriptType::Never)
                .cloned()
                .unwrap_or(ScriptType::Never)
        });
        for actual in results {
            self.check_assignment(&result, &actual, body.span);
        }
        result
    }

    fn resolve_recursive_struct_named(
        &mut self,
        sym: SymbolId,
        owner_struct: Option<(SymbolId, &[ScriptType])>,
        span: Span,
    ) -> Option<ScriptType> {
        let resolved_name = self.symbols.resolve(sym)?.to_owned();
        let decl_name = if matches!(
            self.type_declaration(&resolved_name).map(Arc::as_ref),
            Some(Stmt::Struct { .. })
        ) {
            Some(resolved_name)
        } else if resolved_name.contains(':') {
            let candidates: Vec<String> = self
                .external_types
                .iter()
                .filter(|(_, stmt)| matches!(stmt.as_ref(), Stmt::Struct { .. }))
                .map(|(k, _)| k.clone())
                .collect();
            candidates
                .into_iter()
                .find(|candidate| self.nominal_symbol(candidate) == sym)
        } else {
            None
        }?;
        let param_count = match self.type_declaration(&decl_name).map(Arc::as_ref) {
            Some(Stmt::Struct {
                type_parameters, ..
            }) => type_parameters.len(),
            _ => return None,
        };
        let args: &[ScriptType] = if let Some((owner_sym, owner_args)) = owner_struct
            && owner_sym == sym
            && owner_args.len() == param_count
        {
            owner_args
        } else if param_count == 0 {
            &[]
        } else {
            return None;
        };
        self.instantiate_named_type(&decl_name, args, span)
    }

    fn unfold_recursive_struct_type(
        &mut self,
        ty: &ScriptType,
        owner_struct: Option<(SymbolId, &[ScriptType])>,
        span: Span,
    ) -> ScriptType {
        if !type_contains_named(ty) {
            return ty.clone();
        }
        match ty {
            ScriptType::Named(sym) => self
                .resolve_recursive_struct_named(*sym, owner_struct, span)
                .unwrap_or_else(|| ty.clone()),
            ScriptType::Optional(inner) => ScriptType::Optional(Box::new(
                self.unfold_recursive_struct_type(inner, owner_struct, span),
            )),
            ScriptType::List(inner) => ScriptType::List(Box::new(
                self.unfold_recursive_struct_type(inner, owner_struct, span),
            )),
            ScriptType::Map(key, value) => ScriptType::Map(
                Box::new(self.unfold_recursive_struct_type(key, owner_struct, span)),
                Box::new(self.unfold_recursive_struct_type(value, owner_struct, span)),
            ),
            ScriptType::TupleOf(items) => ScriptType::TupleOf(
                items
                    .iter()
                    .map(|item| self.unfold_recursive_struct_type(item, owner_struct, span))
                    .collect(),
            ),
            ScriptType::Union(arms) => ScriptType::Union(
                arms.iter()
                    .map(|arm| self.unfold_recursive_struct_type(arm, owner_struct, span))
                    .collect(),
            ),
            ScriptType::Callable {
                contexts,
                receiver,
                parameters,
                result,
            } => ScriptType::Callable {
                contexts: contexts
                    .iter()
                    .map(|ctx| self.unfold_recursive_struct_type(ctx, owner_struct, span))
                    .collect(),
                receiver: receiver.as_deref().map(|recv| {
                    Box::new(self.unfold_recursive_struct_type(recv, owner_struct, span))
                }),
                parameters: parameters
                    .iter()
                    .map(|param| self.unfold_recursive_struct_type(param, owner_struct, span))
                    .collect(),
                result: Box::new(self.unfold_recursive_struct_type(result, owner_struct, span)),
            },
            ScriptType::Record(fields) => ScriptType::Record(
                fields
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            self.unfold_recursive_struct_type(v, owner_struct, span),
                        )
                    })
                    .collect(),
            ),
            ScriptType::PartialRecord(fields) => ScriptType::PartialRecord(
                fields
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            self.unfold_recursive_struct_type(v, owner_struct, span),
                        )
                    })
                    .collect(),
            ),
            _ => ty.clone(),
        }
    }

    fn expression_type(&self, expression: &HirExpr<'hir>) -> &ScriptType {
        self.types
            .get(expression.ty)
            .expect("HIR expression type is interned")
    }

    fn any_type(&mut self) -> TypeId {
        self.types.intern(ScriptType::Any)
    }

    fn error(&mut self, message: impl Into<String>, span: Span) {
        self.errors.push(LoweringError {
            message: message.into(),
            span,
        });
    }
}

fn type_contains_named(ty: &ScriptType) -> bool {
    match ty {
        ScriptType::Named(_) => true,
        ScriptType::Optional(inner) | ScriptType::List(inner) => type_contains_named(inner),
        ScriptType::Map(key, value) => type_contains_named(key) || type_contains_named(value),
        ScriptType::TupleOf(items) | ScriptType::Union(items) => {
            items.iter().any(type_contains_named)
        }
        ScriptType::Callable {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            contexts.iter().any(type_contains_named)
                || receiver.as_deref().is_some_and(type_contains_named)
                || parameters.iter().any(type_contains_named)
                || type_contains_named(result)
        }
        ScriptType::Record(fields) | ScriptType::PartialRecord(fields) => {
            fields.values().any(type_contains_named)
        }
        _ => false,
    }
}

fn type_contains_any(ty: &ScriptType) -> bool {
    match ty {
        ScriptType::Any => true,
        ScriptType::Optional(inner) | ScriptType::List(inner) => type_contains_any(inner),
        ScriptType::Map(key, value) => type_contains_any(key) || type_contains_any(value),
        ScriptType::TupleOf(items) | ScriptType::Union(items) => {
            items.iter().any(type_contains_any)
        }
        ScriptType::Callable {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            contexts.iter().any(type_contains_any)
                || receiver.as_deref().is_some_and(type_contains_any)
                || parameters.iter().any(type_contains_any)
                || type_contains_any(result)
        }
        ScriptType::Record(fields) | ScriptType::PartialRecord(fields) => {
            fields.values().any(type_contains_any)
        }
        ScriptType::Struct {
            arguments, fields, ..
        } => arguments.iter().any(type_contains_any) || fields.values().any(type_contains_any),
        ScriptType::Enum {
            arguments,
            variants,
            ..
        } => {
            arguments.iter().any(type_contains_any)
                || variants.values().flatten().any(type_contains_any)
        }
        _ => false,
    }
}

enum UnionMemberWrite {
    Assignable(ScriptType),
    MissingField,
    IncompatibleTypes,
}

fn member_type(object: &ScriptType, member: &str) -> Option<ScriptType> {
    match object {
        ScriptType::Record(fields) | ScriptType::PartialRecord(fields) => {
            fields.get(member).cloned()
        }
        ScriptType::Struct { fields, .. } => fields.get(member).cloned(),
        ScriptType::Map(_, value) => Some((**value).clone()),
        ScriptType::Optional(inner) => member_type(inner, member),
        ScriptType::Union(arms) => {
            let mut field_types = Vec::new();
            for arm in arms {
                if matches!(arm, ScriptType::Never) {
                    continue;
                }
                match arm {
                    ScriptType::Struct { fields, .. } | ScriptType::Record(fields) => {
                        field_types.push(fields.get(member)?.clone());
                    }
                    ScriptType::Union(_) => {
                        field_types.push(member_type(arm, member)?);
                    }
                    _ => return None,
                }
            }
            if field_types.is_empty() {
                return None;
            }
            field_types
                .iter()
                .find(|candidate| field_types.iter().all(|target| target.accepts(candidate)))
                .cloned()
        }
        _ => None,
    }
}

fn partial_record_fields(ty: &ScriptType) -> Option<&BTreeMap<String, ScriptType>> {
    match ty {
        ScriptType::PartialRecord(fields) => Some(fields),
        ScriptType::Optional(inner) => partial_record_fields(inner),
        _ => None,
    }
}

fn duration_binary_type(op: BinaryOp, left: &ScriptType, right: &ScriptType) -> Option<ScriptType> {
    use BinaryOp::*;
    use ScriptType::Duration;
    let scalar =
        |ty: &ScriptType| matches!(ty, ScriptType::Int | ScriptType::UInt | ScriptType::Float);
    match op {
        Add | Subtract if left == &Duration && right == &Duration => Some(Duration),
        Multiply
            if (left == &Duration && scalar(right)) || (scalar(left) && right == &Duration) =>
        {
            Some(Duration)
        }
        Divide if left == &Duration && right == &Duration => Some(ScriptType::Float),
        Divide if left == &Duration && scalar(right) => Some(Duration),
        Equal | NotEqual | Less | LessEqual | Greater | GreaterEqual
            if left == &Duration && right == &Duration =>
        {
            Some(ScriptType::Bool)
        }
        _ => None,
    }
}

fn binary_type(op: BinaryOp, left: &ScriptType, right: &ScriptType) -> ScriptType {
    match op {
        BinaryOp::Add if left == &ScriptType::String && right == &ScriptType::String => {
            ScriptType::String
        }
        BinaryOp::And
        | BinaryOp::Or
        | BinaryOp::Equal
        | BinaryOp::NotEqual
        | BinaryOp::Less
        | BinaryOp::LessEqual
        | BinaryOp::Greater
        | BinaryOp::GreaterEqual => ScriptType::Bool,
        BinaryOp::Add
        | BinaryOp::Subtract
        | BinaryOp::Multiply
        | BinaryOp::Divide
        | BinaryOp::Remainder
            if left == right && matches!(left, ScriptType::Int | ScriptType::UInt) =>
        {
            left.clone()
        }
        BinaryOp::Add
        | BinaryOp::Subtract
        | BinaryOp::Multiply
        | BinaryOp::Divide
        | BinaryOp::Remainder => ScriptType::Float,
        BinaryOp::Colon => ScriptType::Any,
    }
}

fn join_types(left: ScriptType, right: ScriptType) -> ScriptType {
    use ScriptType::*;
    if left == right {
        return left;
    }
    match (left, right) {
        (Never, other) | (other, Never) => other,
        (Int, Float) | (Float, Int) => Float,
        (Optional(left), Optional(right)) => Optional(Box::new(join_types(*left, *right))),
        (Optional(left), right) | (right, Optional(left)) => {
            Optional(Box::new(join_types(*left, right)))
        }
        (Any, _) | (_, Any) => Any,
        (left, right) if left.accepts(&right) => left,
        (left, right) if right.accepts(&left) => right,
        (left, right) => Union(vec![left, right]),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CastCertainty {
    Always,
    Runtime,
    Impossible,
}

// Reference-backed containers can be mutated through aliases, even under let.
// Do not preserve their element/field types as flow evidence without alias analysis.
fn stable_cast_evidence(ty: &ScriptType) -> bool {
    matches!(
        ty,
        ScriptType::Unit
            | ScriptType::Bool
            | ScriptType::Int
            | ScriptType::UInt
            | ScriptType::Float
            | ScriptType::Duration
            | ScriptType::String
            | ScriptType::TextTemplate
            | ScriptType::Symbol
            | ScriptType::Selector
            | ScriptType::Module
            | ScriptType::Callable { .. }
    )
}

fn cast_certainty(source: &ScriptType, target: &ScriptType) -> CastCertainty {
    use CastCertainty::{Always, Impossible, Runtime};
    use ScriptType::*;

    if target == &Any || source == target || target.accepts(source) && source != &Any {
        return Always;
    }
    if source == &Any {
        return Runtime;
    }
    match (source, target) {
        (Int | UInt, Float) => Always,
        (Float, Int | UInt) | (Int, UInt) | (UInt, Int) => Runtime,
        (Optional(source), Optional(target)) => cast_certainty(source, target),
        (Optional(source), target) => match cast_certainty(source, target) {
            Impossible => Impossible,
            Always | Runtime => Runtime,
        },
        (source, Optional(target)) => cast_certainty(source, target),
        (Union(sources), target) => {
            let mut certainty = Always;
            for source in sources {
                match cast_certainty(source, target) {
                    Impossible => return Runtime,
                    Runtime => certainty = Runtime,
                    Always => {}
                }
            }
            certainty
        }
        (source, Union(targets)) => targets
            .iter()
            .map(|target| cast_certainty(source, target))
            .min_by_key(|certainty| match certainty {
                Always => 0,
                Runtime => 1,
                Impossible => 2,
            })
            .unwrap_or(Impossible),
        (List(source), List(target)) => cast_certainty(source, target),
        (Record(_) | PartialRecord(_), Record(_) | PartialRecord(_))
        | (Map(_, _), Record(_) | PartialRecord(_))
        | (Record(_) | PartialRecord(_), Map(_, _))
        | (Struct { .. }, Record(_) | PartialRecord(_))
        | (Record(_) | PartialRecord(_), Struct { .. }) => Runtime,
        (Named(source), Named(target)) if source == target => Always,
        _ => Impossible,
    }
}

fn is_untyped_none(ty: &ScriptType) -> bool {
    matches!(ty, ScriptType::Optional(inner) if inner.as_ref() == &ScriptType::Never)
}

fn place_root_local(place: &HirPlace<'_>) -> Option<HirLocalId> {
    match place {
        HirPlace::Local(local) => Some(*local),
        HirPlace::Global(_) => None,
        HirPlace::Member { object, .. } => place_root_local(object),
    }
}

fn infer_type_arguments<'hir>(
    parameters: &[ScriptType],
    arguments: &[HirArgument<'hir>],
    mut type_of: impl FnMut(&HirExpr<'hir>) -> ScriptType,
) -> BTreeMap<SymbolId, ScriptType> {
    let mut substitutions = BTreeMap::new();
    for (parameter, argument) in parameters.iter().zip(arguments) {
        infer_type_argument(parameter, &type_of(argument.value), &mut substitutions);
    }
    substitutions
}

fn collect_type_parameters(ty: &ScriptType, out: &mut BTreeSet<SymbolId>) {
    match ty {
        ScriptType::TypeParameter(sym) => {
            out.insert(*sym);
        }
        ScriptType::Optional(inner) | ScriptType::List(inner) => {
            collect_type_parameters(inner, out);
        }
        ScriptType::Map(k, v) => {
            collect_type_parameters(k, out);
            collect_type_parameters(v, out);
        }
        ScriptType::TupleOf(items) | ScriptType::Union(items) => {
            for item in items {
                collect_type_parameters(item, out);
            }
        }
        ScriptType::Record(fields) | ScriptType::PartialRecord(fields) => {
            for field in fields.values() {
                collect_type_parameters(field, out);
            }
        }
        ScriptType::Struct {
            arguments, fields, ..
        } => {
            for arg in arguments {
                collect_type_parameters(arg, out);
            }
            for field in fields.values() {
                collect_type_parameters(field, out);
            }
        }
        ScriptType::Enum {
            arguments,
            variants,
            ..
        } => {
            for arg in arguments {
                collect_type_parameters(arg, out);
            }
            for payload in variants.values() {
                for item in payload {
                    collect_type_parameters(item, out);
                }
            }
        }
        ScriptType::Callable {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            for c in contexts {
                collect_type_parameters(c, out);
            }
            if let Some(recv) = receiver {
                collect_type_parameters(recv, out);
            }
            for p in parameters {
                collect_type_parameters(p, out);
            }
            collect_type_parameters(result, out);
        }
        _ => {}
    }
}

fn bipartite_augment(
    u: usize,
    adj: &[Vec<usize>],
    visited: &mut [bool],
    match_right: &mut [Option<usize>],
) -> bool {
    for &v in &adj[u] {
        if visited[v] {
            continue;
        }
        visited[v] = true;
        if match_right[v].is_none()
            || bipartite_augment(match_right[v].unwrap(), adj, visited, match_right)
        {
            match_right[v] = Some(u);
            return true;
        }
    }
    false
}

fn bipartite_reaches_target_right(
    u: usize,
    target_v: usize,
    forbidden_v: usize,
    adj: &[Vec<usize>],
    match_right: &[Option<usize>],
    visited_left: &mut [bool],
) -> bool {
    if visited_left[u] {
        return false;
    }
    visited_left[u] = true;
    for &v in &adj[u] {
        if v == forbidden_v && u == match_right[forbidden_v].unwrap() {
            continue;
        }
        if v == target_v {
            return true;
        }
        if let Some(next_u) = match_right[v]
            && bipartite_reaches_target_right(
                next_u,
                target_v,
                forbidden_v,
                adj,
                match_right,
                visited_left,
            )
        {
            return true;
        }
    }
    false
}

fn find_unique_bipartite_matching(adj: &[Vec<usize>], right_count: usize) -> Option<Vec<usize>> {
    let left_count = adj.len();
    if left_count != right_count {
        return None;
    }
    let mut match_right = vec![None; right_count];
    for u in 0..left_count {
        let mut visited = vec![false; right_count];
        if !bipartite_augment(u, adj, &mut visited, &mut match_right) {
            return None;
        }
    }
    let mut match_left = vec![0usize; left_count];
    for (v, u) in match_right.iter().enumerate() {
        match_left[u.expect("complete matching")] = v;
    }
    // Reject ambiguous reorderings where an alternating cycle produces a second
    // distinct valid permutation.
    for (u, &v) in match_left.iter().enumerate() {
        let mut visited_left = vec![false; left_count];
        if bipartite_reaches_target_right(u, v, v, adj, &match_right, &mut visited_left) {
            return None;
        }
    }
    Some(match_left)
}

fn find_context_reorder_permutation(
    expected_contexts: &[ScriptType],
    actual_contexts: &[ScriptType],
) -> Option<Vec<usize>> {
    let n = expected_contexts.len();
    if n != actual_contexts.len() || n < 2 {
        return None;
    }
    if expected_contexts
        .iter()
        .zip(actual_contexts)
        .all(|(expected, actual)| actual.accepts(expected))
    {
        return None;
    }
    // Pass 1: reserve exact matches first so concrete contexts claim their exact counterparts.
    let mut perm: Vec<Option<usize>> = vec![None; n];
    let mut used_expected = vec![false; n];
    for (ai, actual) in actual_contexts.iter().enumerate() {
        if let Some((ei, _)) = expected_contexts
            .iter()
            .enumerate()
            .find(|(ei, expected)| !used_expected[*ei] && *actual == **expected)
        {
            perm[ai] = Some(ei);
            used_expected[ei] = true;
        }
    }
    // Pass 2: bounded complete bipartite matching on the remaining compatible slots.
    let rem_actual: Vec<usize> = (0..n).filter(|&ai| perm[ai].is_none()).collect();
    let rem_expected: Vec<usize> = (0..n).filter(|&ei| !used_expected[ei]).collect();
    if !rem_actual.is_empty() {
        let adj: Vec<Vec<usize>> = rem_actual
            .iter()
            .map(|&ai| {
                rem_expected
                    .iter()
                    .enumerate()
                    .filter_map(|(v, &ei)| {
                        actual_contexts[ai]
                            .accepts(&expected_contexts[ei])
                            .then_some(v)
                    })
                    .collect()
            })
            .collect();
        let matched = find_unique_bipartite_matching(&adj, rem_expected.len())?;
        for (u, v) in matched.into_iter().enumerate() {
            perm[rem_actual[u]] = Some(rem_expected[v]);
        }
    }
    perm.into_iter().collect()
}

fn context_pair_compatible(
    expected: &ScriptType,
    actual: &ScriptType,
    substitutions: &BTreeMap<SymbolId, ScriptType>,
    flexible: Option<&BTreeSet<SymbolId>>,
) -> bool {
    if actual.accepts(expected) {
        return true;
    }
    if !expected.has_type_parameters() {
        return false;
    }
    let mut trial = substitutions.clone();
    infer_type_argument_flexible(expected, actual, &mut trial, flexible);
    substitute_type(expected, &trial)
        .ok()
        .is_some_and(|resolved| actual.accepts(&resolved) || resolved.accepts(actual))
}

fn infer_context_list_flexible(
    expected_contexts: &[ScriptType],
    actual_contexts: &[ScriptType],
    substitutions: &mut BTreeMap<SymbolId, ScriptType>,
    flexible: Option<&BTreeSet<SymbolId>>,
) {
    if expected_contexts.is_empty() {
        return;
    }
    if expected_contexts.len() == 1 {
        infer_type_argument_flexible(
            &expected_contexts[0],
            &actual_contexts[0],
            substitutions,
            flexible,
        );
        return;
    }
    let n = expected_contexts.len();
    let mut used = vec![false; n];
    let mut matched_expected = vec![false; n];
    // Pass 1: exact matches first so concrete contexts claim their counterparts even when
    // another expected slot is generic or broader (e.g. `@:context(T, Int)` vs `(Int, String)`).
    for (ei, exp) in expected_contexts.iter().enumerate() {
        if let Some(ai) = actual_contexts
            .iter()
            .enumerate()
            .find(|(ai, act)| !used[*ai] && *act == exp)
            .map(|(ai, _)| ai)
        {
            used[ai] = true;
            matched_expected[ei] = true;
        }
    }
    // Pass 2: concrete (non-generic) compatible matches before generic slots.
    let concrete_exp: Vec<usize> = (0..n)
        .filter(|&ei| !matched_expected[ei] && !expected_contexts[ei].has_type_parameters())
        .collect();
    if !concrete_exp.is_empty() {
        let rem_act: Vec<usize> = (0..n).filter(|&ai| !used[ai]).collect();
        let adj: Vec<Vec<usize>> = concrete_exp
            .iter()
            .map(|&ei| {
                rem_act
                    .iter()
                    .enumerate()
                    .filter_map(|(v, &ai)| {
                        actual_contexts[ai]
                            .accepts(&expected_contexts[ei])
                            .then_some(v)
                    })
                    .collect()
            })
            .collect();
        let mut match_right = vec![None; rem_act.len()];
        for u in 0..concrete_exp.len() {
            let mut visited = vec![false; rem_act.len()];
            let _ = bipartite_augment(u, &adj, &mut visited, &mut match_right);
        }
        for (v, matched_u) in match_right.into_iter().enumerate() {
            if let Some(u) = matched_u {
                let ei = concrete_exp[u];
                let ai = rem_act[v];
                used[ai] = true;
                matched_expected[ei] = true;
            }
        }
    }
    // Pass 3: remaining generic / structural unification matches.
    let rem_exp: Vec<usize> = (0..n).filter(|&ei| !matched_expected[ei]).collect();
    let rem_act: Vec<usize> = (0..n).filter(|&ai| !used[ai]).collect();
    if !rem_exp.is_empty() {
        if rem_exp.len() == rem_act.len()
            && rem_exp.iter().zip(&rem_act).all(|(&ei, &ai)| {
                context_pair_compatible(
                    &expected_contexts[ei],
                    &actual_contexts[ai],
                    substitutions,
                    flexible,
                )
            })
        {
            for (&ei, &ai) in rem_exp.iter().zip(&rem_act) {
                infer_type_argument_flexible(
                    &expected_contexts[ei],
                    &actual_contexts[ai],
                    substitutions,
                    flexible,
                );
            }
        } else {
            let adj: Vec<Vec<usize>> = rem_exp
                .iter()
                .map(|&ei| {
                    rem_act
                        .iter()
                        .enumerate()
                        .filter_map(|(v, &ai)| {
                            context_pair_compatible(
                                &expected_contexts[ei],
                                &actual_contexts[ai],
                                substitutions,
                                flexible,
                            )
                            .then_some(v)
                        })
                        .collect()
                })
                .collect();
            let mut match_right = vec![None; rem_act.len()];
            for u in 0..rem_exp.len() {
                let mut visited = vec![false; rem_act.len()];
                let _ = bipartite_augment(u, &adj, &mut visited, &mut match_right);
            }
            for (v, matched_u) in match_right.into_iter().enumerate() {
                if let Some(u) = matched_u {
                    let ei = rem_exp[u];
                    let ai = rem_act[v];
                    infer_type_argument_flexible(
                        &expected_contexts[ei],
                        &actual_contexts[ai],
                        substitutions,
                        flexible,
                    );
                }
            }
        }
    }
}

fn infer_type_argument(
    parameter: &ScriptType,
    actual: &ScriptType,
    substitutions: &mut BTreeMap<SymbolId, ScriptType>,
) {
    infer_type_argument_flexible(parameter, actual, substitutions, None);
}

fn infer_type_argument_flexible(
    parameter: &ScriptType,
    actual: &ScriptType,
    substitutions: &mut BTreeMap<SymbolId, ScriptType>,
    flexible: Option<&BTreeSet<SymbolId>>,
) {
    match (parameter, actual) {
        (
            ScriptType::Callable {
                contexts,
                receiver,
                parameters,
                result,
            },
            ScriptType::Callable {
                contexts: actual_contexts,
                receiver: actual_receiver,
                parameters: actuals,
                result: actual_result,
            },
        ) => {
            if contexts.len() == actual_contexts.len() {
                infer_context_list_flexible(contexts, actual_contexts, substitutions, flexible);
            }
            if let (Some(receiver), Some(actual_receiver)) = (receiver, actual_receiver) {
                infer_type_argument_flexible(receiver, actual_receiver, substitutions, flexible);
            }
            for (parameter, actual) in parameters.iter().zip(actuals) {
                infer_type_argument_flexible(parameter, actual, substitutions, flexible);
            }
            infer_type_argument_flexible(result, actual_result, substitutions, flexible);
        }
        (ScriptType::TupleOf(parameters), ScriptType::TupleOf(actuals))
            if parameters.len() == actuals.len() =>
        {
            for (parameter, actual) in parameters.iter().zip(actuals) {
                infer_type_argument_flexible(parameter, actual, substitutions, flexible);
            }
        }
        (
            ScriptType::PartialRecord(parameters),
            ScriptType::Record(actuals) | ScriptType::PartialRecord(actuals),
        ) => {
            for (name, actual) in actuals {
                if let Some(parameter) = parameters.get(name) {
                    infer_type_argument_flexible(parameter, actual, substitutions, flexible);
                }
            }
        }
        (
            ScriptType::Enum {
                name, arguments, ..
            },
            ScriptType::Enum {
                name: actual_name,
                arguments: actuals,
                ..
            },
        ) if name == actual_name => {
            for (p, a) in arguments.iter().zip(actuals) {
                infer_type_argument_flexible(p, a, substitutions, flexible);
            }
        }
        (ScriptType::TypeParameter(parameter), actual)
            if flexible.is_none_or(|allowed| allowed.contains(parameter)) =>
        {
            substitutions
                .entry(*parameter)
                .and_modify(|current| *current = join_types(current.clone(), actual.clone()))
                .or_insert_with(|| actual.clone());
        }
        (ScriptType::Optional(parameter), ScriptType::Optional(actual))
        | (ScriptType::List(parameter), ScriptType::List(actual)) => {
            infer_type_argument_flexible(parameter, actual, substitutions, flexible)
        }
        (
            ScriptType::Map(parameter_key, parameter_value),
            ScriptType::Map(actual_key, actual_value),
        ) => {
            infer_type_argument_flexible(parameter_key, actual_key, substitutions, flexible);
            infer_type_argument_flexible(parameter_value, actual_value, substitutions, flexible);
        }
        (
            ScriptType::Struct {
                arguments: parameters,
                ..
            },
            ScriptType::Struct {
                arguments: actuals, ..
            },
        ) => {
            for (parameter, actual) in parameters.iter().zip(actuals) {
                infer_type_argument_flexible(parameter, actual, substitutions, flexible);
            }
        }
        _ => {}
    }
}

pub(crate) fn type_map_bytes<V>(entries: usize) -> Option<usize> {
    // Eleven-slot BTreeMap nodes; four slots per entry cover sparse internal
    // nodes, and the pointer allowance includes node headers and child edges.
    if entries == 0 {
        return Some(0);
    }
    let slots = entries.checked_mul(4)?.max(11);
    let slot_bytes =
        std::mem::size_of::<(String, V)>().checked_add(2 * std::mem::size_of::<usize>())?;
    slots.checked_mul(slot_bytes)
}

pub(crate) struct TypeAdmission {
    pub(crate) work: usize,
    pub(crate) bytes: usize,
    pub(crate) nodes: usize,
}

pub(crate) fn admit_script_type(ty: &ScriptType) -> Result<TypeAdmission, crate::VmError> {
    let mut work = 0;
    inference::check_type_with(ty, None, &mut work, Span { start: 0, end: 0 })
        .map_err(|_| crate::VmError::ResourceLimit("type graph budget exceeded"))
}

pub(crate) fn discard_script_type(ty: ScriptType) {
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        match ty {
            ScriptType::Callable {
                contexts,
                receiver,
                parameters,
                result,
            } => {
                pending.extend(contexts);
                if let Some(receiver) = receiver {
                    pending.push(*receiver);
                }
                pending.extend(parameters);
                pending.push(*result);
            }
            ScriptType::TupleOf(types) | ScriptType::Union(types) => pending.extend(types),
            ScriptType::Optional(ty) | ScriptType::List(ty) => {
                pending.push(*ty)
            }
            ScriptType::Enum {
                arguments,
                variants,
                ..
            } => {
                pending.extend(arguments);
                for fields in variants.into_values() {
                    pending.extend(fields);
                }
            }
            ScriptType::Struct {
                arguments, fields, ..
            } => {
                pending.extend(arguments);
                pending.extend(fields.into_values());
            }
            ScriptType::Record(fields) | ScriptType::PartialRecord(fields) => {
                pending.extend(fields.into_values())
            }
            ScriptType::Map(key, value) => {
                pending.push(*key);
                pending.push(*value);
            }
            _ => {}
        }
    }
}

pub(crate) fn substitute_type(
    ty: &ScriptType,
    substitutions: &BTreeMap<SymbolId, ScriptType>,
) -> Result<ScriptType, crate::VmError> {
    let mut work = 0;
    inference::check_type_with(
        ty,
        Some(substitutions),
        &mut work,
        Span { start: 0, end: 0 },
    )
    .map_err(|_| crate::VmError::ResourceLimit("type substitution budget exceeded"))?;
    Ok(substitute_admitted_type(ty, substitutions))
}

fn substitute_admitted_type(
    ty: &ScriptType,
    substitutions: &BTreeMap<SymbolId, ScriptType>,
) -> ScriptType {
    match ty {
        ScriptType::Callable {
            contexts,
            receiver,
            parameters,
            result,
        } => ScriptType::Callable {
            contexts: contexts
                .iter()
                .map(|ty| substitute_admitted_type(ty, substitutions))
                .collect(),
            receiver: receiver
                .as_deref()
                .map(|ty| Box::new(substitute_admitted_type(ty, substitutions))),
            parameters: parameters
                .iter()
                .map(|ty| substitute_admitted_type(ty, substitutions))
                .collect(),
            result: Box::new(substitute_admitted_type(result, substitutions)),
        },
        ScriptType::TupleOf(values) => ScriptType::TupleOf(
            values
                .iter()
                .map(|ty| substitute_admitted_type(ty, substitutions))
                .collect(),
        ),
        ScriptType::TypeParameter(parameter) => substitutions
            .get(parameter)
            .cloned()
            .unwrap_or_else(|| ty.clone()),
        ScriptType::Optional(inner) => {
            ScriptType::Optional(Box::new(substitute_admitted_type(inner, substitutions)))
        }
        ScriptType::List(inner) => {
            ScriptType::List(Box::new(substitute_admitted_type(inner, substitutions)))
        }
        ScriptType::Map(key, value) => ScriptType::Map(
            Box::new(substitute_admitted_type(key, substitutions)),
            Box::new(substitute_admitted_type(value, substitutions)),
        ),
        ScriptType::Enum {
            name,
            arguments,
            variants,
        } => ScriptType::Enum {
            name: *name,
            arguments: arguments
                .iter()
                .map(|ty| substitute_admitted_type(ty, substitutions))
                .collect(),
            variants: variants
                .iter()
                .map(|(n, fields)| {
                    (
                        n.clone(),
                        fields
                            .iter()
                            .map(|ty| substitute_admitted_type(ty, substitutions))
                            .collect(),
                    )
                })
                .collect(),
        },
        ScriptType::Struct {
            name,
            arguments,
            fields,
            field_order,
        } => ScriptType::Struct {
            name: *name,
            arguments: arguments
                .iter()
                .map(|argument| substitute_admitted_type(argument, substitutions))
                .collect(),
            fields: fields
                .iter()
                .map(|(name, ty)| (name.clone(), substitute_admitted_type(ty, substitutions)))
                .collect(),
            field_order: field_order.clone(),
        },
        ScriptType::Union(types) => ScriptType::Union(
            types
                .iter()
                .map(|ty| substitute_admitted_type(ty, substitutions))
                .collect(),
        ),
        ScriptType::Record(fields) => ScriptType::Record(
            fields
                .iter()
                .map(|(name, ty)| (name.clone(), substitute_admitted_type(ty, substitutions)))
                .collect(),
        ),
        ScriptType::PartialRecord(fields) => ScriptType::PartialRecord(
            fields
                .iter()
                .map(|(name, ty)| (name.clone(), substitute_admitted_type(ty, substitutions)))
                .collect(),
        ),
        ty => ty.clone(),
    }
}

/// Parsed spellings of the visible non-receiver external functions. Member
/// expressions consult this instead of rescanning the project interface.
#[derive(Debug, Default)]
struct ExternalStatics {
    /// `Owner::member`, split at the first `::`, extension wrapper removed.
    statics: std::collections::HashMap<Box<str>, Vec<(Box<str>, SymbolId)>>,
    /// Text after the last `.` or `::`, keyed by what precedes it.
    members: std::collections::HashMap<Box<str>, Vec<Box<str>>>,
}

pub(crate) fn satisfies_auto_protocol(
    ty: &ScriptType,
    protocol: &str,
    active_bounds: &[(SymbolId, String)],
) -> Result<(), String> {
    fn check(
        ty: &ScriptType,
        protocol: &str,
        active_bounds: &[(SymbolId, String)],
        active_structs: &mut BTreeSet<SymbolId>,
        depth: usize,
        path: &str,
    ) -> Result<(), String> {
        if depth > 64 {
            return Err(format!(
                "{path}: type nesting exceeds auto-protocol check depth"
            ));
        }
        match ty {
            ScriptType::TypeParameter(param) => {
                if active_bounds
                    .iter()
                    .any(|(bound_param, bound_proto)| bound_param == param && bound_proto == protocol)
                {
                    Ok(())
                } else {
                    Err(format!(
                        "{path}: generic type parameter does not satisfy auto protocol `{protocol}`"
                    ))
                }
            }
            ScriptType::Unit
            | ScriptType::Bool
            | ScriptType::Int
            | ScriptType::UInt
            | ScriptType::Float
            | ScriptType::Duration
            | ScriptType::String
            | ScriptType::TextTemplate => Ok(()),
            ScriptType::Named(name) if active_structs.contains(name) => Ok(()),
            ScriptType::Symbol | ScriptType::Module => {
                if protocol == "Default" {
                    let name = if matches!(ty, ScriptType::Module) {
                        "Module"
                    } else {
                        "Symbol"
                    };
                    Err(format!(
                        "{path}: `{name}` does not satisfy auto protocol `Default`"
                    ))
                } else {
                    Ok(())
                }
            }
            ScriptType::Optional(inner) => {
                if protocol == "Default" {
                    Ok(())
                } else {
                    check(
                        inner,
                        protocol,
                        active_bounds,
                        active_structs,
                        depth + 1,
                        &format!("{path}?"),
                    )
                }
            }
            ScriptType::List(inner) => {
                if protocol == "Default" {
                    Ok(())
                } else {
                    check(
                        inner,
                        protocol,
                        active_bounds,
                        active_structs,
                        depth + 1,
                        &format!("{path}[]"),
                    )
                }
            }
            ScriptType::Map(key, value) => {
                if protocol == "Default" {
                    Ok(())
                } else {
                    check(
                        key,
                        protocol,
                        active_bounds,
                        active_structs,
                        depth + 1,
                        &format!("{path}<key>"),
                    )?;
                    check(
                        value,
                        protocol,
                        active_bounds,
                        active_structs,
                        depth + 1,
                        &format!("{path}<value>"),
                    )
                }
            }
            ScriptType::TupleOf(items) => {
                for (index, item) in items.iter().enumerate() {
                    check(
                        item,
                        protocol,
                        active_bounds,
                        active_structs,
                        depth + 1,
                        &format!("{path}.{index}"),
                    )?;
                }
                Ok(())
            }
            ScriptType::Record(fields) => {
                for (name, field_ty) in fields {
                    check(
                        field_ty,
                        protocol,
                        active_bounds,
                        active_structs,
                        depth + 1,
                        &format!("{path}.{name}"),
                    )?;
                }
                Ok(())
            }
            ScriptType::Struct { name, fields, .. } => {
                let inserted = active_structs.insert(*name);
                let result = (|| {
                    for (field_name, field_ty) in fields {
                        check(
                            field_ty,
                            protocol,
                            active_bounds,
                            active_structs,
                            depth + 1,
                            &format!("{path}.{field_name}"),
                        )?;
                    }
                    Ok(())
                })();
                if inserted {
                    active_structs.remove(name);
                }
                result
            }
            ScriptType::Enum { variants, .. } => {
                if protocol == "Default" {
                    return Err(format!(
                        "{path}: enum type does not satisfy auto protocol `Default`"
                    ));
                }
                for (variant, payloads) in variants {
                    for (index, payload) in payloads.iter().enumerate() {
                        check(
                            payload,
                            protocol,
                            active_bounds,
                            active_structs,
                            depth + 1,
                            &format!("{path}::{variant}({index})"),
                        )?;
                    }
                }
                Ok(())
            }
            ScriptType::Union(arms) => {
                if protocol == "Default" {
                    return Err(format!(
                        "{path}: union type does not satisfy auto protocol `Default`"
                    ));
                }
                for (index, arm) in arms.iter().enumerate() {
                    check(
                        arm,
                        protocol,
                        active_bounds,
                        active_structs,
                        depth + 1,
                        &format!("{path}|[{index}]"),
                    )?;
                }
                Ok(())
            }
            other => Err(format!(
                "{path}: type `{other:?}` does not satisfy auto protocol `{protocol}`"
            )),
        }
    }
    let mut active_structs = BTreeSet::new();
    check(ty, protocol, active_bounds, &mut active_structs, 0, "$")
}

fn flatten_selector(expression: &Expr) -> Option<String> {
    match &expression.kind {
        ExprKind::Ident(name) => Some(name.clone()),
        ExprKind::Member { object, name } => {
            Some(format!("{}.{}", flatten_selector(object)?, name))
        }
        _ => None,
    }
}

fn source_end(program: &Program) -> usize {
    program
        .statements
        .iter()
        .map(crate::cst::statement_span)
        .map(|span| span.end)
        .max()
        .unwrap_or_default()
}

pub(super) fn decompose_type(ty: &ScriptType) -> (Vec<ScriptType>, bool) {
    fn collect(ty: &ScriptType, arms: &mut Vec<ScriptType>, nullable: &mut bool) {
        match ty {
            ScriptType::Optional(inner) => {
                *nullable = true;
                collect(inner, arms, nullable);
            }
            ScriptType::Union(items) => {
                for item in items {
                    collect(item, arms, nullable);
                }
            }
            ScriptType::Never => {}
            other => {
                if !arms.contains(other) {
                    arms.push(other.clone());
                }
            }
        }
    }
    let mut arms = Vec::new();
    let mut nullable = false;
    collect(ty, &mut arms, &mut nullable);
    if arms.contains(&ScriptType::Any) {
        arms = vec![ScriptType::Any];
    }
    (arms, nullable)
}

pub(super) fn assemble_type(arms: Vec<ScriptType>, nullable: bool) -> ScriptType {
    let mut flat = Vec::new();
    let mut is_null = nullable;
    for arm in arms {
        let (sub_arms, sub_null) = decompose_type(&arm);
        is_null |= sub_null;
        for s in sub_arms {
            if !flat.contains(&s) {
                flat.push(s);
            }
        }
    }
    if flat.contains(&ScriptType::Any) {
        return ScriptType::Any;
    }
    let base = match flat.len() {
        0 => return if is_null {
            ScriptType::Optional(Box::new(ScriptType::Never))
        } else {
            ScriptType::Never
        },
        1 => flat.pop().expect("single arm"),
        _ => ScriptType::Union(flat),
    };
    if is_null {
        ScriptType::Optional(Box::new(base))
    } else {
        base
    }
}

pub(super) fn union_refinement_types(left: ScriptType, right: ScriptType) -> ScriptType {
    if left == right {
        return left;
    }
    if optional_depth(&left) > 1 || optional_depth(&right) > 1 {
        if left.accepts(&right) {
            return left;
        }
        if right.accepts(&left) {
            return right;
        }
        return ScriptType::Union(vec![left, right]);
    }
    let (mut la, ln) = decompose_type(&left);
    let (ra, rn) = decompose_type(&right);
    for r in ra {
        if !la.contains(&r) {
            la.push(r);
        }
    }
    assemble_type(la, ln || rn)
}

fn is_null_literal_expr(expr: &Expr) -> bool {
    matches!(expr.kind, ExprKind::Null)
        || matches!(&expr.kind, ExprKind::Symbol(name) if name == "none")
}

fn optional_depth(mut ty: &ScriptType) -> usize {
    let mut depth = 0;
    while let ScriptType::Optional(inner) = ty {
        depth += 1;
        ty = inner;
    }
    depth
}

fn strip_one_optional(ty: &ScriptType) -> Option<ScriptType> {
    match ty {
        ScriptType::Optional(inner) => {
            if matches!(inner.as_ref(), ScriptType::Never) {
                None
            } else {
                Some((**inner).clone())
            }
        }
        ScriptType::Union(items) => {
            let mut changed = false;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    ScriptType::Optional(inner) => {
                        changed = true;
                        if !matches!(inner.as_ref(), ScriptType::Never)
                            && !out.contains(inner.as_ref())
                        {
                            out.push((**inner).clone());
                        }
                    }
                    other => {
                        if !out.contains(other) {
                            out.push(other.clone());
                        }
                    }
                }
            }
            if !changed || out.is_empty() {
                None
            } else if out.len() == 1 {
                Some(out.pop().expect("single arm"))
            } else {
                Some(ScriptType::Union(out))
            }
        }
        _ => None,
    }
}

pub(super) fn narrow_positive(current: &ScriptType, target: &ScriptType) -> Option<ScriptType> {
    let (cur_arms, cur_null) = decompose_type(current);
    let (tgt_arms, tgt_null) = decompose_type(target);
    let cur_wildcard = cur_arms
        .iter()
        .any(|a| matches!(a, ScriptType::Any | ScriptType::TypeParameter(_)));
    let res_null = tgt_null && (cur_null || cur_wildcard);
    let mut res_arms = Vec::new();
    if cur_wildcard {
        res_arms = tgt_arms;
    } else {
        for t_arm in &tgt_arms {
            let mut matched_any = false;
            for c_arm in &cur_arms {
                if t_arm.accepts(c_arm) {
                    if !res_arms.contains(c_arm) {
                        res_arms.push(c_arm.clone());
                    }
                    matched_any = true;
                } else if c_arm.accepts(t_arm) || types_can_overlap_at_runtime(c_arm, t_arm) {
                    if !res_arms.contains(t_arm) {
                        res_arms.push(t_arm.clone());
                    }
                    matched_any = true;
                }
            }
            if !matched_any && !res_arms.contains(t_arm) {
                res_arms.push(t_arm.clone());
            }
        }
    }
    if res_arms.is_empty() && !res_null {
        return (*current != *target).then(|| target.clone());
    }
    if res_arms.is_empty() && res_null {
        return None;
    }
    let narrowed = assemble_type(res_arms, res_null);
    (narrowed != *current).then_some(narrowed)
}

pub(super) fn narrow_negative(current: &ScriptType, target: &ScriptType) -> Option<ScriptType> {
    let (cur_arms, cur_null) = decompose_type(current);
    if cur_arms
        .iter()
        .any(|a| matches!(a, ScriptType::Any | ScriptType::TypeParameter(_)))
    {
        return None;
    }
    let (_, tgt_null) = decompose_type(target);
    let rem_null = cur_null && !tgt_null;
    let rem_arms = cur_arms
        .into_iter()
        .filter(|c_arm| !target.accepts(c_arm))
        .collect::<Vec<_>>();
    if rem_arms.is_empty() {
        return None;
    }
    let narrowed = assemble_type(rem_arms, rem_null);
    (narrowed != *current).then_some(narrowed)
}

fn is_numeric_scalar_type(ty: &ScriptType) -> bool {
    match ty {
        ScriptType::Int | ScriptType::UInt | ScriptType::Float => true,
        ScriptType::Optional(inner) => is_numeric_scalar_type(inner),
        ScriptType::Union(arms) => arms.iter().any(is_numeric_scalar_type),
        _ => false,
    }
}

pub(super) fn types_can_overlap_at_runtime(source: &ScriptType, target: &ScriptType) -> bool {
    use ScriptType::*;
    if source == target
        || matches!(source, Any | TypeParameter(_))
        || matches!(target, Any | TypeParameter(_))
    {
        return true;
    }
    if matches!(source, Never) || matches!(target, Never) {
        return false;
    }
    match (source, target) {
        (Optional(_), Optional(_)) => true,
        (Optional(s), t) => types_can_overlap_at_runtime(s, t),
        (s, Optional(t)) => types_can_overlap_at_runtime(s, t),
        (Union(arms), t) => arms.iter().any(|arm| types_can_overlap_at_runtime(arm, t)),
        (s, Union(arms)) => arms.iter().any(|arm| types_can_overlap_at_runtime(s, arm)),
        (TextTemplate, String) | (String, TextTemplate) => true,
        (Function, Function) => true,
        (Function, Callable { contexts, .. }) | (Callable { contexts, .. }, Function) => {
            contexts.is_empty()
        }
        (
            Callable {
                contexts: c1,
                receiver: r1,
                parameters: p1,
                ..
            },
            Callable {
                contexts: c2,
                receiver: r2,
                parameters: p2,
                ..
            },
        ) => c1.len() == c2.len() && r1.is_some() == r2.is_some() && p1.len() == p2.len(),
        (Tuple, TupleOf(_)) | (TupleOf(_), Tuple) => true,
        (TupleOf(a), TupleOf(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|(x, y)| types_can_overlap_at_runtime(x, y))
        }
        (List(a), List(b)) => types_can_overlap_at_runtime(a, b),
        (Map(_, v1), Map(_, v2)) => types_can_overlap_at_runtime(v1, v2),
        (Map(_, v), Record(fields) | PartialRecord(fields))
        | (Record(fields) | PartialRecord(fields), Map(_, v)) => {
            fields.values().all(|f| types_can_overlap_at_runtime(v, f))
        }
        (Record(a), Record(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, ta)| b.get(k).is_some_and(|tb| types_can_overlap_at_runtime(ta, tb)))
        }
        (PartialRecord(partial), Record(full)) | (Record(full), PartialRecord(partial)) => full
            .iter()
            .all(|(k, tf)| partial.get(k).is_some_and(|tp| types_can_overlap_at_runtime(tp, tf))),
        (PartialRecord(_), PartialRecord(_)) => true,
        (Struct { name: a, .. }, Struct { name: b, .. })
        | (Enum { name: a, .. }, Enum { name: b, .. })
        | (Named(a), Named(b))
        | (Named(a), Struct { name: b, .. } | Enum { name: b, .. })
        | (Struct { name: a, .. } | Enum { name: a, .. }, Named(b)) => a == b,
        _ => false,
    }
}

fn find_erased_type_test_error(
    lowerer: &Lowerer<'_, '_>,
    source: &ScriptType,
    target: &ScriptType,
) -> Option<String> {
    let (arms, _) = decompose_type(source);
    let wildcard = arms
        .iter()
        .any(|a| matches!(a, ScriptType::Any | ScriptType::TypeParameter(_)));
    match target {
        ScriptType::TypeParameter(param) => {
            let name = lowerer.symbols.resolve(*param).unwrap_or("T");
            Some(format!(
                "cannot check erased generic type parameter `{name}` at runtime"
            ))
        }
        ScriptType::Optional(inner) => find_erased_type_test_error(lowerer, source, inner),
        ScriptType::Union(targets) => targets
            .iter()
            .find_map(|arm| find_erased_type_test_error(lowerer, source, arm)),
        ScriptType::Callable { .. } => {
            if wildcard
                || arms.iter().any(|arm| {
                    matches!(arm, ScriptType::Function | ScriptType::Callable { .. })
                        && !target.accepts(arm)
                })
            {
                Some(format!(
                    "cannot check erased callable signature `{}` at runtime; use `Function`",
                    format_type_for_diagnostic(lowerer, target)
                ))
            } else {
                None
            }
        }
        ScriptType::List(elem) if **elem != ScriptType::Any => {
            if wildcard
                || arms
                    .iter()
                    .any(|arm| matches!(arm, ScriptType::List(_)) && !target.accepts(arm))
            {
                Some(format!(
                    "cannot check erased list element type `{}` at runtime; use `List<Any>`",
                    format_type_for_diagnostic(lowerer, target)
                ))
            } else {
                None
            }
        }
        ScriptType::Map(_, val) if **val != ScriptType::Any => {
            if wildcard
                || arms.iter().any(|arm| {
                    matches!(
                        arm,
                        ScriptType::Map(_, _)
                            | ScriptType::Record(_)
                            | ScriptType::PartialRecord(_)
                    ) && !target.accepts(arm)
                })
            {
                Some(format!(
                    "cannot check erased map value type `{}` at runtime; use `Map<String, Any>`",
                    format_type_for_diagnostic(lowerer, target)
                ))
            } else {
                None
            }
        }
        ScriptType::Struct {
            name, arguments, ..
        }
        | ScriptType::Enum {
            name, arguments, ..
        } if !arguments.is_empty() && !arguments.iter().all(|a| *a == ScriptType::Any) => {
            if wildcard
                || arms.iter().any(|arm| match arm {
                    ScriptType::Struct { name: n, .. } | ScriptType::Enum { name: n, .. } => {
                        n == name && !target.accepts(arm)
                    }
                    ScriptType::Named(n) => n == name,
                    _ => false,
                })
            {
                Some(format!(
                    "cannot check erased generic type `{}` at runtime",
                    format_type_for_diagnostic(lowerer, target)
                ))
            } else {
                None
            }
        }
        ScriptType::TupleOf(items) => {
            let tuple_wildcard = wildcard || arms.iter().any(|a| *a == ScriptType::Tuple);
            for (idx, item_ty) in items.iter().enumerate() {
                let projected = if tuple_wildcard {
                    ScriptType::Any
                } else {
                    let proj = arms
                        .iter()
                        .filter_map(|arm| match arm {
                            ScriptType::TupleOf(src_items) if src_items.len() == items.len() => {
                                src_items.get(idx).cloned()
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>();
                    if proj.is_empty() {
                        ScriptType::Any
                    } else {
                        assemble_type(proj, false)
                    }
                };
                if let Some(err) = find_erased_type_test_error(lowerer, &projected, item_ty) {
                    return Some(err);
                }
            }
            None
        }
        ScriptType::Record(fields) | ScriptType::PartialRecord(fields) => {
            for (field_name, field_ty) in fields {
                let projected = if wildcard {
                    ScriptType::Any
                } else {
                    let mut proj = Vec::new();
                    for arm in &arms {
                        match arm {
                            ScriptType::Record(src) | ScriptType::PartialRecord(src) => {
                                if let Some(t) = src.get(field_name) {
                                    proj.push(t.clone());
                                }
                            }
                            ScriptType::Map(_, v) => proj.push((**v).clone()),
                            _ => {}
                        }
                    }
                    if proj.is_empty() {
                        ScriptType::Any
                    } else {
                        assemble_type(proj, false)
                    }
                };
                if let Some(err) = find_erased_type_test_error(lowerer, &projected, field_ty) {
                    return Some(err);
                }
            }
            None
        }
        _ => None,
    }
}

fn format_type_for_diagnostic(
    lowerer: &Lowerer<'_, '_>,
    ty: &ScriptType,
) -> String {
    match ty {
        ScriptType::Never => "Never".into(),
        ScriptType::Any => "Any".into(),
        ScriptType::Unit => "()".into(),
        ScriptType::Ellipsis => "Ellipsis".into(),
        ScriptType::Bool => "Bool".into(),
        ScriptType::Int => "Int".into(),
        ScriptType::UInt => "UInt".into(),
        ScriptType::Float => "Float".into(),
        ScriptType::Duration => "Duration".into(),
        ScriptType::String => "String".into(),
        ScriptType::TextTemplate => "TextTemplate".into(),
        ScriptType::Symbol => "Symbol".into(),
        ScriptType::Selector => "Selector".into(),
        ScriptType::Module => "Module".into(),
        ScriptType::Function => "Function".into(),
        ScriptType::Task => "Task".into(),
        ScriptType::Tuple => "Tuple".into(),
        ScriptType::TypeParameter(sym) | ScriptType::Named(sym) => {
            lowerer.symbols.resolve(*sym).unwrap_or("<type>").to_owned()
        }
        ScriptType::Struct {
            name, arguments, ..
        }
        | ScriptType::Enum {
            name, arguments, ..
        } => {
            let base = lowerer.symbols.resolve(*name).unwrap_or("<type>");
            if arguments.is_empty() {
                base.to_owned()
            } else {
                let args = arguments
                    .iter()
                    .map(|a| format_type_for_diagnostic(lowerer, a))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{base}<{args}>")
            }
        }
        ScriptType::Optional(inner) => {
            let inner_str = format_type_for_diagnostic(lowerer, inner);
            if matches!(**inner, ScriptType::Union(_) | ScriptType::Callable { .. }) {
                format!("({inner_str})?")
            } else {
                format!("{inner_str}?")
            }
        }
        ScriptType::List(elem) => format!("List<{}>", format_type_for_diagnostic(lowerer, elem)),
        ScriptType::Map(k, v) => format!(
            "Map<{}, {}>",
            format_type_for_diagnostic(lowerer, k),
            format_type_for_diagnostic(lowerer, v)
        ),
        ScriptType::TupleOf(items) => match items.as_slice() {
            [] => "()".to_owned(),
            [only] => format!("({},)", format_type_for_diagnostic(lowerer, only)),
            many => {
                let inner = many
                    .iter()
                    .map(|i| format_type_for_diagnostic(lowerer, i))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("({inner})")
            }
        },
        ScriptType::Union(arms) => arms
            .iter()
            .map(|a| {
                let rendered = format_type_for_diagnostic(lowerer, a);
                if matches!(a, ScriptType::Callable { .. }) {
                    format!("({rendered})")
                } else {
                    rendered
                }
            })
            .collect::<Vec<_>>()
            .join(" | "),
        ScriptType::Callable {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            let ctx_prefix = if contexts.is_empty() {
                String::new()
            } else {
                let ctxs = contexts
                    .iter()
                    .map(|c| format_type_for_diagnostic(lowerer, c))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("@:context({ctxs}) ")
            };
            let params = parameters
                .iter()
                .map(|p| format_type_for_diagnostic(lowerer, p))
                .collect::<Vec<_>>()
                .join(", ");
            let res = format_type_for_diagnostic(lowerer, result);
            if let Some(recv) = receiver {
                format!(
                    "{ctx_prefix}{}.({params}) -> {res}",
                    format_type_for_diagnostic(lowerer, recv)
                )
            } else {
                format!("{ctx_prefix}({params}) -> {res}")
            }
        }
        ScriptType::Record(fields) | ScriptType::PartialRecord(fields) => {
            let entries = fields
                .iter()
                .map(|(k, v)| format!("{k}: {}", format_type_for_diagnostic(lowerer, v)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{ {entries} }}")
        }
    }
}

fn assign_target_root_ident(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Ident(name) => Some(name.as_str()),
        ExprKind::Member { object, .. } => assign_target_root_ident(object),
        _ => None,
    }
}

pub(super) fn collect_assigned_names_in_block(block: &Block, out: &mut BTreeSet<String>) {
    for stmt in &block.statements {
        collect_assigned_names_in_stmt(stmt, out);
    }
}

fn collect_assigned_names_in_stmt(stmt: &Stmt, out: &mut BTreeSet<String>) {
    if let Stmt::Assign { target, .. } = stmt
        && let Some(name) = assign_target_root_ident(target)
    {
        out.insert(name.to_owned());
    }
    // `Stmt::visit_blocks` already traverses all nested blocks inside expressions.
    stmt.visit_blocks(|block, _| collect_assigned_names_in_block(block, out));
}

fn collect_assigned_names_in_expr(expr: &Expr, out: &mut BTreeSet<String>) {
    expr.visit_operands(|op| collect_assigned_names_in_expr(op, out));
    match &expr.kind {
        ExprKind::If {
            then_block,
            else_block,
            ..
        }
        | ExprKind::IfLet {
            then_block,
            else_block,
            ..
        } => {
            collect_assigned_names_in_block(then_block, out);
            if let Some(else_block) = else_block {
                collect_assigned_names_in_block(else_block, out);
            }
        }
        ExprKind::When { arms, .. } => {
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    collect_assigned_names_in_expr(guard, out);
                }
                collect_assigned_names_in_block(&arm.body, out);
            }
        }
        ExprKind::Lambda { body, .. }
        | ExprKind::Block(body)
        | ExprKind::Call {
            trailing_block: Some(body),
            ..
        } => collect_assigned_names_in_block(body, out),
        _ => {}
    }
}

fn collect_closure_mutated_in_stmt(
    stmt: &Stmt,
    in_closure: bool,
    inner_scopes: &mut Vec<BTreeSet<String>>,
    out: &mut BTreeSet<String>,
) {
    match stmt {
        Stmt::Let { name, value, .. } => {
            collect_closure_mutated_in_expr(value, in_closure, inner_scopes, out);
            if in_closure && let Some(scope) = inner_scopes.last_mut() {
                scope.insert(name.clone());
            }
        }
        Stmt::LetTuple { pattern, value, .. } => {
            collect_closure_mutated_in_expr(value, in_closure, inner_scopes, out);
            if in_closure && let Some(scope) = inner_scopes.last_mut() {
                pattern.for_each_binding(|name, _, _| {
                    scope.insert(name.to_owned());
                });
            }
        }
        Stmt::Assign { target, value, .. } => {
            if in_closure
                && let Some(name) = assign_target_root_ident(target)
                && !inner_scopes.iter().any(|s| s.contains(name))
            {
                out.insert(name.to_owned());
            }
            collect_closure_mutated_in_expr(target, in_closure, inner_scopes, out);
            collect_closure_mutated_in_expr(value, in_closure, inner_scopes, out);
        }
        Stmt::While {
            condition, body, ..
        } => {
            collect_closure_mutated_in_expr(condition, in_closure, inner_scopes, out);
            collect_closure_mutated_in_block(body, in_closure, inner_scopes, out);
        }
        Stmt::WhileLet { clauses, body, .. } => {
            if in_closure {
                inner_scopes.push(BTreeSet::new());
            }
            for clause in clauses {
                match clause {
                    crate::ast::IfLetClause::Let { pattern, value, .. } => {
                        collect_closure_mutated_in_expr(value, in_closure, inner_scopes, out);
                        if in_closure && let Some(scope) = inner_scopes.last_mut() {
                            pattern.for_each_binding(|name, _, _| {
                                scope.insert(name.to_owned());
                            });
                        }
                    }
                    crate::ast::IfLetClause::Condition(expr) => {
                        collect_closure_mutated_in_expr(expr, in_closure, inner_scopes, out);
                    }
                }
            }
            collect_closure_mutated_in_block(body, in_closure, inner_scopes, out);
            if in_closure {
                inner_scopes.pop();
            }
        }
        Stmt::Return { value: Some(v), .. }
        | Stmt::Global { value: Some(v), .. }
        | Stmt::LetDestructure { value: v, .. }
        | Stmt::Expr(v) => {
            collect_closure_mutated_in_expr(v, in_closure, inner_scopes, out);
        }
        _ => {}
    }
}

fn collect_closure_mutated_in_block(
    block: &Block,
    in_closure: bool,
    inner_scopes: &mut Vec<BTreeSet<String>>,
    out: &mut BTreeSet<String>,
) {
    if in_closure {
        inner_scopes.push(BTreeSet::new());
    }
    for stmt in &block.statements {
        collect_closure_mutated_in_stmt(stmt, in_closure, inner_scopes, out);
    }
    if in_closure {
        inner_scopes.pop();
    }
}

fn collect_closure_mutated_in_expr(
    expr: &Expr,
    in_closure: bool,
    inner_scopes: &mut Vec<BTreeSet<String>>,
    out: &mut BTreeSet<String>,
) {
    if !matches!(expr.kind, ExprKind::IfLet { .. }) {
        expr.visit_operands(|op| collect_closure_mutated_in_expr(op, in_closure, inner_scopes, out));
    }
    match &expr.kind {
        ExprKind::If {
            then_block,
            else_block,
            ..
        } => {
            collect_closure_mutated_in_block(then_block, in_closure, inner_scopes, out);
            if let Some(else_block) = else_block {
                collect_closure_mutated_in_block(else_block, in_closure, inner_scopes, out);
            }
        }
        ExprKind::IfLet {
            clauses,
            then_block,
            else_block,
        } => {
            if in_closure {
                inner_scopes.push(BTreeSet::new());
            }
            for clause in clauses {
                match clause {
                    crate::ast::IfLetClause::Let { pattern, value, .. } => {
                        collect_closure_mutated_in_expr(value, in_closure, inner_scopes, out);
                        if in_closure && let Some(scope) = inner_scopes.last_mut() {
                            pattern.for_each_binding(|name, _, _| {
                                scope.insert(name.to_owned());
                            });
                        }
                    }
                    crate::ast::IfLetClause::Condition(expr) => {
                        collect_closure_mutated_in_expr(expr, in_closure, inner_scopes, out);
                    }
                }
            }
            collect_closure_mutated_in_block(then_block, in_closure, inner_scopes, out);
            if in_closure {
                inner_scopes.pop();
            }
            if let Some(else_block) = else_block {
                collect_closure_mutated_in_block(else_block, in_closure, inner_scopes, out);
            }
        }
        ExprKind::When { arms, .. } => {
            for arm in arms {
                if in_closure {
                    let mut bindings = BTreeSet::new();
                    arm.for_each_binding(|b, _, _| {
                        bindings.insert(b.to_owned());
                    });
                    inner_scopes.push(bindings);
                }
                if let Some(guard) = &arm.guard {
                    collect_closure_mutated_in_expr(guard, in_closure, inner_scopes, out);
                }
                collect_closure_mutated_in_block(&arm.body, in_closure, inner_scopes, out);
                if in_closure {
                    inner_scopes.pop();
                }
            }
        }
        ExprKind::Lambda { parameters, body } => {
            let mut saved = std::mem::take(inner_scopes);
            let mut param_scope = BTreeSet::new();
            for p in parameters {
                param_scope.insert(p.name.clone());
            }
            inner_scopes.push(param_scope);
            collect_closure_mutated_in_block(body, true, inner_scopes, out);
            *inner_scopes = std::mem::take(&mut saved);
        }
        ExprKind::Block(body) => {
            let mut saved = std::mem::take(inner_scopes);
            collect_closure_mutated_in_block(body, true, inner_scopes, out);
            *inner_scopes = std::mem::take(&mut saved);
        }
        ExprKind::Call {
            trailing_block: Some(body),
            ..
        } => {
            let mut saved = std::mem::take(inner_scopes);
            collect_closure_mutated_in_block(body, true, inner_scopes, out);
            *inner_scopes = std::mem::take(&mut saved);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests;
