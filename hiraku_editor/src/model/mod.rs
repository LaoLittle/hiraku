pub mod asset_import;
pub mod async_tasks;
pub mod authoring;
pub mod character_doc;
pub mod code_buffer;
pub mod command_list;
pub mod condition_expr;
pub mod graph;
pub mod hdp_build;
pub mod layout_engine;
pub mod project;
pub mod psd;
pub mod settings_doc;
pub mod texture_decode;
pub mod ui_document;
pub mod ui_preview_layout;
pub mod universal_inspector;
pub mod workspace;

#[cfg(test)]
pub(crate) mod snippet_tests;

pub use asset_import::{
    AssetImportKind, AudioCategory, AudioImportOptions, ImportReport, ProjectAssetDirs,
    TextureCategory, TextureImportOptions, build_audio_id, build_texture_id,
    find_movie_alpha_layout, import_asset_auto, import_audio, import_character_bundle, import_font,
    import_movie, import_psd, import_texture, normalize_asset_slug, refresh_project_after_import,
    resolve_project_asset_dirs, toggle_movie_alpha_layout,
};
pub use hdp_build::{HdpBuildOptions, HdpBuildReport, UastcQualityPreset, build_hdp_package};
pub use psd::{PsdCacheSyncResult, sync_project_psd_caches};
pub use async_tasks::{
    ActiveTaskCandidate, ProjectFunctionSig, ProjectParamSig, TaskBindingAnalysis, TaskHandleInfo,
    active_task_candidates_before, analyze_task_bindings, can_await_command, can_split_deferred,
    collect_project_functions, command_execution_contract, next_unique_task_handle,
    producer_handle_name, split_command_to_deferred_await, task_color,
};
pub use authoring::{
    AuthoringFunctionSig, AuthoringIndex, AuthoringParamSig, BuilderId, BuilderSpec, ConstructorId,
    ConstructorSpec, DocumentFacts, EngineCatalog, ExecutionContract, FunctionIndex, GlobalVarIndex,
    KeyValidationError, MethodId, MethodSpec, OperationCategory, OperationId, OperationSpec,
    ParamSpec, ParamValueKind, PresentationMeta, ProfileKeyFacts, ProfileValueKind, ResultContract,
    SaveSlotFacts, SignatureId, SignatureSpec, SymbolOccurrence, TypeId, TypeRef, TypeResolution,
    UiScreen, UiScreenIndex, VariableBinding, engine_catalog, group_profile_keys_by_prefix,
    validate_profile_key, validate_save_slot_key,
};
pub use command_list::{
    ArgRef, AssignmentCommand, AssignmentSpans, AsyncExecMode, AudioActionCommand, AudioStopAction,
    AudioVolumeTarget, BoundInvocation, CallArg, CallShape, CatalogOperation, ClassifiedCall,
    CommandFields, CommandItem, CommandKind, CompletionMode, DialogueMode, DynamicCall,
    EditOutcome, EditPlan, EditPlanError, EditPostcondition, EditSyntaxMode, FluentCommand,
    FluentModifier, FluentModifierCall, FluentRoot, HandleTypes, InputPatchModel,
    InputPermissionsModel, InvocationSpans, LiteralValue, NewCommandPreset, Operation,
    PrinterCommand, ProfileCommand, ProfileFallback, ProfileRead, ProfileReadSpans, ProjectFnCall,
    ProtectedSpan, ResultBinding, SaveSlotCommand, SaveSlotQueryKind, SceneActionCommand,
    ScopedCommand, ScriptHandleBinding, SemanticContext, SemanticStatement, SourcePatch,
    StoryCommand, SuspendPolicy, SystemCommand, TypeSelection, UiCommand, ValueExpr,
    VariableCommand, VariableSpans, analyze_source, analyze_statement, apply_command_edit,
    call_path, call_type_args_range, classify_call, collect_script_handles, command_subtree_end,
    default_fluent_method_args_with, delete_command, expand_compact_fluent_view,
    fluent_family_alternatives,
    format_audio_volume_target, format_input_patch_expr, insert_command_after, insert_else_into_if,
    movable_sibling_indices, move_top_level_command, parse_audio_volume_target, parse_command_list,
    parse_input_patch_expr, parse_value, plan_assignment_edit, plan_invocation_edit,
    plan_statement_edit, plan_value_edit, plan_variable_edit, profile_kind_from_hks,
    profile_kind_hks, render_fallback, reorder_command_in_siblings, script_handles_for_type,
    semantic_statement_at, story_fluent_schema, with_profile_type,
};
pub use condition_expr::{
    AtomOriginal, BUILTIN_CONDITION_QUERIES, BuiltinConditionQuery, ConditionAtom,
    ConditionCombinator, ConditionNode, ConditionOp, ConditionOperandKind, ConditionTree,
    DurationUnit, PointKind, ValueSourceMode, classify_value_expr, format_duration_expr,
    format_point_expr, humanize_condition, parse_condition_tree, parse_condition_tree_with_context,
    parse_duration_expr, parse_inline_call_expr, parse_point_expr, serialize_condition_tree,
};
pub use ui_document::{
    UiCallbackAction, parse_ui_callback_action, parse_ui_callback_action_with_index,
    render_ui_callback_action,
};
pub use graph::{
    BasicBlockKind, CachedScriptAnalysis, GraphEdge, GraphGroupFrame, GraphGroupKind,
    GraphNodeData, GraphNodeKind, ScriptBlockSpan, StoryGraph, build_folder_subgraph_cached,
    build_script_cfg_graph, build_story_graph, build_story_graph_cached,
    extract_script_block_spans, innermost_block_span,
};
pub use project::{
    AssetCatalogIndex, BatchDocumentEdit, BottomDrawerTab, ChoiceParamRequirement,
    DiagnosticSeverity, EditBatch, EditBatchError, EditorDiagnostic, EditorProject, GraphScope,
    LogEntry, LogLevel, ProjectCheckReport, ScriptDocument, UndoTargetDoc,
};
pub use workspace::{
    AsyncDraftWorker, DraftSnapshot, HubConfig, HubProjectEntry, HubProjectSummary,
    ProjectMetadata, ProjectStructure, WorkspaceSession, canonicalize_clean, clear_draft_snapshot,
    ensure_silent_standby_project, format_relative_time, hub_config_file, load_draft_snapshot,
    load_project_metadata, load_workspace_session, save_draft_snapshot, save_project_metadata,
    save_workspace_session, scaffold_new_project, scaffold_new_project_at, scope_key,
};
