//! HKS bindings distinguish rebinding from object updates:
//! `let` fixes a binding, while `var` allows reassignment. Both permit field updates.
//! Global variables use `global let` (initialized) or `global var` (optionally
//! initialized later). `global fn` exports a function.
//!
//! Unannotated numeric locals are constrained by their uses: `let a = 1; let b:
//! Float = a` infers both bindings as Float. Explicit annotations remain fixed.
//! An already typed Int requires `.toFloat()` before use as Float. Numeric
//! literals (including negative literals) can instead be inferred as Float.
//! `.toInt()` explicitly truncates a finite numeric value toward zero; implicit
//! Float-to-Int assignment is rejected. Values outside the exactly representable
//! integer range of the current numeric representation are rejected as well.
//!
//! `Never` is the bottom type. `todo()` and `unreachable()` trap; calls whose
//! result is Never are followed by a VM trap if a host incorrectly returns.
//! A value-returning named function's tail expression returns to its caller;
//! it does not emit a separate statement hook. Unit-returning procedures and
//! closure command lists continue to emit their statement hooks.
//! Any requires an explicit cast before assignment to a concrete script type;
//! native calls can accept dynamic values and validate them at the Rust boundary.
//!
//! `extend Player { fn score(self) -> Int { self.value } }` defines an instance
//! method using the same function/bytecode machinery as ordinary functions.
//! Methods without `self` are static: `extend Player { fn name() -> String {
//! "Player" } }` is called with `Player.name()`, without creating an instance.
//! Method lookup uses the canonical receiver type; primitive receivers are not
//! boxed. Records, including `self`, use execution-owned object references;
//! aliases and function arguments share field mutations. Primitive values are copied.
//! Generic extend blocks and bound-method values are not supported yet.
//!
//! Callable annotations use right-associative arrows: `(Int) -> (Int) -> ()`.
//! The unit type is spelled `()`; the standard prelude defines the transparent
//! alias `type Unit = ()`. Closure parameters can infer their types from an
//! expected callable signature. Native adapters may still use the erased
//! `Function` capability when a concrete signature is not available.
//!
//! In an extend, `let A = 1` declares a static constant accessed as `Player.A`.
//! Constant expressions may contain scalar or aggregate literals, but no calls.
//! Extension constants initialize once per runtime on first access. Repeated
//! reads share the same object; the binding is immutable, its fields are not.
//! Computed properties use `var score: Int { get() { ... } set(value) { ... } }`
//! for static access, or `get(self)` and `set(self, value)` for instance access.
//! Accessors lower to ordinary script functions. Both accessors must agree on
//! their receiver; setters must name their new-value parameter.
//!
//! Object collection is non-moving mark-and-sweep. Shared-heap owners enumerate
//! all VM and host roots at safe points. IDs are never reused, and snapshots
//! retain the reachable graph's identity. Standalone VM users supply retained
//! host values to `Vm::collect_objects`; linked execution also collects at
//! allocation thresholds because its host boundary exports owned values.
//!
//! Linked modules address one canonical [`GlobalFrame`]. Embeddings move both
//! globals and the object heap into the active VM and back on every exit path.
//! Save session globals once, root them during collection, and use
//! [`GlobalRevision`] to invalidate views without exporting the whole model.
//!
//! Modules are first-class values derived from file and directory paths (`@foo`,
//! `@root.ui.title`, `@super.common`), bound locally with `let m = @module` or
//! destructured with `let .{ member } = @module`.
//!
//! The bundled `std/core.hks` defines panic/todo/unreachable and numeric methods.
//! Only compiler operations in [`intrinsics`] receive dedicated lowering;
//! unused core definitions are omitted from the self-contained bytecode.

#![warn(unreachable_pub)]
#![cfg_attr(not(test), warn(clippy::expect_used))]

pub mod ast;
pub mod attributes;
pub use hiraku_hson::bhson;
pub mod blocks;
pub mod call_binding;
pub mod cst;
mod duration;
pub mod format;
pub mod format_spec;
pub use duration::{DurationError, ScriptDuration};
pub mod hir;
pub use hiraku_hson::hson;
pub mod intrinsics;
pub use hiraku_hson::lex;
mod limits;
pub mod linked_vm;
pub mod linker;
pub mod mir;
pub mod native;
pub mod objects;
pub mod persistence;
pub mod source_text;
pub use objects::{ObjectHeap, ObjectId};
mod fingerprint;
mod globals;
mod module_effects;
mod named;
mod nanbox;
pub use globals::{
    EntryCoordinates, EntryGlobalOwner, EntryGlobalSchema, EntryGlobals, EntryGlobalsError,
    EntryModuleCoordinate, EntrySchema, GlobalFrame, GlobalFrameSnapshot, GlobalLayout,
    GlobalRevision, ImportedEntryGlobals,
};
mod value_heap;
pub use fingerprint::ProgramFingerprint;
pub use string_pool::SharedStrings;
pub mod contract;
pub use contract::TypeOriginLookup;
pub mod debug;
pub mod project;
pub use project::{
    CompiledProject, IncrementalCompileReport, IncrementalProjectCache, ProjectError,
    ProjectLinkPolicy, ScriptSource, TypeOrigins, compile_project, compile_project_incremental,
    compile_project_incremental_with_policy, compile_project_with_hir_pass,
    compile_project_with_policy, compile_project_with_policy_and_hir_pass,
};
pub mod parse;
pub mod register;
pub mod runtime;
mod snapshot_validation;
pub use hiraku_hson::span;
pub mod string_pool;
pub mod symbol;
pub mod template;
pub mod vm;

pub use ast::{
    Argument, Attribute, AutoOp, BinaryOp, Block, CastMode, EnvReference, Expr, ExprKind,
    FunctionParameter, MapField, ModuleDeclaration, NumberUnit, Program, Stmt, SyntaxWarning,
    TypeExpr, TypeExprKind, TypeField, WhenArm, WhenPattern,
};
pub use attributes::{
    AttributeClass, AttributeSpec, AttributeTarget, AttributeTargets, BuiltinAttributeRegistry,
    SlotTypeCategory,
};
pub use call_binding::{
    AuthoringFloat, BoundCall, BoundSlot, CallBindError, CallParamSpec, CallShapeSignature,
    ConstValue, FieldConstructionSpec, FunctionCallSpec, FunctionParamSpec, ParamIndex,
    ParameterOmission, StructConstructionSpec, TrailingBinding, TrailingSyntax,
    VariadicArgBinding, bind_call_shape, eval_const_default_expr, split_call_arguments,
};
pub use blocks::{
    BlockDocument, BlockDocumentError, BlockId, BlockSourceRange, SourceBlock, block_source_ranges,
    parse_block_document,
};
pub use hir::{
    CompileWarning, CompileWarningCollector,
    HirArena, HirArgument, HirBlock, HirExpr, HirExprKind, HirFunction, HirFunctionId, HirGlobal,
    HirGlobalId, HirLiteral, HirLocal, HirLocalId, HirPlace, HirProgram, HirStmt, HirStmtKind,
    HirWhenArm, LoweringError, ResolvedFunction, ScriptType, StatementValue, TranslatableText,
    TranslatableTextCollector, TypeId, TypeTable, auto_text_id, lower_to_hir,
    normalize_program_symbols,
};
pub use indexmap::IndexMap;
pub use hiraku_errors::{
    Diagnostic, DiagnosticLabel, RenderOptions, Severity, SourceId, SourceMap,
    emit_rendered_diagnostic, render_diagnostics, write_diagnostics, write_rendered_diagnostic,
};
pub use hiraku_script_derive::{HksHandle, hks_define, hks_module};
pub use linked_vm::{
    LinkedVm, LinkedVmError, LinkedVmEvent, LinkedVmFrameSnapshot, LinkedVmSnapshot,
};
pub use linker::{
    LinkError, LinkPolicy, LinkedBytecode, LinkedFunction, LinkedModule, LinkedProgram, ModuleId,
    SerializedLinkedModule, SerializedLinkedProgram, link_bytecode, link_named_modules,
    link_named_modules_with_policy, link_register_modules,
};
pub use mir::{
    MirBasicBlock, MirBlockId, MirConstant, MirFunction, MirInstruction, MirLoweringError,
    MirProgram, MirTerminator, VirtualRegister, lower_hir_to_mir,
};
pub use native::{Never, TextTemplate};
pub use parse::{ParseError, ParseErrorKind, parse_program};
pub use register::{
    Register, RegisterAllocation, RegisterAllocationError, RegisterFrame, allocate_registers,
};
pub use runtime::{
    BuiltinCall, BuiltinId, BuiltinManifest, CallArgument, FunctionSignature, NativeAuthoringMeta,
    NativeEffect, NativeFluentMeta, NativeParamAuthoringMeta, NativeParamNames, NativeRangeMeta,
    NativeReplayPolicy, StaticMember, StaticMemberKind, Value,
};
pub use span::Span;
pub use string_pool::{StringId, StringPool};
pub use symbol::{SymbolId, SymbolInterner, SymbolManifest};
pub use vm::{
    BYTECODE_VERSION, Bytecode, CompileError, Constant, GlobalDeclaration, Instruction, SymbolCall,
    Vm, VmError, VmEvent, VmSnapshot, VmStatus, compile_with_manifest,
};
/// Source code of the bundled HKS core standard library (`std/core.hks`).
pub const CORE_STDLIB_SOURCE: &str = include_str!("std/core.hks");

extern crate self as hiraku_script;
