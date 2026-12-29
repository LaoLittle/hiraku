use super::components::{
    ToggleOnClickCodeModeBtn, UiCallbackParamInput, UiFieldInput, UiFieldKind,
};
use super::inspector::{init_seeded_input, spawn_single_field_row, spawn_validated_field_row};
use super::state::{UiEditorState, apply_ui_source_edit, quick_hash};
use crate::layout::Tooltip;
use crate::model::EditorProject;
use crate::model::authoring::{
    AuthoringFunctionSig, AuthoringIndex, AuthoringParamSig, ExecutionContract,
    KeyValidationError, ProfileValueKind, ResultContract, ScriptDomain, TypeResolution,
    engine_catalog, validate_profile_key, validate_save_slot_key,
};
use crate::model::command_list::semantic::{
    AssignmentCommand, AudioActionCommand, CallArg, CatalogOperation, LiteralValue, Operation,
    ProfileCommand, ProjectFnCall, SaveSlotCommand, SemanticContext, StoryCommand, SystemCommand,
    TypeSelection, UiCommand, ValueExpr, parse_value, profile_kind_hks,
};
use crate::model::ui_document::{
    UiCallbackAction, parse_ui_callback_action_with_index, parse_ui_document_entry_with_env,
    render_ui_callback_action, render_ui_callback_action_for_modal, update_widget_content,
    update_widget_on_click,
};
use crate::theme::colors;
use crate::ui::widgets::{
    FieldSync, FormRowLayout, InlineNoticeSpec, NoticeSeverity, PillBadgeSpec, PillTone,
    QuickPickActivated, QuickPickItem, SegmentOption, SegmentSelected, ValidationState,
    should_emit_text_edit, spawn_form_row, spawn_inline_notice, spawn_pill_badge,
    spawn_quick_pick_chips, spawn_segmented_chips,
};
use bevy::feathers::constants::fonts;
use hiraku_petals::{PetalsTextInput, PetalsTextInputContainer};
use bevy::input_focus::InputFocus;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::{EditableText, FontSourceTemplate, TextEditChange};
use bevy::window::SystemCursorIcon;
use hiraku_script::ast::Stmt;

const CLEAR_ON_CLICK_SENTINEL: &str = "__clear_onclick__";

// ---------------------------------------------------------------------------
// AST-Backed `ScriptDomain::Ui` Semantic Action Helpers (Zero String-Split)
// ---------------------------------------------------------------------------

pub(super) fn parse_ui_action(
    raw: &str,
    active_ui_path: &str,
    index: &AuthoringIndex,
) -> UiCallbackAction {
    parse_ui_callback_action_with_index(raw, active_ui_path, Some(index))
}

/// Parses a single HKS value expression via `hiraku_script::parse_program` in `ScriptDomain::Ui`.
pub(super) fn parse_ui_value_expr(
    raw_expr: &str,
    active_ui_path: &str,
    index: &AuthoringIndex,
) -> ValueExpr {
    let trimmed = raw_expr.trim();
    if trimmed.is_empty() {
        return ValueExpr::string("");
    }
    let wrapper = format!("fn __ui_val() {{\nlet __v = {trimmed}\n}}\n");
    if let Ok(program) = hiraku_script::parse_program(&wrapper)
        && let Some(Stmt::Function { body, .. }) = program.statements.first()
        && let Some(Stmt::Let { value, .. }) = body.statements.first()
    {
        let ctx = SemanticContext::ui(active_ui_path, Some(index));
        return parse_value(&wrapper, value, Some(&ctx));
    }
    ValueExpr::RawExpr(trimmed.to_string())
}

fn ui_execution_for_callee(callee: &str) -> ExecutionContract {
    engine_catalog()
        .operation_by_callee(ScriptDomain::Ui, callee)
        .map(|spec| spec.execution.clone())
        .unwrap_or(ExecutionContract {
            result: ResultContract::Unit,
            requires_trailing_block: false,
        })
}

pub(super) fn build_ui_invoke_action(operation: Operation, preserve_coerce: bool) -> UiCallbackAction {
    let execution = match &operation {
        Operation::ProjectFn(pfn) => {
            if matches!(pfn.return_type.as_str(), "()" | "Unit" | "Never" | "UiEffect") {
                ExecutionContract {
                    result: ResultContract::Unit,
                    requires_trailing_block: false,
                }
            } else {
                ExecutionContract {
                    result: ResultContract::Value(pfn.return_type.clone()),
                    requires_trailing_block: false,
                }
            }
        }
        other => ui_execution_for_callee(&other.callee()),
    };
    let needs_unit_coercion = matches!(
        (&operation, &execution.result),
        (Operation::ProjectFn(_), ResultContract::Value(_))
    );
    UiCallbackAction::Invoke {
        operation,
        execution,
        coerce_unit: preserve_coerce || needs_unit_coercion,
    }
}

pub(super) fn build_ui_catalog_invoke(
    callee: &str,
    args: Vec<ValueExpr>,
    preserve_coerce: bool,
) -> UiCallbackAction {
    let call_args: Vec<CallArg> = args.into_iter().map(CallArg::positional).collect();
    let op = if let Some(spec) = engine_catalog().operation_by_callee(ScriptDomain::Ui, callee) {
        Operation::Catalog(CatalogOperation {
            operation: spec.id,
            callee: callee.to_string(),
            type_arguments: Vec::new(),
            args: call_args,
        })
    } else {
        match (callee, call_args.as_slice()) {
            ("exit", []) => Operation::System(SystemCommand::Exit),
            ("audio.stopVoice", []) => Operation::AudioAction(AudioActionCommand::StopVoice),
            _ => Operation::Catalog(CatalogOperation {
                operation: crate::model::authoring::OperationId(0),
                callee: callee.to_string(),
                type_arguments: Vec::new(),
                args: call_args,
            }),
        }
    };
    build_ui_invoke_action(op, preserve_coerce)
}

fn value_display_or_hks(v: &ValueExpr) -> String {
    v.as_str_literal()
        .map(ToString::to_string)
        .unwrap_or_else(|| v.to_hks())
}

fn slot_value_from_input(raw: &str, active_ui_path: &str, index: &AuthoringIndex) -> ValueExpr {
    let trimmed = raw.trim();
    if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        parse_ui_value_expr(trimmed, active_ui_path, index)
    } else {
        ValueExpr::string(trimmed)
    }
}

fn slot_validation(slot: &ValueExpr) -> ValidationState {
    match slot {
        ValueExpr::Literal(LiteralValue::String(s)) => match validate_save_slot_key(s) {
            Ok(_) => ValidationState::Valid,
            Err(KeyValidationError::Blank) => {
                ValidationState::Error("Save slot key cannot be empty".into())
            }
            Err(KeyValidationError::InvalidSlotCharacter) => ValidationState::Error(
                "Save slot keys allow only ASCII letters, digits, '_' and '-'".into(),
            ),
        },
        _ => ValidationState::Valid,
    }
}

fn profile_key_validation(key: &ValueExpr) -> ValidationState {
    match key {
        ValueExpr::Literal(LiteralValue::String(s)) => match validate_profile_key(s) {
            Ok(_) => ValidationState::Valid,
            Err(_) => ValidationState::Error("Profile key cannot be blank".into()),
        },
        _ => ValidationState::Valid,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UiProfileValueMode {
    Bool,
    Int,
    Float,
    String,
    Expr,
}

impl UiProfileValueMode {
    fn id(self) -> &'static str {
        match self {
            Self::Bool => "Bool",
            Self::Int => "Int",
            Self::Float => "Float",
            Self::String => "String",
            Self::Expr => "Expr",
        }
    }

    fn from_id(id: &str) -> Self {
        match id {
            "Bool" => Self::Bool,
            "Int" => Self::Int,
            "Float" => Self::Float,
            "String" => Self::String,
            _ => Self::Expr,
        }
    }

    fn from_value_and_ty(val: &ValueExpr, ty: &TypeSelection) -> Self {
        if let TypeSelection::Explicit(kind) = ty {
            return match kind {
                ProfileValueKind::Bool => Self::Bool,
                ProfileValueKind::Int => Self::Int,
                ProfileValueKind::Float => Self::Float,
                ProfileValueKind::String => Self::String,
                ProfileValueKind::Custom(_) => Self::Expr,
            };
        }
        match val {
            ValueExpr::Literal(LiteralValue::Bool(_)) => Self::Bool,
            ValueExpr::Literal(LiteralValue::Int(_)) => Self::Int,
            ValueExpr::Literal(LiteralValue::Float(_)) => Self::Float,
            ValueExpr::Literal(LiteralValue::String(_)) => Self::String,
            _ => Self::Expr,
        }
    }

    fn default_value(self) -> ValueExpr {
        match self {
            Self::Bool => ValueExpr::Literal(LiteralValue::Bool(true)),
            Self::Int => ValueExpr::Literal(LiteralValue::Int("0".into())),
            Self::Float => ValueExpr::Literal(LiteralValue::Float("1.0".into())),
            Self::String => ValueExpr::string(""),
            Self::Expr => ValueExpr::Variable("value".into()),
        }
    }

    fn to_type_selection(self, prev: &TypeSelection) -> TypeSelection {
        match prev {
            TypeSelection::Inferred => TypeSelection::Inferred,
            TypeSelection::Explicit(_) => match self {
                Self::Bool => TypeSelection::Explicit(ProfileValueKind::Bool),
                Self::Int => TypeSelection::Explicit(ProfileValueKind::Int),
                Self::Float => TypeSelection::Explicit(ProfileValueKind::Float),
                Self::String => TypeSelection::Explicit(ProfileValueKind::String),
                Self::Expr => prev.clone(),
            },
        }
    }
}

fn default_value_for_param(param: &AuthoringParamSig) -> ValueExpr {
    match param.ty.as_str() {
        "Bool" => ValueExpr::Literal(LiteralValue::Bool(false)),
        "Int" => ValueExpr::Literal(LiteralValue::Int("0".into())),
        "Float" => ValueExpr::Literal(LiteralValue::Float("0.0".into())),
        "Duration" => ValueExpr::Literal(LiteralValue::Duration("250ms".into())),
        "String" => ValueExpr::string(""),
        _ => ValueExpr::Literal(LiteralValue::Null),
    }
}

fn parse_param_input_value(
    raw: &str,
    param_ty: &str,
    active_ui_path: &str,
    index: &AuthoringIndex,
) -> ValueExpr {
    let trimmed = raw.trim();
    match param_ty {
        "String" => {
            if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
                parse_ui_value_expr(trimmed, active_ui_path, index)
            } else {
                ValueExpr::string(trimmed)
            }
        }
        "Int" if trimmed.parse::<i64>().is_ok() => {
            ValueExpr::Literal(LiteralValue::Int(trimmed.to_string()))
        }
        "Float" if trimmed.parse::<f64>().is_ok() => {
            let formatted = if trimmed.contains('.') {
                trimmed.to_string()
            } else {
                format!("{trimmed}.0")
            };
            ValueExpr::Literal(LiteralValue::Float(formatted))
        }
        "Bool" if matches!(trimmed, "true" | "false") => {
            ValueExpr::Literal(LiteralValue::Bool(trimmed == "true"))
        }
        _ => parse_ui_value_expr(trimmed, active_ui_path, index),
    }
}

fn callable_project_functions<'a>(
    index: &'a AuthoringIndex,
    active_ui_path: &str,
) -> Vec<(String, &'a AuthoringFunctionSig)> {
    let mut out = Vec::new();
    for sig in &index.functions.declarations {
        if sig.is_ui_component || (sig.path != active_ui_path && !sig.exported) {
            continue;
        }
        if sig.path == active_ui_path {
            out.push((sig.name.clone(), sig));
        } else {
            let mod_ref =
                EditorProject::format_relative_script_target(active_ui_path, &sig.path);
            if !mod_ref.is_empty() {
                out.push((format!("{mod_ref}.{}", sig.name), sig));
            }
        }
    }
    out
}

fn build_project_fn_action(
    callee: &str,
    sig: &AuthoringFunctionSig,
    existing_args: Option<&[CallArg]>,
    preserve_coerce: bool,
) -> UiCallbackAction {
    let args: Vec<CallArg> = sig
        .params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            existing_args
                .and_then(|a| a.get(i))
                .cloned()
                .unwrap_or_else(|| CallArg::positional(default_value_for_param(p)))
        })
        .collect();
    let op = Operation::ProjectFn(ProjectFnCall {
        callee: callee.to_string(),
        definition_path: sig.path.clone(),
        definition_line: sig.line,
        params: sig.params.clone(),
        return_type: sig.return_type.clone(),
        type_arguments: Vec::new(),
        args,
    });
    build_ui_invoke_action(op, preserve_coerce)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UiActionFamily {
    None,
    Storage,
    Profile,
    OpenUi,
    Close,
    Audio,
    State,
    Flow,
    ProjectFn,
    Custom,
}

impl UiActionFamily {
    fn id(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Storage => "storage",
            Self::Profile => "profile",
            Self::OpenUi => "open_ui",
            Self::Close => "close",
            Self::Audio => "audio",
            Self::State => "state",
            Self::Flow => "flow",
            Self::ProjectFn => "project_fn",
            Self::Custom => "custom",
        }
    }

    fn classify(action: &UiCallbackAction) -> Self {
        match action {
            UiCallbackAction::None => Self::None,
            UiCallbackAction::CloseModal { .. } => Self::Close,
            UiCallbackAction::Assign(_) => Self::State,
            UiCallbackAction::Invoke { operation, .. } => match operation {
                Operation::SaveSlot(_) => Self::Storage,
                Operation::Profile(_) => Self::Profile,
                Operation::Ui(UiCommand::Open { .. } | UiCommand::OpenRole { .. }) => Self::OpenUi,
                Operation::ProjectFn(_) => Self::ProjectFn,
                Operation::AudioAction(_) => Self::Audio,
                Operation::Story(StoryCommand::Goto { .. })
                | Operation::System(SystemCommand::Exit) => Self::Flow,
                Operation::Catalog(cat) => match cat.callee.as_str() {
                    "sfx"
                    | "audio.playBgm"
                    | "audio.stopBgm"
                    | "audio.playVoice"
                    | "audio.stopVoice"
                    | "audio.pauseVoice"
                    | "audio.resumeVoice" => Self::Audio,
                    "preferences.setAutoDialogue"
                    | "preferences.setFastForward"
                    | "story.hideInterface" => Self::Flow,
                    _ => Self::Custom,
                },
                _ => Self::Custom,
            },
            UiCallbackAction::MultiOrCustom { .. } => Self::Custom,
        }
    }
}

fn apply_rendered_callback(
    project: &mut EditorProject,
    state: &mut UiEditorState,
    action: Option<&UiCallbackAction>,
) {
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(node) = state.model.node(sel_id).cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let modal_param = state
        .model
        .outline
        .active_entry()
        .and_then(|e| e.modal_context_param_name());
    let rendered = match action {
        None | Some(UiCallbackAction::None) => String::new(),
        Some(act) => render_ui_callback_action_for_modal(act, modal_param),
    };
    let updated = update_widget_on_click(&source, &node, &rendered);
    if updated != source {
        apply_ui_source_edit(project, state, updated);
    }
}

fn apply_live_field_callback_edit(
    project: &mut EditorProject,
    state: &mut UiEditorState,
    path: &str,
    source: &str,
    updated: String,
) {
    if updated != source && hiraku_script::parse_program(&updated).is_ok() {
        let env = state.build_preview_environment(project, &updated);
        state.model = parse_ui_document_entry_with_env(
            &updated,
            &env,
            state.active_entry.as_deref(),
        );
        state.last_doc_source_hash = quick_hash(&updated);
        project.update_raw_source(path, updated);
        project.sync_authoring_index();
        state.authoring_index.sync_project(project);
        state.canvas_dirty = true;
        state.diag_dirty = true;
    }
}

// ---------------------------------------------------------------------------
// Observers for Semantic Callback Controls
// ---------------------------------------------------------------------------

pub(super) fn on_toggle_on_click_code_mode(
    mut press: On<PointerPress>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.on_click_code_mode = !state.on_click_code_mode;
    state.inspector_dirty = true;
    press.propagate(false);
}

pub(super) fn on_quick_on_click_expr_activated(
    ev: On<QuickPickActivated>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(node) = state.model.node(sel_id).cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let expr = if ev.value == CLEAR_ON_CLICK_SENTINEL {
        ""
    } else {
        ev.value.as_str()
    };
    let updated = update_widget_on_click(&source, &node, expr);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_action_family_selected(
    ev: On<SegmentSelected>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if ev.selected_id == "custom" {
        state.on_click_code_mode = true;
        state.inspector_dirty = true;
        return;
    }
    state.on_click_code_mode = false;

    let active_ui_path = state
        .active_doc
        .clone()
        .unwrap_or_else(|| "ui/screen.hks".to_string());
    let mut switch_to_code = false;
    let action = {
        let index = state.effective_index(&project);
        match ev.selected_id.as_str() {
            "none" => None,
            "storage" => {
                let default_slot = index
                    .save_slots
                    .values()
                    .find(|s| s.is_valid_key)
                    .map(|s| s.key.as_str())
                    .unwrap_or("slot_1");
                Some(build_ui_invoke_action(
                    Operation::SaveSlot(SaveSlotCommand::Save {
                        slot: ValueExpr::string(default_slot),
                    }),
                    false,
                ))
            }
            "profile" => {
                let (key, val) = if let Some(facts) = index.profile_keys.values().next() {
                    let default_val = match &facts.inferred_type {
                        TypeResolution::Known(ProfileValueKind::Int) => {
                            ValueExpr::Literal(LiteralValue::Int("0".into()))
                        }
                        TypeResolution::Known(ProfileValueKind::Float) => {
                            ValueExpr::Literal(LiteralValue::Float("1.0".into()))
                        }
                        TypeResolution::Known(ProfileValueKind::String) => ValueExpr::string(""),
                        _ => ValueExpr::Literal(LiteralValue::Bool(true)),
                    };
                    (facts.key.clone(), default_val)
                } else {
                    (
                        "prefs/option".to_string(),
                        ValueExpr::Literal(LiteralValue::Bool(true)),
                    )
                };
                Some(build_ui_invoke_action(
                    Operation::Profile(ProfileCommand::Write {
                        key: ValueExpr::string(&key),
                        value: val,
                        ty: TypeSelection::Inferred,
                    }),
                    false,
                ))
            }
            "open_ui" => Some(default_open_ui_action(&project, index, &active_ui_path)),
            "close" => default_close_modal_action(state.model.outline.active_entry()),
            "audio" => {
                let first_sfx = project
                    .assets
                    .engine_catalog
                    .sfx
                    .first()
                    .map(|s| s.id.clone())
                    .unwrap_or_else(|| "click".to_string());
                Some(build_ui_catalog_invoke(
                    "sfx",
                    vec![ValueExpr::string(&first_sfx)],
                    false,
                ))
            }
            "state" => {
                let (var_name, init_val) = state
                    .model
                    .outline
                    .state_vars
                    .first()
                    .map(|sv| {
                        let default_rhs = match sv.ty_raw.as_deref() {
                            Some("Bool") => ValueExpr::Literal(LiteralValue::Bool(true)),
                            Some("Int") => ValueExpr::Literal(LiteralValue::Int("1".into())),
                            Some("Float") => ValueExpr::Literal(LiteralValue::Float("1.0".into())),
                            _ => ValueExpr::string(""),
                        };
                        (sv.name.clone(), default_rhs)
                    })
                    .unwrap_or_else(|| ("selected".to_string(), ValueExpr::string("")));
                Some(UiCallbackAction::Assign(AssignmentCommand {
                    target: var_name,
                    value: init_val,
                    spans: None,
                }))
            }
            "flow" => {
                let first_story = project
                    .documents
                    .keys()
                    .find(|p| !project.is_ui_script(p))
                    .map(|p| EditorProject::format_relative_script_target(&active_ui_path, p))
                    .unwrap_or_else(|| "@root.startup".to_string());
                Some(build_ui_invoke_action(
                    Operation::Story(StoryCommand::Goto {
                        target: ValueExpr::ModuleRef(first_story),
                        options: None,
                    }),
                    false,
                ))
            }
            "project_fn" => {
                let funcs = callable_project_functions(index, &active_ui_path);
                if let Some((callee, sig)) = funcs.first() {
                    Some(build_project_fn_action(callee, sig, None, false))
                } else {
                    switch_to_code = true;
                    None
                }
            }
            _ => return,
        }
    };
    if switch_to_code {
        state.on_click_code_mode = true;
        state.inspector_dirty = true;
        return;
    }
    apply_rendered_callback(&mut project, &mut state, action.as_ref());
}

pub(super) fn on_storage_mode_selected(
    ev: On<SegmentSelected>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let active_ui_path = state
        .active_doc
        .clone()
        .unwrap_or_else(|| "ui/screen.hks".to_string());
    let cur_raw = state
        .selected_widget
        .and_then(|id| state.model.node(id))
        .and_then(|n| n.on_click_raw.as_deref())
        .unwrap_or("");
    let parsed = parse_ui_action(cur_raw, &active_ui_path, state.effective_index(&project));
    let (cur_slot, cur_title, coerce) = match parsed {
        UiCallbackAction::Invoke {
            operation: Operation::SaveSlot(cmd),
            coerce_unit,
            ..
        } => match cmd {
            SaveSlotCommand::Save { slot }
            | SaveSlotCommand::Load { slot }
            | SaveSlotCommand::Delete { slot } => (slot, ValueExpr::string("Checkpoint"), coerce_unit),
            SaveSlotCommand::SaveTitled { slot, title } => (slot, title, coerce_unit),
            _ => (
                ValueExpr::string("slot_1"),
                ValueExpr::string("Checkpoint"),
                coerce_unit,
            ),
        },
        _ => (
            ValueExpr::string("slot_1"),
            ValueExpr::string("Checkpoint"),
            false,
        ),
    };
    let next_cmd = match ev.selected_id.as_str() {
        "save" => SaveSlotCommand::Save { slot: cur_slot },
        "save_titled" => SaveSlotCommand::SaveTitled {
            slot: cur_slot,
            title: cur_title,
        },
        "load" => SaveSlotCommand::Load { slot: cur_slot },
        "delete" => SaveSlotCommand::Delete { slot: cur_slot },
        _ => return,
    };
    let act = build_ui_invoke_action(Operation::SaveSlot(next_cmd), coerce);
    apply_rendered_callback(&mut project, &mut state, Some(&act));
}

pub(super) fn on_profile_value_type_selected(
    ev: On<SegmentSelected>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let active_ui_path = state
        .active_doc
        .clone()
        .unwrap_or_else(|| "ui/screen.hks".to_string());
    let cur_raw = state
        .selected_widget
        .and_then(|id| state.model.node(id))
        .and_then(|n| n.on_click_raw.as_deref())
        .unwrap_or("");
    let parsed = parse_ui_action(cur_raw, &active_ui_path, state.effective_index(&project));
    let (key, prev_ty, coerce) = match parsed {
        UiCallbackAction::Invoke {
            operation: Operation::Profile(ProfileCommand::Write { key, ty, .. }),
            coerce_unit,
            ..
        } => (key, ty, coerce_unit),
        _ => (
            ValueExpr::string("prefs/option"),
            TypeSelection::Inferred,
            false,
        ),
    };
    let mode = UiProfileValueMode::from_id(&ev.selected_id);
    let act = build_ui_invoke_action(
        Operation::Profile(ProfileCommand::Write {
            key,
            value: mode.default_value(),
            ty: mode.to_type_selection(&prev_ty),
        }),
        coerce,
    );
    apply_rendered_callback(&mut project, &mut state, Some(&act));
}

pub(super) fn on_profile_bool_selected(
    ev: On<SegmentSelected>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let active_ui_path = state
        .active_doc
        .clone()
        .unwrap_or_else(|| "ui/screen.hks".to_string());
    let cur_raw = state
        .selected_widget
        .and_then(|id| state.model.node(id))
        .and_then(|n| n.on_click_raw.as_deref())
        .unwrap_or("");
    let parsed = parse_ui_action(cur_raw, &active_ui_path, state.effective_index(&project));
    if let UiCallbackAction::Invoke {
        operation: Operation::Profile(ProfileCommand::Write { key, ty, .. }),
        coerce_unit,
        ..
    } = parsed
    {
        let b = ev.selected_id == "true";
        let act = build_ui_invoke_action(
            Operation::Profile(ProfileCommand::Write {
                key,
                value: ValueExpr::Literal(LiteralValue::Bool(b)),
                ty,
            }),
            coerce_unit,
        );
        apply_rendered_callback(&mut project, &mut state, Some(&act));
    }
}

pub(super) fn on_profile_key_quick_pick(
    ev: On<QuickPickActivated>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let active_ui_path = state
        .active_doc
        .clone()
        .unwrap_or_else(|| "ui/screen.hks".to_string());
    let cur_raw = state
        .selected_widget
        .and_then(|id| state.model.node(id))
        .and_then(|n| n.on_click_raw.as_deref())
        .unwrap_or("");
    let next_action = {
        let index = state.effective_index(&project);
        let parsed = parse_ui_action(cur_raw, &active_ui_path, index);
        let (prev_val, prev_ty, coerce) = match parsed {
            UiCallbackAction::Invoke {
                operation: Operation::Profile(ProfileCommand::Write { value, ty, .. }),
                coerce_unit,
                ..
            } => (value, ty, coerce_unit),
            _ => (
                ValueExpr::Literal(LiteralValue::Bool(true)),
                TypeSelection::Inferred,
                false,
            ),
        };
        let adapted_val = match index
            .profile_keys
            .get(&ev.value)
            .map(|f| &f.inferred_type)
        {
            Some(TypeResolution::Known(ProfileValueKind::Bool))
                if !matches!(prev_val, ValueExpr::Literal(LiteralValue::Bool(_))) =>
            {
                ValueExpr::Literal(LiteralValue::Bool(true))
            }
            Some(TypeResolution::Known(ProfileValueKind::Int))
                if !matches!(prev_val, ValueExpr::Literal(LiteralValue::Int(_))) =>
            {
                ValueExpr::Literal(LiteralValue::Int("0".into()))
            }
            Some(TypeResolution::Known(ProfileValueKind::Float))
                if !matches!(prev_val, ValueExpr::Literal(LiteralValue::Float(_))) =>
            {
                ValueExpr::Literal(LiteralValue::Float("1.0".into()))
            }
            Some(TypeResolution::Known(ProfileValueKind::String))
                if !matches!(prev_val, ValueExpr::Literal(LiteralValue::String(_))) =>
            {
                ValueExpr::string("")
            }
            _ => prev_val,
        };
        build_ui_invoke_action(
            Operation::Profile(ProfileCommand::Write {
                key: ValueExpr::string(&ev.value),
                value: adapted_val,
                ty: prev_ty,
            }),
            coerce,
        )
    };
    apply_rendered_callback(&mut project, &mut state, Some(&next_action));
}

pub(super) fn on_audio_mode_selected(
    ev: On<SegmentSelected>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let first_sfx = project
        .assets
        .engine_catalog
        .sfx
        .first()
        .map(|s| s.id.clone())
        .unwrap_or_else(|| "click".to_string());
    let first_bgm = project
        .assets
        .engine_catalog
        .music
        .first()
        .map(|m| m.id.clone())
        .unwrap_or_else(|| "theme".to_string());
    let act = match ev.selected_id.as_str() {
        "sfx" => build_ui_catalog_invoke("sfx", vec![ValueExpr::string(&first_sfx)], false),
        "play_bgm" => {
            build_ui_catalog_invoke("audio.playBgm", vec![ValueExpr::string(&first_bgm)], false)
        }
        "stop_bgm" => build_ui_catalog_invoke("audio.stopBgm", Vec::new(), false),
        "play_voice" => build_ui_catalog_invoke(
            "audio.playVoice",
            vec![ValueExpr::Variable("dialogue.voice".into())],
            false,
        ),
        _ => return,
    };
    apply_rendered_callback(&mut project, &mut state, Some(&act));
}

pub(super) fn on_flow_mode_selected(
    ev: On<SegmentSelected>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let active_ui_path = state
        .active_doc
        .clone()
        .unwrap_or_else(|| "ui/screen.hks".to_string());
    let first_story = project
        .documents
        .keys()
        .find(|p| !project.is_ui_script(p))
        .map(|p| EditorProject::format_relative_script_target(&active_ui_path, p))
        .unwrap_or_else(|| "@root.startup".to_string());
    let act = match ev.selected_id.as_str() {
        "goto" => build_ui_invoke_action(
            Operation::Story(StoryCommand::Goto {
                target: ValueExpr::ModuleRef(first_story),
                options: None,
            }),
            false,
        ),
        "auto" => build_ui_catalog_invoke(
            "preferences.setAutoDialogue",
            vec![ValueExpr::RawExpr("!dialogue.autoEnabled".into())],
            false,
        ),
        "skip" => build_ui_catalog_invoke(
            "preferences.setFastForward",
            vec![ValueExpr::RawExpr("!dialogue.fastForwardEnabled".into())],
            false,
        ),
        "hide_ui" => build_ui_catalog_invoke("story.hideInterface", Vec::new(), false),
        "exit" => build_ui_invoke_action(Operation::System(SystemCommand::Exit), false),
        _ => return,
    };
    apply_rendered_callback(&mut project, &mut state, Some(&act));
}

pub(super) fn on_project_fn_quick_pick(
    ev: On<QuickPickActivated>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let active_ui_path = state
        .active_doc
        .clone()
        .unwrap_or_else(|| "ui/screen.hks".to_string());
    let next_act = {
        let index = state.effective_index(&project);
        let funcs = callable_project_functions(index, &active_ui_path);
        funcs
            .into_iter()
            .find(|(callee, _)| callee == &ev.value)
            .map(|(callee, sig)| build_project_fn_action(&callee, sig, None, false))
    };
    if let Some(act) = next_act {
        apply_rendered_callback(&mut project, &mut state, Some(&act));
    }
}

pub(super) fn on_project_fn_bool_param_selected(
    ev: On<SegmentSelected>,
    q_param: Query<&UiCallbackParamInput>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let Ok(param_idx) = q_param.get(ev.entity).map(|p| p.0) else {
        return;
    };
    let active_ui_path = state
        .active_doc
        .clone()
        .unwrap_or_else(|| "ui/screen.hks".to_string());
    let cur_raw = state
        .selected_widget
        .and_then(|id| state.model.node(id))
        .and_then(|n| n.on_click_raw.as_deref())
        .unwrap_or("");
    let parsed = parse_ui_action(cur_raw, &active_ui_path, state.effective_index(&project));
    if let UiCallbackAction::Invoke {
        operation: Operation::ProjectFn(mut pfn),
        coerce_unit,
        ..
    } = parsed
    {
        while pfn.args.len() <= param_idx {
            let fallback = pfn
                .params
                .get(pfn.args.len())
                .map(default_value_for_param)
                .unwrap_or(ValueExpr::Literal(LiteralValue::Bool(false)));
            pfn.args.push(CallArg::positional(fallback));
        }
        pfn.args[param_idx].value =
            ValueExpr::Literal(LiteralValue::Bool(ev.selected_id == "true"));
        let act = build_ui_invoke_action(Operation::ProjectFn(pfn), coerce_unit);
        apply_rendered_callback(&mut project, &mut state, Some(&act));
    }
}

pub(super) fn on_project_fn_param_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    mut q_inputs: Query<(&UiCallbackParamInput, &EditableText, &mut FieldSync)>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let target = change.event_target();
    let Ok((param_input, editable, mut sync)) = q_inputs.get_mut(target) else {
        return;
    };
    let Some(val_owned) = should_emit_text_edit(target, editable, &mut sync, &focus) else {
        return;
    };
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(node) = state.model.node(sel_id).cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let next_rendered = {
        let index = state.effective_index(&project);
        let parsed = parse_ui_action(node.on_click_raw.as_deref().unwrap_or(""), &path, index);
        let UiCallbackAction::Invoke {
            operation: Operation::ProjectFn(mut pfn),
            coerce_unit,
            ..
        } = parsed
        else {
            return;
        };
        let idx = param_input.0;
        while pfn.args.len() <= idx {
            let fallback = pfn
                .params
                .get(pfn.args.len())
                .map(default_value_for_param)
                .unwrap_or_else(|| ValueExpr::string(""));
            pfn.args.push(CallArg::positional(fallback));
        }
        let param_ty = pfn
            .params
            .get(idx)
            .map(|p| p.ty.as_str())
            .unwrap_or("Any");
        pfn.args[idx].value = parse_param_input_value(&val_owned, param_ty, &path, index);
        let act = build_ui_invoke_action(Operation::ProjectFn(pfn), coerce_unit);
        render_ui_callback_action(&act)
    };
    let updated = update_widget_on_click(&source, &node, &next_rendered);
    apply_live_field_callback_edit(&mut project, &mut state, &path, &source, updated);
}

pub(super) fn on_ui_field_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    mut q_fields: Query<(&UiFieldInput, &EditableText, &mut FieldSync)>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let target = change.event_target();
    let Ok((field, editable, mut sync)) = q_fields.get_mut(target) else {
        return;
    };
    let Some(val_owned) = should_emit_text_edit(target, editable, &mut sync, &focus) else {
        return;
    };
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(node) = state.model.node(sel_id).cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };

    let val = val_owned.trim();
    let cur_on_click = node.on_click_raw.as_deref().unwrap_or("");

    let updated = match field.0 {
        UiFieldKind::Content => update_widget_content(&source, &node, val),
        UiFieldKind::OnClick => update_widget_on_click(&source, &node, val),
        UiFieldKind::OnClickSaveSlot => {
            let index = state.effective_index(&project);
            let slot_val = slot_value_from_input(val, &path, index);
            let parsed = parse_ui_action(cur_on_click, &path, index);
            let (next_cmd, coerce) = match parsed {
                UiCallbackAction::Invoke {
                    operation: Operation::SaveSlot(cmd),
                    coerce_unit,
                    ..
                } => (
                    match cmd {
                        SaveSlotCommand::Load { .. } => SaveSlotCommand::Load { slot: slot_val },
                        SaveSlotCommand::Delete { .. } => {
                            SaveSlotCommand::Delete { slot: slot_val }
                        }
                        SaveSlotCommand::SaveTitled { title, .. } => SaveSlotCommand::SaveTitled {
                            slot: slot_val,
                            title,
                        },
                        SaveSlotCommand::SetComment { comment, .. } => {
                            SaveSlotCommand::SetComment {
                                slot: slot_val,
                                comment,
                            }
                        }
                        _ => SaveSlotCommand::Save { slot: slot_val },
                    },
                    coerce_unit,
                ),
                _ => (SaveSlotCommand::Save { slot: slot_val }, false),
            };
            let act = build_ui_invoke_action(Operation::SaveSlot(next_cmd), coerce);
            update_widget_on_click(&source, &node, &render_ui_callback_action(&act))
        }
        UiFieldKind::OnClickSaveTitle => {
            let index = state.effective_index(&project);
            let parsed = parse_ui_action(cur_on_click, &path, index);
            let (slot, coerce) = match parsed {
                UiCallbackAction::Invoke {
                    operation: Operation::SaveSlot(SaveSlotCommand::SaveTitled { slot, .. }),
                    coerce_unit,
                    ..
                } => (slot, coerce_unit),
                _ => (ValueExpr::string("slot_1"), false),
            };
            let act = build_ui_invoke_action(
                Operation::SaveSlot(SaveSlotCommand::SaveTitled {
                    slot,
                    title: ValueExpr::string(&val_owned),
                }),
                coerce,
            );
            update_widget_on_click(&source, &node, &render_ui_callback_action(&act))
        }
        UiFieldKind::OnClickProfileKey => {
            let index = state.effective_index(&project);
            let parsed = parse_ui_action(cur_on_click, &path, index);
            let (value, ty, coerce) = match parsed {
                UiCallbackAction::Invoke {
                    operation: Operation::Profile(ProfileCommand::Write { value, ty, .. }),
                    coerce_unit,
                    ..
                } => (value, ty, coerce_unit),
                _ => (
                    ValueExpr::Literal(LiteralValue::Bool(true)),
                    TypeSelection::Inferred,
                    false,
                ),
            };
            let act = build_ui_invoke_action(
                Operation::Profile(ProfileCommand::Write {
                    key: ValueExpr::string(val),
                    value,
                    ty,
                }),
                coerce,
            );
            update_widget_on_click(&source, &node, &render_ui_callback_action(&act))
        }
        UiFieldKind::OnClickProfileVal => {
            let index = state.effective_index(&project);
            let parsed = parse_ui_action(cur_on_click, &path, index);
            let (key, prev_val, ty, coerce) = match parsed {
                UiCallbackAction::Invoke {
                    operation: Operation::Profile(ProfileCommand::Write { key, value, ty }),
                    coerce_unit,
                    ..
                } => (key, value, ty, coerce_unit),
                _ => (
                    ValueExpr::string("prefs/option"),
                    ValueExpr::string(""),
                    TypeSelection::Inferred,
                    false,
                ),
            };
            let mode = UiProfileValueMode::from_value_and_ty(&prev_val, &ty);
            let next_val = match mode {
                UiProfileValueMode::Int => {
                    let Ok(_) = val.parse::<i64>() else { return };
                    ValueExpr::Literal(LiteralValue::Int(val.to_string()))
                }
                UiProfileValueMode::Float => {
                    let Ok(_) = val.parse::<f64>() else { return };
                    let formatted = if val.contains('.') {
                        val.to_string()
                    } else {
                        format!("{val}.0")
                    };
                    ValueExpr::Literal(LiteralValue::Float(formatted))
                }
                UiProfileValueMode::String => ValueExpr::string(&val_owned),
                UiProfileValueMode::Bool => {
                    ValueExpr::Literal(LiteralValue::Bool(val == "true"))
                }
                UiProfileValueMode::Expr => {
                    if val.is_empty() {
                        return;
                    }
                    parse_ui_value_expr(val, &path, index)
                }
            };
            let act = build_ui_invoke_action(
                Operation::Profile(ProfileCommand::Write {
                    key,
                    value: next_val,
                    ty,
                }),
                coerce,
            );
            update_widget_on_click(&source, &node, &render_ui_callback_action(&act))
        }
        UiFieldKind::OnClickOpenProps => {
            let index = state.effective_index(&project);
            let parsed = parse_ui_action(cur_on_click, &path, index);
            let props = if val.trim().is_empty() {
                ValueExpr::unit()
            } else {
                parse_ui_value_expr(val, &path, index)
            };
            let act = match parsed {
                UiCallbackAction::Invoke {
                    operation: Operation::Ui(UiCommand::Open { target, .. }),
                    coerce_unit,
                    ..
                } => build_ui_invoke_action(
                    Operation::Ui(UiCommand::Open { target, props }),
                    coerce_unit,
                ),
                UiCallbackAction::Invoke {
                    operation: Operation::Ui(UiCommand::OpenRole { role, .. }),
                    coerce_unit,
                    ..
                } => build_ui_invoke_action(
                    Operation::Ui(UiCommand::OpenRole { role, props }),
                    coerce_unit,
                ),
                _ => match default_open_ui_action(&project, index, &path) {
                    UiCallbackAction::Invoke {
                        operation: Operation::Ui(UiCommand::Open { target, .. }),
                        coerce_unit,
                        ..
                    } => build_ui_invoke_action(
                        Operation::Ui(UiCommand::Open { target, props }),
                        coerce_unit,
                    ),
                    UiCallbackAction::Invoke {
                        operation: Operation::Ui(UiCommand::OpenRole { role, .. }),
                        coerce_unit,
                        ..
                    } => build_ui_invoke_action(
                        Operation::Ui(UiCommand::OpenRole { role, props }),
                        coerce_unit,
                    ),
                    other => other,
                },
            };
            update_widget_on_click(&source, &node, &render_ui_callback_action(&act))
        }
        UiFieldKind::OnClickCloseVal => {
            let index = state.effective_index(&project);
            let result = if val.is_empty() {
                None
            } else if matches!(val, "true" | "false")
                || val.starts_with('.')
                || (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
                || val.parse::<i64>().is_ok()
                || val.parse::<f64>().is_ok()
            {
                Some(parse_ui_value_expr(val, &path, index))
            } else if state
                .model
                .outline
                .state_vars
                .iter()
                .any(|sv| sv.name == val)
            {
                Some(ValueExpr::Variable(val.to_string()))
            } else {
                Some(ValueExpr::string(val))
            };
            let act = UiCallbackAction::CloseModal { result };
            let modal_param = state
                .model
                .outline
                .active_entry()
                .and_then(|e| e.modal_context_param_name());
            update_widget_on_click(
                &source,
                &node,
                &render_ui_callback_action_for_modal(&act, modal_param),
            )
        }
        UiFieldKind::OnClickSfxTrack => {
            let index = state.effective_index(&project);
            let coerce = matches!(
                parse_ui_action(cur_on_click, &path, index),
                UiCallbackAction::Invoke {
                    coerce_unit: true,
                    ..
                }
            );
            let clean = val.trim_matches('"');
            if clean.is_empty() {
                return;
            }
            let act = build_ui_catalog_invoke("sfx", vec![ValueExpr::string(clean)], coerce);
            update_widget_on_click(&source, &node, &render_ui_callback_action(&act))
        }
        UiFieldKind::OnClickBgmTrack => {
            let index = state.effective_index(&project);
            let coerce = matches!(
                parse_ui_action(cur_on_click, &path, index),
                UiCallbackAction::Invoke {
                    coerce_unit: true,
                    ..
                }
            );
            let clean = val.trim_matches('"');
            if clean.is_empty() {
                return;
            }
            let act =
                build_ui_catalog_invoke("audio.playBgm", vec![ValueExpr::string(clean)], coerce);
            update_widget_on_click(&source, &node, &render_ui_callback_action(&act))
        }
        UiFieldKind::OnClickStateVar => {
            if val.is_empty() {
                return;
            }
            let index = state.effective_index(&project);
            let cur_rhs = match parse_ui_action(cur_on_click, &path, index) {
                UiCallbackAction::Assign(assign) => assign.value,
                _ => ValueExpr::string(""),
            };
            let act = UiCallbackAction::Assign(AssignmentCommand {
                target: val.to_string(),
                value: cur_rhs,
                spans: None,
            });
            update_widget_on_click(&source, &node, &render_ui_callback_action(&act))
        }
        UiFieldKind::OnClickStateVal => {
            let index = state.effective_index(&project);
            let cur_var = match parse_ui_action(cur_on_click, &path, index) {
                UiCallbackAction::Assign(assign) => assign.target,
                _ => state
                    .model
                    .outline
                    .state_vars
                    .first()
                    .map(|sv| sv.name.clone())
                    .unwrap_or_else(|| "selected".to_string()),
            };
            let rhs = if val.is_empty() {
                ValueExpr::string("")
            } else {
                parse_ui_value_expr(val, &path, index)
            };
            let act = UiCallbackAction::Assign(AssignmentCommand {
                target: cur_var,
                value: rhs,
                spans: None,
            });
            update_widget_on_click(&source, &node, &render_ui_callback_action(&act))
        }
    };

    apply_live_field_callback_edit(&mut project, &mut state, &path, &source, updated);
}

pub(crate) fn default_props_for_modal_type(props_ty: Option<&str>) -> ValueExpr {
    match props_ty.map(str::trim) {
        None | Some("Unit" | "()") => ValueExpr::unit(),
        Some("String") => ValueExpr::string(""),
        Some("Bool") => ValueExpr::Literal(LiteralValue::Bool(false)),
        Some("Int") => ValueExpr::Literal(LiteralValue::Int("0".into())),
        Some("Float") => ValueExpr::Literal(LiteralValue::Float("0.0".into())),
        Some(raw) if raw.starts_with(".{") => {
            if let Some(fields) = crate::model::ui_document::parse_modal_record_props_fields(raw) {
                let rendered: Vec<String> = fields
                    .iter()
                    .map(|(k, ty)| {
                        let v = default_props_for_modal_type(Some(ty)).to_hks();
                        format!("{k}: {v}")
                    })
                    .collect();
                ValueExpr::RawExpr(format!(".{{ {} }}", rendered.join(", ")))
            } else {
                ValueExpr::RawExpr(".{}".into())
            }
        }
        _ => ValueExpr::unit(),
    }
}

pub(crate) fn default_open_ui_action(
    _project: &EditorProject,
    index: &AuthoringIndex,
    active_ui_path: &str,
) -> UiCallbackAction {
    // Prefer a modal screen with `Unit` props from another file, else any modal screen, else
    // `ui.openRole(roles.settings, ())`. NEVER emit 1-arg `ui.open` or obsolete `.settings` roles.
    let candidate = index
        .ui_screens
        .values()
        .find(|s| s.path != active_ui_path && s.modal_props_is_unit())
        .or_else(|| {
            index
                .ui_screens
                .values()
                .find(|s| s.path != active_ui_path && s.is_modal())
        });
    if let Some(screen) = candidate {
        let mod_ref = EditorProject::format_relative_script_target(active_ui_path, &screen.path);
        if !mod_ref.is_empty() {
            return build_ui_invoke_action(
                Operation::Ui(UiCommand::Open {
                    target: ValueExpr::ModuleRef(format!("{mod_ref}.{}", screen.name)),
                    props: default_props_for_modal_type(screen.modal_props_type.as_deref()),
                }),
                false,
            );
        }
    }
    build_ui_invoke_action(
        Operation::Ui(UiCommand::OpenRole {
            role: ValueExpr::RawExpr("roles.settings".into()),
            props: ValueExpr::unit(),
        }),
        false,
    )
}

pub(crate) fn default_close_modal_action(
    active_entry: Option<&crate::model::ui_document::UiEntryPointDecl>,
) -> Option<UiCallbackAction> {
    let entry = active_entry?;
    let ret = entry.close_return_type.as_deref()?.trim();
    let result = match ret {
        "Unit" | "()" | "" => None,
        "Bool" => Some(ValueExpr::Literal(LiteralValue::Bool(true))),
        "String" => Some(ValueExpr::string("")),
        "Int" => Some(ValueExpr::Literal(LiteralValue::Int("0".into()))),
        "Float" => Some(ValueExpr::Literal(LiteralValue::Float("0.0".into()))),
        _ => None,
    };
    Some(UiCallbackAction::CloseModal { result })
}

// ---------------------------------------------------------------------------
// Semantic UI Button Callback Inspector Card (`ScriptDomain::Ui`)
// ---------------------------------------------------------------------------

pub(super) fn spawn_button_action_section(
    commands: &mut Commands,
    insp_ent: Entity,
    project: &EditorProject,
    state: &UiEditorState,
    node: &crate::model::ui_document::UiWidgetNode,
) {
    let oc_val = node.on_click_raw.clone().unwrap_or_default();

    let active_ui_path = state.active_doc.as_deref().unwrap_or("ui/screen.hks");
    let index = state.effective_index(project);
    let parsed_action = parse_ui_action(&oc_val, active_ui_path, index);
    let family = UiActionFamily::classify(&parsed_action);
    let show_raw_code = state.on_click_code_mode || family == UiActionFamily::Custom;

    let oc_card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(6),
                padding: UiRect::all(px(6)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                }
                Children [
                    Text("On Click Action")
                    TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.5) }
                    TextColor({colors::TEXT_PRIMARY})
                    --
                    Node {
                        padding: UiRect::axes(px(5), px(1)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({if show_raw_code { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                    BorderColor::all(if show_raw_code { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    ToggleOnClickCodeModeBtn
                    Tooltip("Toggle semantic action form / raw HKS callback")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_toggle_on_click_code_mode)
                    Children [
                        Text("Code")
                        TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                        TextColor({if show_raw_code { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                ]
            ]
        })
        .id();

    let project_fns = callable_project_functions(index, active_ui_path);
    let selected_family = if state.on_click_code_mode {
        "custom".to_string()
    } else {
        family.id().to_string()
    };
    let mut family_options = vec![
        SegmentOption {
            id: "none".into(),
            label: "None".into(),
            ..default()
        },
        SegmentOption {
            id: "storage".into(),
            label: "Save / Load".into(),
            ..default()
        },
        SegmentOption {
            id: "profile".into(),
            label: "Profile".into(),
            ..default()
        },
        SegmentOption {
            id: "open_ui".into(),
            label: "Open UI".into(),
            ..default()
        },
        SegmentOption {
            id: "close".into(),
            label: "Close".into(),
            ..default()
        },
        SegmentOption {
            id: "audio".into(),
            label: "SFX / Audio".into(),
            ..default()
        },
        SegmentOption {
            id: "state".into(),
            label: "State Var".into(),
            ..default()
        },
        SegmentOption {
            id: "flow".into(),
            label: "Story / Flow".into(),
            ..default()
        },
    ];
    if !project_fns.is_empty() || family == UiActionFamily::ProjectFn {
        family_options.push(SegmentOption {
            id: "project_fn".into(),
            label: "Project Fn".into(),
            ..default()
        });
    }
    family_options.push(SegmentOption {
        id: "custom".into(),
        label: "Custom".into(),
        ..default()
    });

    let family_host = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            ..default()
        })
        .id();
    commands.entity(oc_card).add_child(family_host);
    commands.queue(move |world: &mut World| {
        if world.get_entity(family_host).is_ok() {
            let group =
                spawn_segmented_chips(world, family_host, &selected_family, &family_options);
            world.entity_mut(group).observe(on_action_family_selected);
        }
    });

    if !show_raw_code {
        match &parsed_action {
            UiCallbackAction::None => {}
            UiCallbackAction::Invoke {
                operation: Operation::SaveSlot(cmd),
                coerce_unit,
                ..
            } => {
                spawn_storage_action_controls(commands, oc_card, index, cmd, *coerce_unit);
            }
            UiCallbackAction::Invoke {
                operation: Operation::Profile(ProfileCommand::Write { key, value, ty }),
                ..
            } => {
                spawn_profile_write_controls(commands, oc_card, index, key, value, ty);
            }
            UiCallbackAction::Invoke {
                operation:
                    Operation::Ui(cmd @ (UiCommand::Open { .. } | UiCommand::OpenRole { .. })),
                coerce_unit,
                ..
            } => {
                spawn_open_ui_controls(
                    commands,
                    oc_card,
                    index,
                    active_ui_path,
                    cmd,
                    *coerce_unit,
                );
            }
            UiCallbackAction::CloseModal { result } => {
                spawn_close_modal_controls(
                    commands,
                    oc_card,
                    result.as_ref(),
                    state.model.outline.active_entry(),
                );
            }
            UiCallbackAction::Assign(assign) => {
                spawn_state_assign_controls(commands, oc_card, state, index, active_ui_path, assign);
            }
            UiCallbackAction::Invoke {
                operation: Operation::ProjectFn(pfn),
                ..
            } => {
                spawn_project_fn_controls(commands, oc_card, &project_fns, pfn);
            }
            UiCallbackAction::Invoke {
                operation,
                coerce_unit,
                ..
            } if family == UiActionFamily::Audio => {
                spawn_audio_action_controls(
                    commands,
                    oc_card,
                    project,
                    operation,
                    *coerce_unit,
                );
            }
            UiCallbackAction::Invoke {
                operation,
                coerce_unit,
                ..
            } if family == UiActionFamily::Flow => {
                spawn_flow_action_controls(
                    commands,
                    oc_card,
                    project,
                    active_ui_path,
                    operation,
                    *coerce_unit,
                );
            }
            _ => {}
        }
    } else {
        if let UiCallbackAction::Invoke {
            operation: Operation::Dynamic(dyn_call),
            ..
        } = &parsed_action
        {
            let diag_host = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    ..default()
                })
                .id();
            commands.entity(oc_card).add_child(diag_host);
            let msg = dyn_call.diagnostic.clone();
            commands.queue(move |world: &mut World| {
                if world.get_entity(diag_host).is_ok() {
                    spawn_inline_notice(
                        world,
                        diag_host,
                        InlineNoticeSpec {
                            severity: NoticeSeverity::Warning,
                            title: None,
                            message: msg,
                        },
                    );
                }
            });
        }
        let oc_row = spawn_single_field_row(
            commands,
            "Callback Expression (HKS)",
            UiFieldKind::OnClick,
            oc_val,
        );
        commands.entity(oc_card).add_child(oc_row);
    }

    commands.entity(insp_ent).add_child(oc_card);
}

fn spawn_quick_expr_group(commands: &mut Commands, parent: Entity, items: Vec<QuickPickItem>) {
    if items.is_empty() {
        return;
    }
    let host = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            ..default()
        })
        .id();
    commands.entity(parent).add_child(host);
    commands.queue(move |world: &mut World| {
        if world.get_entity(host).is_ok() {
            let group = spawn_quick_pick_chips(world, host, &items);
            world
                .entity_mut(group)
                .observe(on_quick_on_click_expr_activated);
        }
    });
}

fn spawn_storage_action_controls(
    commands: &mut Commands,
    oc_card: Entity,
    index: &AuthoringIndex,
    cmd: &SaveSlotCommand,
    coerce_unit: bool,
) {
    let (selected_mode, slot_expr, title_opt) = match cmd {
        SaveSlotCommand::Save { slot } => ("save", slot, None),
        SaveSlotCommand::SaveTitled { slot, title } => ("save_titled", slot, Some(title)),
        SaveSlotCommand::Load { slot } => ("load", slot, None),
        SaveSlotCommand::Delete { slot } => ("delete", slot, None),
        SaveSlotCommand::SetComment { slot, .. } => ("save", slot, None),
        SaveSlotCommand::Copy { from, .. } | SaveSlotCommand::Move { from, .. } => {
            ("save", from, None)
        }
        SaveSlotCommand::Suspend(_) => return,
    };

    let mode_host = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            ..default()
        })
        .id();
    commands.entity(oc_card).add_child(mode_host);
    let mode_selected = selected_mode.to_string();
    let mode_options = vec![
        SegmentOption {
            id: "save".into(),
            label: "Save Slot".into(),
            ..default()
        },
        SegmentOption {
            id: "save_titled".into(),
            label: "Save Titled".into(),
            ..default()
        },
        SegmentOption {
            id: "load".into(),
            label: "Load Slot".into(),
            ..default()
        },
        SegmentOption {
            id: "delete".into(),
            label: "Delete Slot".into(),
            ..default()
        },
    ];
    commands.queue(move |world: &mut World| {
        if world.get_entity(mode_host).is_ok() {
            let group = spawn_segmented_chips(world, mode_host, &mode_selected, &mode_options);
            world.entity_mut(group).observe(on_storage_mode_selected);
        }
    });

    let slot_row = spawn_validated_field_row(
        commands,
        "Save Slot Key",
        UiFieldKind::OnClickSaveSlot,
        value_display_or_hks(slot_expr),
        slot_validation(slot_expr),
    );
    commands.entity(oc_card).add_child(slot_row);

    if let Some(title_expr) = title_opt {
        let title_row = spawn_single_field_row(
            commands,
            "Checkpoint Title",
            UiFieldKind::OnClickSaveTitle,
            value_display_or_hks(title_expr),
        );
        commands.entity(oc_card).add_child(title_row);
    }

    let mut slot_names: Vec<(String, bool)> = index
        .save_slots
        .values()
        .filter(|s| s.is_valid_key)
        .map(|s| (s.key.clone(), true))
        .collect();
    for preset in ["slot_1", "slot_2", "slot_3", "quick", "continue", "auto"] {
        if !slot_names.iter().any(|(k, _)| k == preset) {
            slot_names.push((preset.to_string(), false));
        }
    }
    let items: Vec<QuickPickItem> = slot_names
        .into_iter()
        .take(10)
        .map(|(slot_name, discovered)| {
            let next_cmd = match cmd {
                SaveSlotCommand::SaveTitled { title, .. } => SaveSlotCommand::SaveTitled {
                    slot: ValueExpr::string(&slot_name),
                    title: title.clone(),
                },
                SaveSlotCommand::Load { .. } => SaveSlotCommand::Load {
                    slot: ValueExpr::string(&slot_name),
                },
                SaveSlotCommand::Delete { .. } => SaveSlotCommand::Delete {
                    slot: ValueExpr::string(&slot_name),
                },
                _ => SaveSlotCommand::Save {
                    slot: ValueExpr::string(&slot_name),
                },
            };
            let act = build_ui_invoke_action(Operation::SaveSlot(next_cmd), coerce_unit);
            QuickPickItem {
                value: render_ui_callback_action(&act),
                label: slot_name,
                badge: discovered.then(|| "project".into()),
            }
        })
        .collect();
    spawn_quick_expr_group(commands, oc_card, items);
}

fn spawn_profile_write_controls(
    commands: &mut Commands,
    oc_card: Entity,
    index: &AuthoringIndex,
    key: &ValueExpr,
    value: &ValueExpr,
    ty: &TypeSelection,
) {
    let key_row = spawn_validated_field_row(
        commands,
        "Persistent Profile Key",
        UiFieldKind::OnClickProfileKey,
        value_display_or_hks(key),
        profile_key_validation(key),
    );
    commands.entity(oc_card).add_child(key_row);

    if !index.profile_keys.is_empty() {
        let key_host = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                ..default()
            })
            .id();
        commands.entity(oc_card).add_child(key_host);
        let key_items: Vec<QuickPickItem> = index
            .profile_keys
            .values()
            .take(12)
            .map(|facts| {
                let badge = match &facts.inferred_type {
                    TypeResolution::Known(kind) => Some(profile_kind_hks(kind)),
                    TypeResolution::Ambiguous(_) => Some("?".into()),
                    TypeResolution::Unknown => None,
                };
                QuickPickItem {
                    value: facts.key.clone(),
                    label: facts.key.clone(),
                    badge,
                }
            })
            .collect();
        commands.queue(move |world: &mut World| {
            if world.get_entity(key_host).is_ok() {
                let group = spawn_quick_pick_chips(world, key_host, &key_items);
                world.entity_mut(group).observe(on_profile_key_quick_pick);
            }
        });
    }

    let mode = UiProfileValueMode::from_value_and_ty(value, ty);
    let type_host = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            ..default()
        })
        .id();
    commands.entity(oc_card).add_child(type_host);
    let selected_type = mode.id().to_string();
    let type_options = vec![
        SegmentOption {
            id: "Bool".into(),
            label: "Bool".into(),
            ..default()
        },
        SegmentOption {
            id: "Int".into(),
            label: "Int".into(),
            ..default()
        },
        SegmentOption {
            id: "Float".into(),
            label: "Float".into(),
            ..default()
        },
        SegmentOption {
            id: "String".into(),
            label: "String".into(),
            ..default()
        },
        SegmentOption {
            id: "Expr".into(),
            label: "Expr".into(),
            ..default()
        },
    ];
    commands.queue(move |world: &mut World| {
        if world.get_entity(type_host).is_ok() {
            let group = spawn_segmented_chips(world, type_host, &selected_type, &type_options);
            world
                .entity_mut(group)
                .observe(on_profile_value_type_selected);
        }
    });

    match mode {
        UiProfileValueMode::Bool => {
            let is_true = matches!(value, ValueExpr::Literal(LiteralValue::Bool(true)));
            let bool_host = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    ..default()
                })
                .id();
            commands.entity(oc_card).add_child(bool_host);
            let selected_bool = if is_true { "true" } else { "false" }.to_string();
            let bool_options = vec![
                SegmentOption {
                    id: "false".into(),
                    label: "False".into(),
                    ..default()
                },
                SegmentOption {
                    id: "true".into(),
                    label: "True".into(),
                    ..default()
                },
            ];
            commands.queue(move |world: &mut World| {
                if world.get_entity(bool_host).is_ok() {
                    let group =
                        spawn_segmented_chips(world, bool_host, &selected_bool, &bool_options);
                    world.entity_mut(group).observe(on_profile_bool_selected);
                }
            });
        }
        UiProfileValueMode::String => {
            let row = spawn_single_field_row(
                commands,
                "String Value",
                UiFieldKind::OnClickProfileVal,
                value_display_or_hks(value),
            );
            commands.entity(oc_card).add_child(row);
        }
        UiProfileValueMode::Int | UiProfileValueMode::Float => {
            let lbl = if mode == UiProfileValueMode::Int {
                "Integer Value"
            } else {
                "Float Value"
            };
            let row = spawn_single_field_row(
                commands,
                lbl,
                UiFieldKind::OnClickProfileVal,
                value.to_hks(),
            );
            commands.entity(oc_card).add_child(row);
        }
        UiProfileValueMode::Expr => {
            let row = spawn_single_field_row(
                commands,
                "Value Expression",
                UiFieldKind::OnClickProfileVal,
                value.to_hks(),
            );
            commands.entity(oc_card).add_child(row);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_open_ui_quick_picks(
    index: &AuthoringIndex,
    active_ui_path: &str,
    current_props: &ValueExpr,
    coerce_unit: bool,
) -> Vec<QuickPickItem> {
    let mut items: Vec<QuickPickItem> = Vec::new();
    for screen in index.ui_screens.values().filter(|s| s.is_modal()) {
        let mod_ref = EditorProject::format_relative_script_target(active_ui_path, &screen.path);
        if mod_ref.is_empty() {
            continue;
        }
        let selector = format!("{mod_ref}.{}", screen.name);
        let props = if screen.modal_props_is_unit() {
            ValueExpr::unit()
        } else if !current_props.is_unit() {
            current_props.clone()
        } else {
            default_props_for_modal_type(screen.modal_props_type.as_deref())
        };
        let act = build_ui_invoke_action(
            Operation::Ui(UiCommand::Open {
                target: ValueExpr::ModuleRef(selector.clone()),
                props,
            }),
            coerce_unit,
        );
        let badge = screen.roles.first().map(|r| format!("roles.{r}"));
        items.push(QuickPickItem {
            value: render_ui_callback_action(&act),
            label: selector,
            badge,
        });
    }
    for role in ["settings", "save", "load", "history", "menu"] {
        let role_expr = format!("roles.{role}");
        let act = build_ui_invoke_action(
            Operation::Ui(UiCommand::OpenRole {
                role: ValueExpr::RawExpr(role_expr.clone()),
                props: ValueExpr::unit(),
            }),
            coerce_unit,
        );
        items.push(QuickPickItem {
            value: render_ui_callback_action(&act),
            label: role_expr,
            badge: Some("role".into()),
        });
    }
    items
}

fn spawn_open_ui_controls(
    commands: &mut Commands,
    oc_card: Entity,
    index: &AuthoringIndex,
    active_ui_path: &str,
    cmd: &UiCommand,
    coerce_unit: bool,
) {
    let (target_label, props) = match cmd {
        UiCommand::Open { target, props } => (target.to_hks(), props),
        UiCommand::OpenRole { role, props } => (role.to_hks(), props),
        UiCommand::SetRole { screen, .. } => (screen.to_hks(), &ValueExpr::unit()),
    };
    let items = build_open_ui_quick_picks(index, active_ui_path, props, coerce_unit);
    spawn_quick_expr_group(commands, oc_card, items);

    let props_seed = props.to_hks();
    let props_lbl = format!("Props for {target_label}");
    let props_row = spawn_single_field_row(
        commands,
        &props_lbl,
        UiFieldKind::OnClickOpenProps,
        props_seed,
    );
    commands.entity(oc_card).add_child(props_row);
}

pub(crate) fn build_close_modal_quick_picks(
    active_entry: Option<&crate::model::ui_document::UiEntryPointDecl>,
) -> Vec<QuickPickItem> {
    let Some(entry) = active_entry else {
        return Vec::new();
    };
    let Some(ret_raw) = entry.close_return_type.as_deref().map(str::trim) else {
        return Vec::new();
    };
    let mp = entry
        .modal_context_param_name()
        .filter(|s| !s.is_empty())
        .unwrap_or("modal");

    let pairs: Vec<(String, String)> = match ret_raw {
        "Unit" | "()" => vec![(format!("{mp}.close(())"), format!("{mp}.close(())"))],
        "Bool" => vec![
            ("true".into(), format!("{mp}.close(true)")),
            ("false".into(), format!("{mp}.close(false)")),
        ],
        "String" => vec![
            ("\"newGame\"".into(), format!("{mp}.close(\"newGame\")")),
            ("\"continue\"".into(), format!("{mp}.close(\"continue\")")),
            ("\"load\"".into(), format!("{mp}.close(\"load\")")),
            ("\"settings\"".into(), format!("{mp}.close(\"settings\")")),
            ("\"extra\"".into(), format!("{mp}.close(\"extra\")")),
        ],
        "Int" => vec![
            ("0".into(), format!("{mp}.close(0)")),
            ("1".into(), format!("{mp}.close(1)")),
        ],
        // Non-Unit custom return type: NEVER suggest invalid Unit `{mp}.close(())`!
        _ => Vec::new(),
    };
    pairs
        .into_iter()
        .map(|(lbl, expr)| QuickPickItem {
            value: expr,
            label: lbl,
            badge: None,
        })
        .collect()
}

fn spawn_close_modal_controls(
    commands: &mut Commands,
    oc_card: Entity,
    result: Option<&ValueExpr>,
    active_entry: Option<&crate::model::ui_document::UiEntryPointDecl>,
) {
    let seed = result.map_or(String::new(), ValueExpr::to_hks);
    let val_row = spawn_single_field_row(
        commands,
        "Close Return Payload",
        UiFieldKind::OnClickCloseVal,
        seed,
    );
    commands.entity(oc_card).add_child(val_row);

    let items = build_close_modal_quick_picks(active_entry);
    if !items.is_empty() {
        spawn_quick_expr_group(commands, oc_card, items);
    }
}

fn spawn_audio_action_controls(
    commands: &mut Commands,
    oc_card: Entity,
    project: &EditorProject,
    operation: &Operation,
    coerce_unit: bool,
) {
    let callee = operation.callee();
    let selected_mode = match callee.as_str() {
        "sfx" => "sfx",
        "audio.playBgm" => "play_bgm",
        "audio.stopBgm" => "stop_bgm",
        "audio.playVoice" => "play_voice",
        _ => "sfx",
    };

    let mode_host = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            ..default()
        })
        .id();
    commands.entity(oc_card).add_child(mode_host);
    let mode_sel = selected_mode.to_string();
    let mode_opts = vec![
        SegmentOption {
            id: "sfx".into(),
            label: "Play SFX".into(),
            ..default()
        },
        SegmentOption {
            id: "play_bgm".into(),
            label: "Play BGM".into(),
            ..default()
        },
        SegmentOption {
            id: "stop_bgm".into(),
            label: "Stop BGM".into(),
            ..default()
        },
        SegmentOption {
            id: "play_voice".into(),
            label: "Replay Voice".into(),
            ..default()
        },
    ];
    commands.queue(move |world: &mut World| {
        if world.get_entity(mode_host).is_ok() {
            let group = spawn_segmented_chips(world, mode_host, &mode_sel, &mode_opts);
            world.entity_mut(group).observe(on_audio_mode_selected);
        }
    });

    let first_arg_display = operation
        .call_shape()
        .and_then(|s| s.args.first().map(|a| value_display_or_hks(a.value())))
        .unwrap_or_default();

    match selected_mode {
        "sfx" => {
            let row = spawn_single_field_row(
                commands,
                "SFX Asset ID",
                UiFieldKind::OnClickSfxTrack,
                first_arg_display,
            );
            commands.entity(oc_card).add_child(row);
            let items: Vec<QuickPickItem> = project
                .assets
                .engine_catalog
                .sfx
                .iter()
                .take(12)
                .map(|entry| {
                    let act = build_ui_catalog_invoke(
                        "sfx",
                        vec![ValueExpr::string(&entry.id)],
                        coerce_unit,
                    );
                    QuickPickItem {
                        value: render_ui_callback_action(&act),
                        label: entry.id.clone(),
                        badge: None,
                    }
                })
                .collect();
            spawn_quick_expr_group(commands, oc_card, items);
        }
        "play_bgm" => {
            let row = spawn_single_field_row(
                commands,
                "BGM Track ID",
                UiFieldKind::OnClickBgmTrack,
                first_arg_display,
            );
            commands.entity(oc_card).add_child(row);
            let items: Vec<QuickPickItem> = project
                .assets
                .engine_catalog
                .music
                .iter()
                .take(12)
                .map(|entry| {
                    let act = build_ui_catalog_invoke(
                        "audio.playBgm",
                        vec![ValueExpr::string(&entry.id)],
                        coerce_unit,
                    );
                    QuickPickItem {
                        value: render_ui_callback_action(&act),
                        label: entry.id.clone(),
                        badge: None,
                    }
                })
                .collect();
            spawn_quick_expr_group(commands, oc_card, items);
        }
        _ => {}
    }
}

fn spawn_state_assign_controls(
    commands: &mut Commands,
    oc_card: Entity,
    state: &UiEditorState,
    index: &AuthoringIndex,
    active_ui_path: &str,
    assign: &AssignmentCommand,
) {
    let var_row = spawn_single_field_row(
        commands,
        "UI State Variable",
        UiFieldKind::OnClickStateVar,
        assign.target.clone(),
    );
    let val_row = spawn_single_field_row(
        commands,
        "Assigned Value",
        UiFieldKind::OnClickStateVal,
        assign.value.to_hks(),
    );
    commands.entity(oc_card).add_children(&[var_row, val_row]);

    let mut var_picks: Vec<QuickPickItem> = Vec::new();
    for sv in &state.model.outline.state_vars {
        let act = UiCallbackAction::Assign(AssignmentCommand {
            target: sv.name.clone(),
            value: assign.value.clone(),
            spans: None,
        });
        var_picks.push(QuickPickItem {
            value: render_ui_callback_action(&act),
            label: sv.name.clone(),
            badge: sv.ty_raw.clone(),
        });
    }
    if let Some(doc_facts) = index.documents.get(active_ui_path) {
        for g in &doc_facts.globals {
            if !var_picks.iter().any(|p| p.label == g.name) {
                let act = UiCallbackAction::Assign(AssignmentCommand {
                    target: g.name.clone(),
                    value: assign.value.clone(),
                    spans: None,
                });
                var_picks.push(QuickPickItem {
                    value: render_ui_callback_action(&act),
                    label: g.name.clone(),
                    badge: g.ty.as_ref().map(|t| t.as_str().to_string()),
                });
            }
        }
    }
    spawn_quick_expr_group(commands, oc_card, var_picks);

    let toggle_expr = format!("!{}", assign.target);
    let val_items: Vec<QuickPickItem> = [
        ("Clear (\"\")", "\"\""),
        ("true", "true"),
        ("false", "false"),
        ("Toggle (!)", toggle_expr.as_str()),
        ("0", "0"),
        ("1", "1"),
    ]
    .into_iter()
    .map(|(lbl, v_expr)| QuickPickItem {
        value: format!("{} = {v_expr}", assign.target),
        label: lbl.into(),
        badge: None,
    })
    .collect();
    spawn_quick_expr_group(commands, oc_card, val_items);
}

fn spawn_flow_action_controls(
    commands: &mut Commands,
    oc_card: Entity,
    project: &EditorProject,
    active_ui_path: &str,
    operation: &Operation,
    coerce_unit: bool,
) {
    let callee = operation.callee();
    let selected_flow = match callee.as_str() {
        "story.goto" => "goto",
        "preferences.setAutoDialogue" => "auto",
        "preferences.setFastForward" => "skip",
        "story.hideInterface" => "hide_ui",
        "exit" => "exit",
        _ => "goto",
    };

    let flow_host = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            ..default()
        })
        .id();
    commands.entity(oc_card).add_child(flow_host);
    let flow_sel = selected_flow.to_string();
    let flow_opts = vec![
        SegmentOption {
            id: "goto".into(),
            label: "Goto Script".into(),
            ..default()
        },
        SegmentOption {
            id: "auto".into(),
            label: "Toggle Auto".into(),
            ..default()
        },
        SegmentOption {
            id: "skip".into(),
            label: "Toggle Skip".into(),
            ..default()
        },
        SegmentOption {
            id: "hide_ui".into(),
            label: "Hide UI".into(),
            ..default()
        },
        SegmentOption {
            id: "exit".into(),
            label: "Exit App".into(),
            ..default()
        },
    ];
    commands.queue(move |world: &mut World| {
        if world.get_entity(flow_host).is_ok() {
            let group = spawn_segmented_chips(world, flow_host, &flow_sel, &flow_opts);
            world.entity_mut(group).observe(on_flow_mode_selected);
        }
    });

    if selected_flow == "goto" {
        let items: Vec<QuickPickItem> = project
            .documents
            .keys()
            .filter(|p| !project.is_ui_script(p))
            .take(12)
            .map(|p| {
                let rel = EditorProject::format_relative_script_target(active_ui_path, p);
                let act = build_ui_invoke_action(
                    Operation::Story(StoryCommand::Goto {
                        target: ValueExpr::ModuleRef(rel.clone()),
                        options: None,
                    }),
                    coerce_unit,
                );
                QuickPickItem {
                    value: render_ui_callback_action(&act),
                    label: rel,
                    badge: None,
                }
            })
            .collect();
        spawn_quick_expr_group(commands, oc_card, items);
    }
}

fn spawn_project_fn_controls(
    commands: &mut Commands,
    oc_card: Entity,
    project_fns: &[(String, &AuthoringFunctionSig)],
    pfn: &ProjectFnCall,
) {
    let fn_items: Vec<QuickPickItem> = project_fns
        .iter()
        .take(12)
        .map(|(callee, sig)| QuickPickItem {
            value: callee.clone(),
            label: callee.clone(),
            badge: Some(sig.return_type.as_str().to_string()),
        })
        .collect();
    if !fn_items.is_empty() {
        let fn_host = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                ..default()
            })
            .id();
        commands.entity(oc_card).add_child(fn_host);
        commands.queue(move |world: &mut World| {
            if world.get_entity(fn_host).is_ok() {
                let group = spawn_quick_pick_chips(world, fn_host, &fn_items);
                world.entity_mut(group).observe(on_project_fn_quick_pick);
            }
        });
    }

    let def_badge = format!("Defined in {}:{}", pfn.definition_path, pfn.definition_line);
    let badge_host = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            ..default()
        })
        .id();
    commands.entity(oc_card).add_child(badge_host);
    commands.queue(move |world: &mut World| {
        if world.get_entity(badge_host).is_ok() {
            spawn_pill_badge(
                world,
                badge_host,
                PillBadgeSpec {
                    label: def_badge,
                    tone: PillTone::Accent,
                    mono: true,
                    ..default()
                },
            );
        }
    });

    for (idx, param) in pfn.params.iter().enumerate() {
        let cur_arg = pfn
            .args
            .get(idx)
            .map(|a| &a.value)
            .cloned()
            .unwrap_or_else(|| default_value_for_param(param));
        let row_label = format!("{}: {}", param.name, param.ty);
        if param.ty.as_str() == "Bool" {
            let is_true = matches!(cur_arg, ValueExpr::Literal(LiteralValue::Bool(true)));
            let selected_bool = if is_true { "true" } else { "false" }.to_string();
            let param_host = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    ..default()
                })
                .id();
            commands.entity(oc_card).add_child(param_host);
            let bool_opts = vec![
                SegmentOption {
                    id: "false".into(),
                    label: "False".into(),
                    ..default()
                },
                SegmentOption {
                    id: "true".into(),
                    label: "True".into(),
                    ..default()
                },
            ];
            commands.queue(move |world: &mut World| {
                if world.get_entity(param_host).is_ok() {
                    let row = spawn_form_row(
                        world,
                        param_host,
                        &row_label,
                        FormRowLayout::Horizontal,
                        None,
                        false,
                        &ValidationState::Valid,
                    );
                    let group =
                        spawn_segmented_chips(world, row.control, &selected_bool, &bool_opts);
                    world
                        .entity_mut(group)
                        .insert(UiCallbackParamInput(idx))
                        .observe(on_project_fn_bool_param_selected);
                }
            });
        } else {
            let seed = if param.ty.as_str() == "String" {
                value_display_or_hks(&cur_arg)
            } else {
                cur_arg.to_hks()
            };
            let param_host = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    ..default()
                })
                .id();
            commands.entity(oc_card).add_child(param_host);
            let input_container = commands
                .spawn_scene(bsn! {
                    @PetalsTextInputContainer
                    Node {
                        width: percent(100),
                        height: px(25),
                        align_items: AlignItems::Center,
                    }
                    Children [
                        @PetalsTextInput
                        UiCallbackParamInput({idx})
                        on(on_project_fn_param_changed)
                    ]
                })
                .id();
            init_seeded_input(commands, input_container, seed);
            commands.queue(move |world: &mut World| {
                if world.get_entity(param_host).is_ok()
                    && world.get_entity(input_container).is_ok()
                {
                    let row = spawn_form_row(
                        world,
                        param_host,
                        &row_label,
                        FormRowLayout::Vertical,
                        None,
                        false,
                        &ValidationState::Valid,
                    );
                    world.entity_mut(row.control).add_child(input_container);
                }
            });
        }
    }
}

pub(super) const ON_CHANGE_PRESETS: &[(&str, &str)] = &[
    (
        "Master Vol",
        "{ v: Float -> preferences.setMasterVolume(v); () }",
    ),
    ("BGM Vol", "{ v: Float -> audio.setBgmVolume(v); () }"),
    ("SFX Vol", "{ v: Float -> audio.setSfxVolume(v); () }"),
    ("Voice Vol", "{ v: Float -> audio.setVoiceVolume(v); () }"),
    (
        "Auto Delay",
        "{ v: Float -> preferences.setAutoDelay(v); () }",
    ),
    (
        "Fullscreen",
        "{ v: Bool -> preferences.setFullscreen(v); () }",
    ),
    ("Bool", "{ v: Bool -> () }"),
    ("String", "{ v: String -> () }"),
];
