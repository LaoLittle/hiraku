//! Structured Command List model extracted from real Hiraku `.hks` AST + comments.
//!
//! `.hks` source text always remains the single source of truth; each [`CommandItem`]
//! keeps its exact byte span so Inspector edits modify source text losslessly and
//! compose cleanly with undo/redo and formatting.

mod execution;
mod handles;
mod input_patch;
mod operations;
mod parse;
mod parse_calls;
mod parse_dialogue;
mod parse_fluent;
mod parse_statements;
mod presets;
mod render;
pub mod semantic;
mod source_patch;
mod structure;
mod summaries;
mod types;
mod values;

#[cfg(test)]
mod tests;

pub use handles::{collect_script_handles, script_handles_for_type};
pub use input_patch::{
    InputPatchModel, InputPermissionsModel, format_input_patch_expr, parse_input_patch_expr,
};
pub use operations::{
    default_fluent_method_args_with, expand_compact_fluent_view, fluent_family_alternatives,
};
pub use parse::parse_command_list;
pub use presets::NewCommandPreset;
pub use render::render_command_replacement;
pub use semantic::{
    ArgRef, AssignmentCommand, AssignmentSpans, AudioActionCommand, BoundInvocation, CallArg,
    CallShape, CatalogOperation, ClassifiedCall, CompletionMode, DynamicCall, EditOutcome,
    EditPlan, EditPlanError, EditPostcondition, EditSyntaxMode, FluentCommand, FluentModifier,
    FluentRoot, HandleTypes, InvocationSpans, LiteralValue, Operation, PrinterCommand,
    ProfileCommand, ProfileFallback, ProfileRead, ProfileReadSpans, ProjectFnCall, ProtectedSpan,
    ResultBinding, SaveSlotCommand, SaveSlotQueryKind, SceneActionCommand, ScopedCommand,
    SemanticContext, SemanticStatement, SourcePatch, StoryCommand, SuspendPolicy, SystemCommand,
    TypeSelection, UiCommand, ValueExpr, VariableCommand, VariableSpans, analyze_source,
    analyze_statement, call_path, call_type_args_range, classify_call, parse_value,
    plan_assignment_edit, plan_invocation_edit, plan_statement_edit, plan_value_edit,
    plan_variable_edit, profile_kind_from_hks, profile_kind_hks, render_fallback,
    semantic_statement_at, with_profile_type,
};
pub use source_patch::{apply_command_edit, escape_hks_string};
pub(crate) use source_patch::quote_hks_string;
pub use structure::{
    command_subtree_end, delete_command, insert_command_after, insert_command_into_block,
    insert_else_into_if, insert_option_into_choice, movable_sibling_indices,
    move_top_level_command, reorder_command_in_siblings,
};
pub use types::{
    AsyncExecMode, AudioStopAction, AudioVolumeTarget, CommandCategory, CommandFields, CommandItem,
    CommandKind, DialogueMode, FluentModifierCall, ScriptHandleBinding, story_fluent_schema,
};
pub use values::{format_audio_volume_target, parse_audio_volume_target};
