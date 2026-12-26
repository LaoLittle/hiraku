//! Zero-callee semantic domain model, shared [`ValueExpr`], precedence engine, and span-exact
//! [`SourcePatch`] / [`EditPlan`] planner for Wave 3.

pub mod classify;
pub mod operations;
pub mod patch;
pub mod precedence;
pub mod scoped;
pub mod values;

pub use classify::{
    AssignmentCommand, AssignmentSpans, ClassifiedCall, HandleTypes, SemanticContext,
    SemanticStatement, VariableCommand, VariableSpans, analyze_source, analyze_statement,
    call_path, call_type_args_range, classify_call, semantic_statement_at,
};
pub use operations::{
    ArgRef, AudioActionCommand, BoundInvocation, CallArg, CallShape, CatalogOperation,
    CompletionMode, DynamicCall, FluentCommand, FluentModifier, FluentRoot, InvocationSpans,
    Operation, PrinterCommand, ProfileCommand, ProjectFnCall, ResultBinding, SaveSlotCommand,
    SceneActionCommand, StoryCommand, SuspendPolicy, SystemCommand, UiCommand,
};
pub use patch::{
    EditOutcome, EditPlan, EditPlanError, EditPostcondition, EditSyntaxMode, ProtectedSpan,
    SourcePatch, plan_assignment_edit, plan_invocation_edit, plan_statement_edit, plan_value_edit,
    plan_variable_edit, render_fallback, with_profile_type,
};
pub use scoped::ScopedCommand;
pub use values::{
    LiteralValue, ProfileFallback, ProfileRead, ProfileReadSpans, SaveSlotQueryKind, TypeSelection,
    ValueExpr, parse_value, profile_kind_from_hks, profile_kind_hks,
};
