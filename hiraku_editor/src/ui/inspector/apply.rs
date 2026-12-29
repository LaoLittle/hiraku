use bevy::prelude::*;

use crate::model::authoring::{
    AuthoringIndex, ExecutionContract, ProfileValueKind, TypeRef, validate_profile_key,
    validate_save_slot_key,
};
use crate::model::command_list::expand_compact_fluent_view;
use crate::model::command_list::semantic::{
    AssignmentCommand, AudioActionCommand, BoundInvocation, CallArg, CompletionMode, LiteralValue,
    Operation, PrinterCommand, ProfileCommand, ProfileFallback, ProfileRead, ProjectFnCall,
    ResultBinding, SaveSlotCommand, SaveSlotQueryKind, SceneActionCommand, ScopedCommand,
    SemanticStatement, SourcePatch, StoryCommand, SuspendPolicy, SystemCommand, TypeSelection,
    UiCommand, ValueExpr, VariableCommand, EditPlan, plan_statement_edit, profile_kind_from_hks,
    semantic_statement_at,
};
use crate::model::{
    AsyncExecMode, CommandFields, ConditionNode, ConditionOp, DurationUnit, EditorProject,
    FluentModifierCall, NewCommandPreset, PointKind, ValueSourceMode, format_duration_expr,
    format_input_patch_expr, format_point_expr, parse_duration_expr, parse_input_patch_expr,
    parse_point_expr, serialize_condition_tree, story_fluent_schema,
};
use crate::ui::widgets::{
    PickerKind, PropertyEdit, PropertyEdited, ValidationState, mount_or_reconcile_property_form,
    validate_number_raw,
};

use super::conditions::{active_condition_tree, commit_condition_tree_edit};
use super::fluent::{
    default_fluent_method_args, insert_fluent_modifier_smart, set_fluent_exclusive_group_modifier,
    switch_fluent_family_call,
};
use super::operations::{
    apply_input_patch_field, default_typed_value_expr, resolve_invocation_with_project,
};
use super::panel::truncate_multiline;
use super::persistence::{
    collect_script_variables, format_key_validation_error, parse_snippet_value,
};
use super::pickers::infer_actor_character_id;
use super::schema::{
    RGBA_CHANNEL_MASK_RGBA, RgbaChannelSpec, build_command_inspector_schema, format_rgba_channel,
    parse_audio_stop_action_id, parse_dialogue_mode_id, rgba_channel_spec_with_context,
    rgba_writable_channel_mask,
};
use super::state::{
    AddSceneTitleBtn, DropdownTarget, InspectorField, InspectorFormRoot, InspectorSourcePreview,
    InspectorState, RemoveSceneTitleBtn,
};
use super::universal_bridge::{try_apply_input_patch_via_session, validate_against_schema_bounds};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ApplyOutcome {
    NoOp,
    ValidationOnly,
    AppliedInPlace,
    AppliedStructural,
}

/// Unit suffixes accepted after a scalar literal (`ms` must be tested before `s`).
const NUMERIC_LITERAL_UNIT_SUFFIXES: [&str; 4] = ["ms", "px", "s", "%"];

/// Returns `true` when `s` is a single optionally signed decimal literal (`12`, `-0.5`, `.5`,
/// `1e-3`) or an in-progress prefix of one (`1e`, `1e-`, `2.`).
fn is_numeric_literal_shape(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    if i < b.len() && matches!(b[i], b'+' | b'-') {
        i += 1;
    }
    let mut mantissa_digits = 0usize;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
        mantissa_digits += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
            mantissa_digits += 1;
        }
    }
    if mantissa_digits == 0 {
        return false;
    }
    if i < b.len() && matches!(b[i], b'e' | b'E') {
        i += 1;
        if i < b.len() && matches!(b[i], b'+' | b'-') {
            i += 1;
        }
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    i == b.len()
}

/// Returns the numeric portion to bounds-check when the ENTIRE trimmed draft is a single optionally
/// signed number literal (or an in-progress prefix such as `-`, `.`, `1e`), optionally followed by a
/// unit suffix (`ms` / `s` / `px` / `%`).
///
/// Digit-leading HKS expressions such as `1.0 * gain` or `0.5 + boost` return `None` so they reach
/// normal HKS expression validation instead of being rejected as malformed numbers.
pub(super) fn numeric_literal_draft_body(trimmed: &str) -> Option<&str> {
    if matches!(trimmed, "-" | "+" | "." | "-." | "+.") {
        return Some(trimmed);
    }
    // Includes non-finite spellings (`inf`, `NaN`) so they are rejected by numeric validation.
    if trimmed.parse::<f64>().is_ok() {
        return Some(trimmed);
    }
    if is_numeric_literal_shape(trimmed) {
        return Some(trimmed);
    }
    NUMERIC_LITERAL_UNIT_SUFFIXES.iter().find_map(|suffix| {
        trimmed
            .strip_suffix(suffix)
            .filter(|body| is_numeric_literal_shape(body))
    })
}

fn looks_like_numeric_literal_draft(trimmed: &str) -> bool {
    numeric_literal_draft_body(trimmed).is_some()
}

pub(super) fn validate_hks_expr_draft(raw: &str) -> Result<(), ValidationState> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ValidationState::Incomplete);
    }
    let probe = format!("let __hiraku_probe = {trimmed}\n");
    if hiraku_script::parse_program(&probe).is_ok() {
        Ok(())
    } else {
        Err(ValidationState::Incomplete)
    }
}

fn validate_hks_stmt_draft(raw: &str) -> Result<(), ValidationState> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ValidationState::Incomplete);
    }
    let probe = format!("{trimmed}\n");
    if hiraku_script::parse_program(&probe).is_ok() {
        Ok(())
    } else {
        Err(ValidationState::Incomplete)
    }
}

fn refresh_drafts_after_patch(state: &mut InspectorState, project: &mut EditorProject) {
    project.sync_authoring_index();
    let Some(active) = project.active_tab.clone() else {
        return;
    };
    let Some(sel) = project.selected_command else {
        return;
    };
    let Some(doc) = project.documents.get(&active) else {
        return;
    };
    let Some(item) = doc.commands.get(sel) else {
        return;
    };
    let next_fields = item.fields.clone();
    let src = doc.source.clone();
    let span_start = item.span.start;
    let ctx = project.semantic_context(&active);
    state.semantic_draft = semantic_statement_at(&ctx, &src, span_start);
    state.draft = Some(next_fields);
}

fn default_literal_for_selection(ty: &TypeSelection) -> LiteralValue {
    match ty {
        TypeSelection::Explicit(ProfileValueKind::Int) => LiteralValue::Int("0".into()),
        TypeSelection::Explicit(ProfileValueKind::Float) => LiteralValue::Float("0.0".into()),
        TypeSelection::Explicit(ProfileValueKind::String) => LiteralValue::String(String::new()),
        _ => LiteralValue::Bool(false),
    }
}

fn convert_duration_unit(num_str: &str, to_unit: DurationUnit) -> String {
    match to_unit {
        DurationUnit::Ms => num_str
            .parse::<f64>()
            .map(|v| format!("{}", (v * 1000.0).round() as i64))
            .unwrap_or_else(|_| num_str.to_string()),
        DurationUnit::Sec => num_str
            .parse::<f64>()
            .map(|v| {
                let s = v / 1000.0;
                let formatted = format!("{s:.3}");
                formatted
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_string()
            })
            .unwrap_or_else(|_| num_str.to_string()),
    }
}

fn parse_hex_preset(hex: &str) -> Option<[f32; 4]> {
    crate::ui::widgets::parse_color_hex(hex)
}

fn replace_current_statement_hks(project: &mut EditorProject, replacement: String) -> bool {
    let Some(active) = project.active_tab.clone() else {
        return false;
    };
    let Some(sel) = project.selected_command else {
        return false;
    };
    let Some(span) = project
        .documents
        .get(&active)
        .and_then(|d| d.commands.get(sel))
        .map(|c| c.span.clone())
    else {
        return false;
    };
    let plan = EditPlan::new(vec![SourcePatch::replace(span, replacement)]);
    project.apply_edit_plan_and_save(&plan)
}

fn apply_semantic_value_edit(
    key: &InspectorField,
    edit: &PropertyEdit,
    current_val: &ValueExpr,
    state: &mut InspectorState,
    project: &mut EditorProject,
) -> Result<(Option<ValueExpr>, bool), ApplyOutcome> {
    let get_or_default_read = || match current_val {
        ValueExpr::ProfileRead(r) => r.clone(),
        _ => ProfileRead::new(
            "cleared",
            TypeSelection::Explicit(ProfileValueKind::Bool),
            ProfileFallback::Literal(LiteralValue::Bool(false)),
        ),
    };

    match (key, edit) {
        (InspectorField::ValueSourceKind, PropertyEdit::Select(mode_id)) => {
            state.invalid_drafts.clear();
            state.value_mode_override = Some(mode_id.clone());
            let next_val = match mode_id.as_str() {
                "profile" => match current_val {
                    ValueExpr::ProfileRead(_) => return Ok((None, true)),
                    _ => ValueExpr::ProfileRead(get_or_default_read()),
                },
                "slot" => match current_val {
                    ValueExpr::SaveSlotQuery { .. } => return Ok((None, true)),
                    _ => ValueExpr::SaveSlotQuery {
                        kind: SaveSlotQueryKind::Exists,
                        slot: Box::new(ValueExpr::string("continue")),
                    },
                },
                "variable" => match current_val {
                    ValueExpr::Variable(_) => return Ok((None, true)),
                    _ => {
                        let first = collect_script_variables(project)
                            .into_iter()
                            .next()
                            .map(|(n, _)| n)
                            .unwrap_or_else(|| "flag".into());
                        ValueExpr::Variable(first)
                    }
                },
                "module" => match current_val {
                    ValueExpr::ModuleRef(_) => return Ok((None, true)),
                    _ => ValueExpr::ModuleRef("@startup".into()),
                },
                "function" => match current_val {
                    ValueExpr::InlineCall(_) => return Ok((None, true)),
                    _ => {
                        let call = crate::model::collect_project_functions(
                            project,
                            project.active_tab.as_deref(),
                        )
                        .into_iter()
                        .find(|s| s.return_type != "Unit")
                        .map(|s| {
                            let args = s
                                .params
                                .iter()
                                .map(|p| {
                                    default_typed_value_expr(&TypeRef(p.type_name.clone()))
                                        .to_hks()
                                })
                                .collect::<Vec<_>>()
                                .join(", ");
                            format!("{}({args})", s.call_name)
                        })
                        .unwrap_or_else(|| "false".into());
                        parse_snippet_value(&call, project)
                    }
                },
                "literal" => match current_val {
                    ValueExpr::Literal(_) => return Ok((None, true)),
                    _ => ValueExpr::Literal(LiteralValue::Bool(false)),
                },
                _ => return Ok((None, true)),
            };
            Ok((Some(next_val), true))
        }
        (
            InspectorField::ProfileReadKey | InspectorField::ProfileReadKeyPicker,
            PropertyEdit::Text(k) | PropertyEdit::QuickPick(k) | PropertyEdit::Select(k),
        ) => {
            if let Err(err) = validate_profile_key(k) {
                state.invalid_drafts.insert(
                    InspectorField::ProfileReadKey,
                    (
                        k.clone(),
                        ValidationState::Error(format_key_validation_error(err, false)),
                    ),
                );
                return Err(ApplyOutcome::ValidationOnly);
            }
            state.invalid_drafts.remove(&InspectorField::ProfileReadKey);
            let mut read = get_or_default_read();
            read.key = Box::new(ValueExpr::string(k));
            Ok((Some(ValueExpr::ProfileRead(read)), false))
        }
        (InspectorField::ProfileReadType, PropertyEdit::Select(ty_id)) => {
            let mut read = get_or_default_read();
            read.ty = match ty_id.as_str() {
                "inferred" => TypeSelection::Inferred,
                "custom" => TypeSelection::Explicit(ProfileValueKind::Custom("CustomType".into())),
                other => TypeSelection::Explicit(profile_kind_from_hks(other)),
            };
            if let ProfileFallback::Literal(lit) = &read.fallback
                && let TypeSelection::Explicit(ref explicit_k) = read.ty
                && lit.kind().as_ref() != Some(explicit_k)
            {
                read.fallback = ProfileFallback::Literal(default_literal_for_selection(&read.ty));
            }
            Ok((Some(ValueExpr::ProfileRead(read)), true))
        }
        (InspectorField::ProfileReadCustomType, PropertyEdit::Text(custom)) => {
            if custom.trim().is_empty() {
                state.invalid_drafts.insert(
                    InspectorField::ProfileReadCustomType,
                    (custom.clone(), ValidationState::Incomplete),
                );
                return Err(ApplyOutcome::ValidationOnly);
            }
            state
                .invalid_drafts
                .remove(&InspectorField::ProfileReadCustomType);
            let mut read = get_or_default_read();
            read.ty = TypeSelection::Explicit(ProfileValueKind::Custom(custom.trim().to_string()));
            Ok((Some(ValueExpr::ProfileRead(read)), false))
        }
        (InspectorField::ProfileReadFallbackMode, PropertyEdit::Select(fb_mode)) => {
            let mut read = get_or_default_read();
            read.fallback = match fb_mode.as_str() {
                "optional" => ProfileFallback::NoneOptional,
                "default" => ProfileFallback::Literal(default_literal_for_selection(&read.ty)),
                _ => ProfileFallback::Expr(Box::new(ValueExpr::Literal(LiteralValue::Bool(false)))),
            };
            Ok((Some(ValueExpr::ProfileRead(read)), true))
        }
        (InspectorField::ProfileReadFallbackValue, edit) => {
            let mut read = get_or_default_read();
            match (&read.fallback, edit) {
                (_, PropertyEdit::Select(s)) if matches!(s.as_str(), "true" | "false") => {
                    state
                        .invalid_drafts
                        .remove(&InspectorField::ProfileReadFallbackValue);
                    read.fallback = ProfileFallback::Literal(LiteralValue::Bool(s == "true"));
                }
                (_, PropertyEdit::Bool(b)) => {
                    state
                        .invalid_drafts
                        .remove(&InspectorField::ProfileReadFallbackValue);
                    read.fallback = ProfileFallback::Literal(LiteralValue::Bool(*b));
                }
                (ProfileFallback::Literal(lit), PropertyEdit::Text(raw)) => {
                    let effective_kind = match &read.ty {
                        TypeSelection::Explicit(k) => Some(k.clone()),
                        TypeSelection::Inferred => lit.kind(),
                    };
                    let next_lit = match effective_kind {
                        Some(ProfileValueKind::Int) => {
                            let v = validate_number_raw(raw, false, None, None);
                            if v != ValidationState::Valid {
                                state
                                    .invalid_drafts
                                    .insert(InspectorField::ProfileReadFallbackValue, (raw.clone(), v));
                                return Err(ApplyOutcome::ValidationOnly);
                            }
                            LiteralValue::Int(raw.trim().to_string())
                        }
                        Some(ProfileValueKind::Float) => {
                            let v = validate_number_raw(raw, true, None, None);
                            if v != ValidationState::Valid {
                                state
                                    .invalid_drafts
                                    .insert(InspectorField::ProfileReadFallbackValue, (raw.clone(), v));
                                return Err(ApplyOutcome::ValidationOnly);
                            }
                            LiteralValue::Float(raw.trim().to_string())
                        }
                        Some(ProfileValueKind::Bool) => {
                            LiteralValue::Bool(raw.trim() == "true")
                        }
                        _ => LiteralValue::String(raw.clone()),
                    };
                    state
                        .invalid_drafts
                        .remove(&InspectorField::ProfileReadFallbackValue);
                    read.fallback = ProfileFallback::Literal(next_lit);
                }
                (ProfileFallback::Expr(_), PropertyEdit::Text(raw)) => {
                    if let Err(v) = validate_hks_expr_draft(raw) {
                        state
                            .invalid_drafts
                            .insert(InspectorField::ProfileReadFallbackValue, (raw.clone(), v));
                        return Err(ApplyOutcome::ValidationOnly);
                    }
                    state
                        .invalid_drafts
                        .remove(&InspectorField::ProfileReadFallbackValue);
                    read.fallback =
                        ProfileFallback::Expr(Box::new(parse_snippet_value(raw, project)));
                }
                _ => return Err(ApplyOutcome::NoOp),
            }
            Ok((Some(ValueExpr::ProfileRead(read)), false))
        }
        (InspectorField::SaveSlotQueryKindField, PropertyEdit::Select(k_id)) => {
            let slot = match current_val {
                ValueExpr::SaveSlotQuery { slot, .. } => slot.clone(),
                _ => Box::new(ValueExpr::string("continue")),
            };
            let kind = match k_id.as_str() {
                "thumbnail" => SaveSlotQueryKind::Thumbnail,
                "problem" => SaveSlotQueryKind::Problem,
                _ => SaveSlotQueryKind::Exists,
            };
            Ok((Some(ValueExpr::SaveSlotQuery { kind, slot }), false))
        }
        (
            InspectorField::SaveSlotQuerySlot | InspectorField::SaveSlotQueryPicker,
            PropertyEdit::Text(s) | PropertyEdit::QuickPick(s) | PropertyEdit::Select(s),
        ) => {
            if let Err(err) = validate_save_slot_key(s) {
                state.invalid_drafts.insert(
                    InspectorField::SaveSlotQuerySlot,
                    (
                        s.clone(),
                        ValidationState::Error(format_key_validation_error(err, true)),
                    ),
                );
                return Err(ApplyOutcome::ValidationOnly);
            }
            state
                .invalid_drafts
                .remove(&InspectorField::SaveSlotQuerySlot);
            let kind = match current_val {
                ValueExpr::SaveSlotQuery { kind, .. } => *kind,
                _ => SaveSlotQueryKind::Exists,
            };
            Ok((
                Some(ValueExpr::SaveSlotQuery {
                    kind,
                    slot: Box::new(ValueExpr::string(s)),
                }),
                false,
            ))
        }
        (InspectorField::ValueFnPicker, PropertyEdit::Select(fn_name)) => {
            let sig = crate::model::collect_project_functions(
                project,
                project.active_tab.as_deref(),
            )
            .into_iter()
            .find(|s| s.call_name == *fn_name);
            let call_str = match sig {
                Some(s) => {
                    let args = s
                        .params
                        .iter()
                        .map(|p| {
                            default_typed_value_expr(&TypeRef(p.type_name.clone())).to_hks()
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("{}({args})", s.call_name)
                }
                None => format!("{fn_name}()"),
            };
            state.invalid_drafts.remove(&InspectorField::ValueExprInput);
            Ok((Some(parse_snippet_value(&call_str, project)), false))
        }
        (InspectorField::ValueModulePicker, PropertyEdit::Select(mod_ref)) => {
            state.invalid_drafts.remove(&InspectorField::ValueExprInput);
            Ok((Some(ValueExpr::ModuleRef(mod_ref.clone())), false))
        }
        (
            InspectorField::ValueExprInput,
            PropertyEdit::Text(raw) | PropertyEdit::QuickPick(raw),
        ) => {
            if let Err(v) = validate_hks_expr_draft(raw) {
                state
                    .invalid_drafts
                    .insert(InspectorField::ValueExprInput, (raw.clone(), v));
                return Err(ApplyOutcome::ValidationOnly);
            }
            state.invalid_drafts.remove(&InspectorField::ValueExprInput);
            Ok((Some(parse_snippet_value(raw, project)), false))
        }
        _ => Err(ApplyOutcome::NoOp),
    }
}

fn apply_typed_arg_edit(
    key: &InspectorField,
    ty: &TypeRef,
    old_val: &ValueExpr,
    edit: &PropertyEdit,
    state: &mut InspectorState,
    project: &EditorProject,
) -> Result<(ValueExpr, bool), ApplyOutcome> {
    let cur_mode = state.arg_mode_overrides.get(key).copied().unwrap_or_else(|| {
        match old_val {
            ValueExpr::Literal(_) | ValueExpr::ModuleRef(_) => ValueSourceMode::Literal,
            ValueExpr::Variable(_) => ValueSourceMode::Variable,
            ValueExpr::InlineCall(_) => ValueSourceMode::FunctionCall,
            _ => ValueSourceMode::Expression,
        }
    });

    match edit {
        PropertyEdit::SourceMode(next_mode) => {
            state.invalid_drafts.remove(key);
            state.arg_mode_overrides.insert(key.clone(), *next_mode);
            let converted = match next_mode {
                ValueSourceMode::Literal => default_typed_value_expr(ty),
                ValueSourceMode::Variable => {
                    let first = collect_script_variables(project)
                        .into_iter()
                        .next()
                        .map(|(n, _)| n)
                        .unwrap_or_else(|| "value".into());
                    ValueExpr::Variable(first)
                }
                ValueSourceMode::FunctionCall | ValueSourceMode::Expression => old_val.clone(),
            };
            Ok((converted, true))
        }
        PropertyEdit::Select(sel) if cur_mode == ValueSourceMode::Literal => {
            state.invalid_drafts.remove(key);
            let v = match ty.as_str() {
                "Bool" => ValueExpr::Literal(LiteralValue::Bool(sel == "true")),
                "Module" => ValueExpr::ModuleRef(sel.clone()),
                other if story_fluent_schema().enum_schema(other).is_some() => {
                    ValueExpr::Literal(LiteralValue::EnumSymbol(sel.trim_start_matches('.').into()))
                }
                _ => parse_snippet_value(sel, project),
            };
            Ok((v, false))
        }
        PropertyEdit::Bool(b) if cur_mode == ValueSourceMode::Literal => {
            state.invalid_drafts.remove(key);
            Ok((ValueExpr::Literal(LiteralValue::Bool(*b)), false))
        }
        PropertyEdit::DurationUnit(next_unit) if cur_mode == ValueSourceMode::Literal => {
            state.invalid_drafts.remove(key);
            let raw = old_val.to_hks();
            let (mag, cur_unit) =
                parse_duration_expr(&raw).unwrap_or_else(|| ("0.5".into(), DurationUnit::Sec));
            let next_mag = if cur_unit != *next_unit {
                convert_duration_unit(&mag, *next_unit)
            } else {
                mag
            };
            Ok((
                ValueExpr::Literal(LiteralValue::Duration(format_duration_expr(
                    &next_mag, *next_unit,
                ))),
                false,
            ))
        }
        PropertyEdit::QuickPick(q) => {
            state.invalid_drafts.remove(key);
            Ok((parse_snippet_value(q, project), false))
        }
        PropertyEdit::Text(raw) => {
            if cur_mode == ValueSourceMode::Literal {
                match ty.as_str() {
                    "String" => {
                        state.invalid_drafts.remove(key);
                        Ok((ValueExpr::string(raw), false))
                    }
                    "Int" => {
                        let v = validate_number_raw(raw, false, None, None);
                        if v != ValidationState::Valid {
                            state.invalid_drafts.insert(key.clone(), (raw.clone(), v));
                            return Err(ApplyOutcome::ValidationOnly);
                        }
                        state.invalid_drafts.remove(key);
                        Ok((
                            ValueExpr::Literal(LiteralValue::Int(raw.trim().to_string())),
                            false,
                        ))
                    }
                    "Float" => {
                        let v = validate_number_raw(raw, true, None, None);
                        if v != ValidationState::Valid {
                            state.invalid_drafts.insert(key.clone(), (raw.clone(), v));
                            return Err(ApplyOutcome::ValidationOnly);
                        }
                        state.invalid_drafts.remove(key);
                        Ok((
                            ValueExpr::Literal(LiteralValue::Float(raw.trim().to_string())),
                            false,
                        ))
                    }
                    "Duration" => {
                        let v = validate_number_raw(raw, true, Some(0.0), None);
                        if v != ValidationState::Valid {
                            state.invalid_drafts.insert(key.clone(), (raw.clone(), v));
                            return Err(ApplyOutcome::ValidationOnly);
                        }
                        state.invalid_drafts.remove(key);
                        let cur_unit = parse_duration_expr(&old_val.to_hks())
                            .map(|(_, u)| u)
                            .unwrap_or(DurationUnit::Sec);
                        Ok((
                            ValueExpr::Literal(LiteralValue::Duration(format_duration_expr(
                                raw.trim(),
                                cur_unit,
                            ))),
                            false,
                        ))
                    }
                    _ => {
                        if let Err(v) = validate_hks_expr_draft(raw) {
                            state.invalid_drafts.insert(key.clone(), (raw.clone(), v));
                            return Err(ApplyOutcome::ValidationOnly);
                        }
                        state.invalid_drafts.remove(key);
                        Ok((parse_snippet_value(raw, project), false))
                    }
                }
            } else {
                if let Err(v) = validate_hks_expr_draft(raw) {
                    state.invalid_drafts.insert(key.clone(), (raw.clone(), v));
                    return Err(ApplyOutcome::ValidationOnly);
                }
                state.invalid_drafts.remove(key);
                Ok((parse_snippet_value(raw, project), false))
            }
        }
        _ => Err(ApplyOutcome::NoOp),
    }
}

pub(super) fn apply_property_edit(
    key: InspectorField,
    edit: PropertyEdit,
    state: &mut InspectorState,
    project: &mut EditorProject,
) -> ApplyOutcome {
    project.sync_authoring_index();

    // Ensure semantic_draft is current for Variable / Assign / Invoke commands.
    if state.semantic_draft.is_none()
        && let Some(active) = project.active_tab.clone()
        && let Some(sel) = project.selected_command
        && let Some(doc) = project.documents.get(&active)
        && let Some(item) = doc.commands.get(sel)
    {
        let src = doc.source.clone();
        let start = item.span.start;
        let ctx = project.semantic_context(&active);
        state.semantic_draft = semantic_statement_at(&ctx, &src, start);
    }

    // 1. Semantic Variable statement (`let` / `var` / `global`)
    if matches!(state.draft, Some(CommandFields::Variable { .. }))
        && let Some(SemanticStatement::Variable(old_var)) = state.semantic_draft.clone()
    {
        return apply_semantic_variable_edit(key, edit, &old_var, state, project);
    }

    // 2. Semantic Assignment statement (`target = value`)
    if matches!(state.draft, Some(CommandFields::Assign { .. }))
        && let Some(SemanticStatement::Assign(old_assign)) = state.semantic_draft.clone()
    {
        return apply_semantic_assignment_edit(key, edit, &old_assign, state, project);
    }

    // 3. Semantic Invocation statement (`CommandFields::Invoke`)
    if let Some(CommandFields::Invoke(draft_inv)) = state.draft.clone() {
        let base_inv = match &state.semantic_draft {
            Some(SemanticStatement::Invoke(sem_inv)) => sem_inv.clone(),
            _ => draft_inv,
        };
        let resolved_inv = resolve_invocation_with_project(&base_inv, project);
        return apply_semantic_invocation_edit(key, edit, &resolved_inv, state, project);
    }

    // 4. Unified Printer switcher when currently on a fluent `printer.hide()` or `printer.waitForReveal(...)`
    if key == InspectorField::PrinterAction
        && let PropertyEdit::Select(action_id) = &edit
        && matches!(state.draft, Some(CommandFields::FluentCall { .. }))
    {
        let replacement = match action_id.as_str() {
            "show" => "printer.show()",
            "hide" => "printer.hide()",
            "clear" => "printer.clear()",
            "keep" => "printer.keep()",
            "speed" => "printer.speed(1.0)",
            "waitForReveal" => "printer.waitForReveal(8)",
            _ => return ApplyOutcome::NoOp,
        };
        if replace_current_statement_hks(project, replacement.to_string()) {
            state.reset_command_transient_state();
            refresh_drafts_after_patch(state, project);
            return ApplyOutcome::AppliedStructural;
        }
        return ApplyOutcome::NoOp;
    }

    // 5. Tier-1 & structural CommandFields (`Dialogue`, `Background`, `Character`, `Audio`, `Wait`, `Navigate`, `FluentCall`, `ScopedBlock`, `AsyncBlock`, `AwaitTask`, `ConditionRawExpr`, `Raw`)
    apply_tier1_draft_edit(key, edit, state, project)
}

fn commit_semantic_statement(
    old_stmt: &SemanticStatement,
    new_stmt: &SemanticStatement,
    structural_hint: bool,
    state: &mut InspectorState,
    project: &mut EditorProject,
) -> ApplyOutcome {
    let Some(active) = project.active_tab.clone() else {
        return ApplyOutcome::NoOp;
    };
    let Some(source) = project.documents.get(&active).map(|d| d.source.clone()) else {
        return ApplyOutcome::NoOp;
    };
    let outcome = plan_statement_edit(&source, old_stmt, new_stmt);
    let Some(plan) = outcome.plan() else {
        return if structural_hint {
            ApplyOutcome::AppliedInPlace
        } else {
            ApplyOutcome::NoOp
        };
    };
    if plan.is_empty() {
        return ApplyOutcome::NoOp;
    }
    let is_structural =
        structural_hint || matches!(outcome, crate::model::command_list::semantic::EditOutcome::StructureChanged(_));
    if project.apply_edit_plan_and_save(plan) {
        refresh_drafts_after_patch(state, project);
        if is_structural {
            ApplyOutcome::AppliedStructural
        } else {
            ApplyOutcome::AppliedInPlace
        }
    } else {
        ApplyOutcome::NoOp
    }
}

fn apply_semantic_variable_edit(
    key: InspectorField,
    edit: PropertyEdit,
    old_var: &VariableCommand,
    state: &mut InspectorState,
    project: &mut EditorProject,
) -> ApplyOutcome {
    let mut new_var = old_var.clone();
    let mut structural = false;
    match (&key, &edit) {
        (InspectorField::VarGlobal, PropertyEdit::Bool(b)) => {
            new_var.binding.global = *b;
            structural = true;
        }
        (InspectorField::VarMutable, PropertyEdit::Bool(b)) => {
            new_var.binding.mutable = *b;
            structural = true;
        }
        (InspectorField::VarName, PropertyEdit::Text(name)) => {
            let trimmed = name.trim();
            if trimmed.is_empty()
                || !trimmed
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_')
                || trimmed.chars().next().is_some_and(|c| c.is_ascii_digit())
            {
                state.invalid_drafts.insert(
                    InspectorField::VarName,
                    (name.clone(), ValidationState::Incomplete),
                );
                return ApplyOutcome::ValidationOnly;
            }
            state.invalid_drafts.remove(&InspectorField::VarName);
            new_var.binding.name = trimmed.to_string();
        }
        (InspectorField::VarTypeAnnotation, PropertyEdit::Text(ann)) => {
            let trimmed = ann.trim();
            if trimmed.is_empty() {
                state
                    .invalid_drafts
                    .remove(&InspectorField::VarTypeAnnotation);
                new_var.binding.annotation = None;
            } else {
                let probe = format!("let __x: {trimmed} = null\n");
                if hiraku_script::parse_program(&probe).is_err() {
                    state.invalid_drafts.insert(
                        InspectorField::VarTypeAnnotation,
                        (ann.clone(), ValidationState::Incomplete),
                    );
                    return ApplyOutcome::ValidationOnly;
                }
                state
                    .invalid_drafts
                    .remove(&InspectorField::VarTypeAnnotation);
                new_var.binding.annotation = Some(trimmed.to_string());
            }
        }
        _ => {
            let cur_val = old_var
                .value
                .clone()
                .unwrap_or_else(|| ValueExpr::Literal(LiteralValue::Null));
            match apply_semantic_value_edit(&key, &edit, &cur_val, state, project) {
                Ok((Some(next_val), is_mode_change)) => {
                    new_var.value = Some(next_val);
                    structural = is_mode_change;
                }
                Ok((None, _)) => return ApplyOutcome::AppliedInPlace,
                Err(out) => return out,
            }
        }
    }

    commit_semantic_statement(
        &SemanticStatement::Variable(old_var.clone()),
        &SemanticStatement::Variable(new_var),
        structural,
        state,
        project,
    )
}

fn apply_semantic_assignment_edit(
    key: InspectorField,
    edit: PropertyEdit,
    old_assign: &AssignmentCommand,
    state: &mut InspectorState,
    project: &mut EditorProject,
) -> ApplyOutcome {
    let mut new_assign = old_assign.clone();
    let mut structural = false;
    match (&key, &edit) {
        (
            InspectorField::AssignTarget,
            PropertyEdit::Text(t) | PropertyEdit::QuickPick(t),
        ) => {
            if let Err(v) = validate_hks_expr_draft(t) {
                state
                    .invalid_drafts
                    .insert(InspectorField::AssignTarget, (t.clone(), v));
                return ApplyOutcome::ValidationOnly;
            }
            state.invalid_drafts.remove(&InspectorField::AssignTarget);
            new_assign.target = t.trim().to_string();
        }
        _ => match apply_semantic_value_edit(&key, &edit, &old_assign.value, state, project) {
            Ok((Some(next_val), is_mode_change)) => {
                new_assign.value = next_val;
                structural = is_mode_change;
            }
            Ok((None, _)) => return ApplyOutcome::AppliedInPlace,
            Err(out) => return out,
        },
    }

    commit_semantic_statement(
        &SemanticStatement::Assign(old_assign.clone()),
        &SemanticStatement::Assign(new_assign),
        structural,
        state,
        project,
    )
}

fn apply_semantic_invocation_edit(
    key: InspectorField,
    edit: PropertyEdit,
    old_inv: &BoundInvocation,
    state: &mut InspectorState,
    project: &mut EditorProject,
) -> ApplyOutcome {
    let mut new_inv = old_inv.clone();
    let mut structural = false;

    // ExecutionContract-gated result binding & completion
    match (&key, &edit) {
        (InspectorField::CompletionAwait, PropertyEdit::Bool(awaited)) => {
            if !old_inv.can_await() {
                return ApplyOutcome::NoOp;
            }
            new_inv.completion = if *awaited {
                CompletionMode::Await
            } else {
                CompletionMode::Direct
            };
            structural = true;
            return commit_semantic_statement(
                &SemanticStatement::Invoke(old_inv.clone()),
                &SemanticStatement::Invoke(new_inv),
                structural,
                state,
                project,
            );
        }
        (InspectorField::ResultBindingEnabled, PropertyEdit::Bool(enabled)) => {
            if *enabled {
                if !old_inv.can_bind_result() {
                    return ApplyOutcome::NoOp;
                }
                let default_name = if old_inv.execution.allows_deferred_handle() {
                    "task_1"
                } else {
                    "result"
                };
                new_inv.binding = Some(ResultBinding {
                    mutable: false,
                    global: false,
                    name: default_name.into(),
                    annotation: None,
                });
                if old_inv.execution.allows_deferred_handle() {
                    new_inv.completion = CompletionMode::Direct;
                }
            } else {
                new_inv.binding = None;
            }
            structural = true;
            return commit_semantic_statement(
                &SemanticStatement::Invoke(old_inv.clone()),
                &SemanticStatement::Invoke(new_inv),
                structural,
                state,
                project,
            );
        }
        (InspectorField::ResultBindingMutable, PropertyEdit::Bool(m)) => {
            if let Some(b) = new_inv.binding.as_mut() {
                b.mutable = *m;
                structural = true;
            }
            return commit_semantic_statement(
                &SemanticStatement::Invoke(old_inv.clone()),
                &SemanticStatement::Invoke(new_inv),
                structural,
                state,
                project,
            );
        }
        (InspectorField::ResultBindingName, PropertyEdit::Text(name)) => {
            let trimmed = name.trim();
            if trimmed.is_empty()
                || !trimmed.chars().all(|c| c.is_alphanumeric() || c == '_')
                || trimmed.chars().next().is_some_and(|c| c.is_ascii_digit())
            {
                state.invalid_drafts.insert(
                    InspectorField::ResultBindingName,
                    (name.clone(), ValidationState::Incomplete),
                );
                return ApplyOutcome::ValidationOnly;
            }
            state
                .invalid_drafts
                .remove(&InspectorField::ResultBindingName);
            if let Some(b) = new_inv.binding.as_mut() {
                b.name = trimmed.to_string();
                structural = true;
            }
            return commit_semantic_statement(
                &SemanticStatement::Invoke(old_inv.clone()),
                &SemanticStatement::Invoke(new_inv),
                structural,
                state,
                project,
            );
        }
        _ => {}
    }

    match &mut new_inv.operation {
        Operation::Profile(ProfileCommand::Write {
            key: k_expr,
            value,
            ty,
        }) => match (&key, &edit) {
            (
                InspectorField::ProfileWriteKey | InspectorField::ProfileWriteKeyPicker,
                PropertyEdit::Text(k) | PropertyEdit::QuickPick(k) | PropertyEdit::Select(k),
            ) => {
                if let Err(err) = validate_profile_key(k) {
                    state.invalid_drafts.insert(
                        InspectorField::ProfileWriteKey,
                        (
                            k.clone(),
                            ValidationState::Error(format_key_validation_error(err, false)),
                        ),
                    );
                    return ApplyOutcome::ValidationOnly;
                }
                state.invalid_drafts.remove(&InspectorField::ProfileWriteKey);
                *k_expr = ValueExpr::string(k);
            }
            (InspectorField::ProfileWriteType, PropertyEdit::Select(type_id)) => {
                state
                    .invalid_drafts
                    .remove(&InspectorField::ProfileWriteValue);
                match type_id.as_str() {
                    "Bool" => {
                        *value = ValueExpr::Literal(LiteralValue::Bool(false));
                        if matches!(ty, TypeSelection::Explicit(_)) {
                            *ty = TypeSelection::Explicit(ProfileValueKind::Bool);
                        }
                    }
                    "Int" => {
                        *value = ValueExpr::Literal(LiteralValue::Int("0".into()));
                        if matches!(ty, TypeSelection::Explicit(_)) {
                            *ty = TypeSelection::Explicit(ProfileValueKind::Int);
                        }
                    }
                    "Float" => {
                        *value = ValueExpr::Literal(LiteralValue::Float("0.0".into()));
                        if matches!(ty, TypeSelection::Explicit(_)) {
                            *ty = TypeSelection::Explicit(ProfileValueKind::Float);
                        }
                    }
                    "String" => {
                        *value = ValueExpr::string("");
                        if matches!(ty, TypeSelection::Explicit(_)) {
                            *ty = TypeSelection::Explicit(ProfileValueKind::String);
                        }
                    }
                    _ => {
                        let first_var = collect_script_variables(project)
                            .into_iter()
                            .next()
                            .map(|(n, _)| n)
                            .unwrap_or_else(|| "flag".into());
                        *value = ValueExpr::Variable(first_var);
                    }
                }
                structural = true;
            }
            (InspectorField::ProfileWriteCustomType, PropertyEdit::Text(custom)) => {
                if custom.trim().is_empty() {
                    state.invalid_drafts.insert(
                        InspectorField::ProfileWriteCustomType,
                        (custom.clone(), ValidationState::Incomplete),
                    );
                    return ApplyOutcome::ValidationOnly;
                }
                state
                    .invalid_drafts
                    .remove(&InspectorField::ProfileWriteCustomType);
                *ty = TypeSelection::Explicit(ProfileValueKind::Custom(custom.trim().to_string()));
                structural = true;
            }
            (InspectorField::ProfileWriteValue, edit) => match (&*value, edit) {
                (_, PropertyEdit::Select(s)) if matches!(s.as_str(), "true" | "false") => {
                    state
                        .invalid_drafts
                        .remove(&InspectorField::ProfileWriteValue);
                    *value = ValueExpr::Literal(LiteralValue::Bool(s == "true"));
                }
                (_, PropertyEdit::Bool(b)) => {
                    state
                        .invalid_drafts
                        .remove(&InspectorField::ProfileWriteValue);
                    *value = ValueExpr::Literal(LiteralValue::Bool(*b));
                }
                (ValueExpr::Literal(LiteralValue::Int(_)), PropertyEdit::Text(raw)) => {
                    let v = validate_number_raw(raw, false, None, None);
                    if v != ValidationState::Valid {
                        state
                            .invalid_drafts
                            .insert(InspectorField::ProfileWriteValue, (raw.clone(), v));
                        return ApplyOutcome::ValidationOnly;
                    }
                    state
                        .invalid_drafts
                        .remove(&InspectorField::ProfileWriteValue);
                    *value = ValueExpr::Literal(LiteralValue::Int(raw.trim().to_string()));
                }
                (ValueExpr::Literal(LiteralValue::Float(_)), PropertyEdit::Text(raw)) => {
                    let v = validate_number_raw(raw, true, None, None);
                    if v != ValidationState::Valid {
                        state
                            .invalid_drafts
                            .insert(InspectorField::ProfileWriteValue, (raw.clone(), v));
                        return ApplyOutcome::ValidationOnly;
                    }
                    state
                        .invalid_drafts
                        .remove(&InspectorField::ProfileWriteValue);
                    *value = ValueExpr::Literal(LiteralValue::Float(raw.trim().to_string()));
                }
                (ValueExpr::Literal(LiteralValue::String(_)), PropertyEdit::Text(raw)) => {
                    state
                        .invalid_drafts
                        .remove(&InspectorField::ProfileWriteValue);
                    *value = ValueExpr::string(raw);
                }
                (_, PropertyEdit::Text(raw) | PropertyEdit::QuickPick(raw)) => {
                    if let Err(v) = validate_hks_expr_draft(raw) {
                        state
                            .invalid_drafts
                            .insert(InspectorField::ProfileWriteValue, (raw.clone(), v));
                        return ApplyOutcome::ValidationOnly;
                    }
                    state
                        .invalid_drafts
                        .remove(&InspectorField::ProfileWriteValue);
                    *value = parse_snippet_value(raw, project);
                }
                _ => return ApplyOutcome::NoOp,
            },
            _ => return ApplyOutcome::NoOp,
        },
        Operation::SaveSlot(cmd) => {
            let cur_slot = match &*cmd {
                SaveSlotCommand::Save { slot }
                | SaveSlotCommand::Load { slot }
                | SaveSlotCommand::Delete { slot }
                | SaveSlotCommand::Suspend(SuspendPolicy::Slot(slot)) => slot.clone(),
                _ => ValueExpr::string("continue"),
            };
            match (&key, &edit) {
                (InspectorField::SaveSlotAction, PropertyEdit::Select(act)) => {
                    state.invalid_drafts.remove(&InspectorField::SaveSlotName);
                    *cmd = match act.as_str() {
                        "save" => SaveSlotCommand::Save { slot: cur_slot },
                        "load" => SaveSlotCommand::Load { slot: cur_slot },
                        "delete" => SaveSlotCommand::Delete { slot: cur_slot },
                        "suspend" => SaveSlotCommand::Suspend(SuspendPolicy::Slot(cur_slot)),
                        _ => return ApplyOutcome::NoOp,
                    };
                    structural = true;
                }
                (InspectorField::SuspendMode, PropertyEdit::NullableSet(is_null)) => {
                    state.invalid_drafts.remove(&InspectorField::SaveSlotName);
                    *cmd = SaveSlotCommand::Suspend(if *is_null {
                        SuspendPolicy::Disabled
                    } else {
                        SuspendPolicy::Slot(cur_slot)
                    });
                    structural = true;
                }
                (
                    InspectorField::SaveSlotName | InspectorField::SaveSlotPicker,
                    PropertyEdit::Text(s) | PropertyEdit::QuickPick(s) | PropertyEdit::Select(s),
                ) => {
                    if let Err(err) = validate_save_slot_key(s) {
                        state.invalid_drafts.insert(
                            InspectorField::SaveSlotName,
                            (
                                s.clone(),
                                ValidationState::Error(format_key_validation_error(err, true)),
                            ),
                        );
                        return ApplyOutcome::ValidationOnly;
                    }
                    state.invalid_drafts.remove(&InspectorField::SaveSlotName);
                    let next_slot = ValueExpr::string(s);
                    match cmd {
                        SaveSlotCommand::Save { slot }
                        | SaveSlotCommand::Load { slot }
                        | SaveSlotCommand::Delete { slot }
                        | SaveSlotCommand::SaveTitled { slot, .. }
                        | SaveSlotCommand::SetComment { slot, .. } => *slot = next_slot,
                        SaveSlotCommand::Suspend(policy) => {
                            *policy = SuspendPolicy::Slot(next_slot);
                        }
                        SaveSlotCommand::Copy { from, .. } | SaveSlotCommand::Move { from, .. } => {
                            *from = next_slot;
                        }
                    }
                }
                (
                    InspectorField::SaveSlotTargetName,
                    PropertyEdit::Text(s) | PropertyEdit::QuickPick(s),
                ) => {
                    if let Err(err) = validate_save_slot_key(s) {
                        state.invalid_drafts.insert(
                            InspectorField::SaveSlotTargetName,
                            (
                                s.clone(),
                                ValidationState::Error(format_key_validation_error(err, true)),
                            ),
                        );
                        return ApplyOutcome::ValidationOnly;
                    }
                    state
                        .invalid_drafts
                        .remove(&InspectorField::SaveSlotTargetName);
                    if let SaveSlotCommand::Copy { to, .. } | SaveSlotCommand::Move { to, .. } = cmd
                    {
                        *to = ValueExpr::string(s);
                    }
                }
                (InspectorField::SaveSlotExtraText, PropertyEdit::Text(t)) => match cmd {
                    SaveSlotCommand::SaveTitled { title, .. } => *title = ValueExpr::string(t),
                    SaveSlotCommand::SetComment { comment, .. } => *comment = ValueExpr::string(t),
                    _ => return ApplyOutcome::NoOp,
                },
                _ => return ApplyOutcome::NoOp,
            }
        }
        Operation::Ui(cmd) => match (&key, &edit) {
            (InspectorField::UiAction, PropertyEdit::Select(act)) => {
                let default_screen = project
                    .assets
                    .ui_scripts
                    .first()
                    .map(|rel| {
                        format!(
                            "@ui.{}.view",
                            rel.trim_start_matches("ui/")
                                .trim_end_matches(".hks")
                                .replace('/', ".")
                        )
                    })
                    .unwrap_or_else(|| "@ui.dialogue.view".into());
                *cmd = if act == "open" {
                    UiCommand::Open {
                        target: ValueExpr::ModuleRef(default_screen),
                        props: ValueExpr::unit(),
                    }
                } else if act == "open_role" {
                    UiCommand::OpenRole {
                        role: ValueExpr::RawExpr("roles.settings".into()),
                        props: ValueExpr::unit(),
                    }
                } else {
                    UiCommand::SetRole {
                        role: ValueExpr::RawExpr("roles.dialogue".into()),
                        screen: ValueExpr::ModuleRef(default_screen),
                    }
                };
                structural = true;
            }
            (InspectorField::UiRole, PropertyEdit::Text(r) | PropertyEdit::QuickPick(r)) => {
                if let Err(v) = validate_hks_expr_draft(r) {
                    state
                        .invalid_drafts
                        .insert(InspectorField::UiRole, (r.clone(), v));
                    return ApplyOutcome::ValidationOnly;
                }
                state.invalid_drafts.remove(&InspectorField::UiRole);
                match cmd {
                    UiCommand::SetRole { role, .. } | UiCommand::OpenRole { role, .. } => {
                        *role = parse_snippet_value(r, project);
                    }
                    _ => {}
                }
            }
            (
                InspectorField::UiScreen | InspectorField::UiScreenPicker,
                PropertyEdit::Text(s) | PropertyEdit::QuickPick(s) | PropertyEdit::Select(s),
            ) => {
                if let Err(v) = validate_hks_expr_draft(s) {
                    state
                        .invalid_drafts
                        .insert(InspectorField::UiScreen, (s.clone(), v));
                    return ApplyOutcome::ValidationOnly;
                }
                state.invalid_drafts.remove(&InspectorField::UiScreen);
                let parsed = parse_snippet_value(s, project);
                match cmd {
                    UiCommand::SetRole { screen, .. } => *screen = parsed,
                    UiCommand::Open { target, .. } => *target = parsed,
                    UiCommand::OpenRole { role, .. } => *role = parsed,
                }
            }
            (InspectorField::UiPropsEnabled, PropertyEdit::NullableSet(is_omitted)) => {
                match cmd {
                    UiCommand::Open { props, .. } | UiCommand::OpenRole { props, .. } => {
                        *props = if *is_omitted {
                            ValueExpr::unit()
                        } else {
                            ValueExpr::RawExpr(".{}".into())
                        };
                        structural = true;
                    }
                    _ => {}
                }
            }
            (InspectorField::UiPropsExpr, PropertyEdit::Text(p)) => {
                let next_props = if p.trim().is_empty() {
                    state.invalid_drafts.remove(&InspectorField::UiPropsExpr);
                    ValueExpr::unit()
                } else {
                    if let Err(v) = validate_hks_expr_draft(p) {
                        state
                            .invalid_drafts
                            .insert(InspectorField::UiPropsExpr, (p.clone(), v));
                        return ApplyOutcome::ValidationOnly;
                    }
                    state.invalid_drafts.remove(&InspectorField::UiPropsExpr);
                    parse_snippet_value(p, project)
                };
                match cmd {
                    UiCommand::Open { props, .. } | UiCommand::OpenRole { props, .. } => {
                        *props = next_props;
                    }
                    _ => {}
                }
            }
            _ => return ApplyOutcome::NoOp,
        },
        Operation::Printer(cmd) => match (&key, &edit) {
            (InspectorField::PrinterAction, PropertyEdit::Select(act)) => match act.as_str() {
                "show" => {
                    *cmd = PrinterCommand::Show;
                    structural = true;
                }
                "clear" => {
                    *cmd = PrinterCommand::Clear;
                    structural = true;
                }
                "keep" => {
                    *cmd = PrinterCommand::Keep;
                    structural = true;
                }
                "speed" => {
                    *cmd = PrinterCommand::Speed(ValueExpr::Literal(LiteralValue::Float(
                        "1.0".into(),
                    )));
                    structural = true;
                }
                "hide" | "waitForReveal" => {
                    let repl = if act == "hide" {
                        "printer.hide()"
                    } else {
                        "printer.waitForReveal(8)"
                    };
                    if replace_current_statement_hks(project, repl.to_string()) {
                        state.reset_command_transient_state();
                        refresh_drafts_after_patch(state, project);
                        return ApplyOutcome::AppliedStructural;
                    }
                    return ApplyOutcome::NoOp;
                }
                _ => return ApplyOutcome::NoOp,
            },
            (
                InspectorField::PrinterValue,
                PropertyEdit::Text(raw) | PropertyEdit::QuickPick(raw),
            ) => {
                let v = validate_number_raw(raw, true, Some(0.05), Some(20.0));
                if v != ValidationState::Valid {
                    state
                        .invalid_drafts
                        .insert(InspectorField::PrinterValue, (raw.clone(), v));
                    return ApplyOutcome::ValidationOnly;
                }
                state.invalid_drafts.remove(&InspectorField::PrinterValue);
                *cmd =
                    PrinterCommand::Speed(ValueExpr::Literal(LiteralValue::Float(raw.trim().into())));
            }
            _ => return ApplyOutcome::NoOp,
        },
        Operation::Story(cmd) => match (&key, &edit) {
            (InspectorField::StoryAction, PropertyEdit::Select(act)) => {
                *cmd = match act.as_str() {
                    "goto" => StoryCommand::Goto {
                        target: match cmd {
                            StoryCommand::Call { target, .. } => target.clone(),
                            _ => ValueExpr::ModuleRef("@startup".into()),
                        },
                        options: None,
                    },
                    "call" => StoryCommand::Call {
                        target: match cmd {
                            StoryCommand::Goto { target, .. } => target.clone(),
                            _ => ValueExpr::ModuleRef("@startup".into()),
                        },
                        options: None,
                    },
                    "sceneTitles" => {
                        StoryCommand::SceneTitles(ValueExpr::StringList(vec!["Chapter 1".into()]))
                    }
                    "input" => {
                        let mut patch = crate::model::InputPatchModel::default();
                        patch.enabled = Some(false);
                        StoryCommand::Input(ValueExpr::InputPatch(patch))
                    }
                    "markScene" => StoryCommand::MarkScene,
                    "markOrigin" => StoryCommand::MarkOrigin,
                    _ => return ApplyOutcome::NoOp,
                };
                structural = true;
            }
            (
                InspectorField::StoryTarget | InspectorField::StoryTargetPicker,
                PropertyEdit::Text(t) | PropertyEdit::QuickPick(t) | PropertyEdit::Select(t),
            ) => {
                if let Err(v) = validate_hks_expr_draft(t) {
                    state
                        .invalid_drafts
                        .insert(InspectorField::StoryTarget, (t.clone(), v));
                    return ApplyOutcome::ValidationOnly;
                }
                state.invalid_drafts.remove(&InspectorField::StoryTarget);
                if let StoryCommand::Goto { target, .. } | StoryCommand::Call { target, .. } = cmd {
                    *target = parse_snippet_value(t, project);
                }
            }
            (
                InspectorField::StoryOptions,
                PropertyEdit::Text(o) | PropertyEdit::QuickPick(o),
            ) => {
                if o.trim().is_empty() {
                    state.invalid_drafts.remove(&InspectorField::StoryOptions);
                    if let StoryCommand::Goto { options, .. }
                    | StoryCommand::Call { options, .. } = cmd
                    {
                        *options = None;
                        structural = true;
                    }
                } else {
                    if let Err(v) = validate_hks_expr_draft(o) {
                        state
                            .invalid_drafts
                            .insert(InspectorField::StoryOptions, (o.clone(), v));
                        return ApplyOutcome::ValidationOnly;
                    }
                    state.invalid_drafts.remove(&InspectorField::StoryOptions);
                    if let StoryCommand::Goto { options, .. }
                    | StoryCommand::Call { options, .. } = cmd
                    {
                        let was_none = options.is_none();
                        *options = Some(parse_snippet_value(o, project));
                        structural = was_none;
                    }
                }
            }
            (InspectorField::SceneTitleItem(idx), PropertyEdit::Text(text)) => {
                if let StoryCommand::SceneTitles(ValueExpr::StringList(titles)) = cmd
                    && let Some(slot) = titles.get_mut(*idx)
                {
                    *slot = text.clone();
                }
            }
            (
                InspectorField::SceneTitlesRaw,
                PropertyEdit::Text(raw) | PropertyEdit::QuickPick(raw),
            ) => {
                if let Err(v) = validate_hks_expr_draft(raw) {
                    state
                        .invalid_drafts
                        .insert(InspectorField::SceneTitlesRaw, (raw.clone(), v));
                    return ApplyOutcome::ValidationOnly;
                }
                state.invalid_drafts.remove(&InspectorField::SceneTitlesRaw);
                *cmd = StoryCommand::SceneTitles(parse_snippet_value(raw, project));
                structural = true;
            }
            (InspectorField::InputPatchPreset, PropertyEdit::QuickPick(preset_expr)) => {
                if let Some(patch) = parse_input_patch_expr(preset_expr) {
                    *cmd = StoryCommand::Input(ValueExpr::InputPatch(patch));
                }
            }
            (InspectorField::InputPatchToggle(field), PropertyEdit::Select(sel)) => {
                let next_opt = match sel.as_str() {
                    "true" => Some(true),
                    "false" => Some(false),
                    _ => None,
                };
                if let Some(changed) =
                    try_apply_input_patch_via_session(false, *field, next_opt, state, project)
                {
                    return if changed {
                        refresh_drafts_after_patch(state, project);
                        ApplyOutcome::AppliedInPlace
                    } else {
                        ApplyOutcome::NoOp
                    };
                }
                if let StoryCommand::Input(val) = cmd {
                    let mut patch = match &*val {
                        ValueExpr::InputPatch(p) => p.clone(),
                        other => parse_input_patch_expr(&other.to_hks()).unwrap_or_default(),
                    };
                    apply_input_patch_field(&mut patch, *field, next_opt);
                    *val = ValueExpr::InputPatch(patch);
                }
            }
            _ => return ApplyOutcome::NoOp,
        },
        Operation::AudioAction(cmd) => match (&key, &edit) {
            (InspectorField::AudioActionKind, PropertyEdit::Select(act)) => {
                *cmd = match act.as_str() {
                    "stopVoice" => AudioActionCommand::StopVoice,
                    "pauseVoice" => AudioActionCommand::PauseVoice,
                    "resumeVoice" => AudioActionCommand::ResumeVoice,
                    "playGuide" => AudioActionCommand::PlayGuide(ValueExpr::string("guide")),
                    _ => return ApplyOutcome::NoOp,
                };
                structural = true;
            }
            (InspectorField::AudioActionGuide, PropertyEdit::Text(t)) => {
                *cmd = AudioActionCommand::PlayGuide(ValueExpr::string(t));
            }
            _ => return ApplyOutcome::NoOp,
        },
        Operation::SceneAction(cmd) => match (&key, &edit) {
            (InspectorField::SceneActionKind, PropertyEdit::Select(act)) => {
                *cmd = if act == "startShake" {
                    SceneActionCommand::StartShake {
                        x: ValueExpr::Literal(LiteralValue::Float("6.0".into())),
                        y: ValueExpr::Literal(LiteralValue::Float("6.0".into())),
                        interval: ValueExpr::Literal(LiteralValue::Duration("40ms".into())),
                    }
                } else {
                    SceneActionCommand::StopShake
                };
                structural = true;
            }
            (InspectorField::SceneShakeX, PropertyEdit::Text(raw)) => {
                let v = validate_number_raw(raw, true, Some(0.0), None);
                if v != ValidationState::Valid {
                    state
                        .invalid_drafts
                        .insert(InspectorField::SceneShakeX, (raw.clone(), v));
                    return ApplyOutcome::ValidationOnly;
                }
                state.invalid_drafts.remove(&InspectorField::SceneShakeX);
                if let SceneActionCommand::StartShake { x, .. } = cmd {
                    *x = ValueExpr::Literal(LiteralValue::Float(raw.trim().into()));
                }
            }
            (InspectorField::SceneShakeY, PropertyEdit::Text(raw)) => {
                let v = validate_number_raw(raw, true, Some(0.0), None);
                if v != ValidationState::Valid {
                    state
                        .invalid_drafts
                        .insert(InspectorField::SceneShakeY, (raw.clone(), v));
                    return ApplyOutcome::ValidationOnly;
                }
                state.invalid_drafts.remove(&InspectorField::SceneShakeY);
                if let SceneActionCommand::StartShake { y, .. } = cmd {
                    *y = ValueExpr::Literal(LiteralValue::Float(raw.trim().into()));
                }
            }
            (InspectorField::SceneShakeInterval, PropertyEdit::Text(raw)) => {
                let mag_to_check = parse_duration_expr(raw)
                    .map(|(m, _)| m)
                    .unwrap_or_else(|| raw.clone());
                let v = validate_number_raw(&mag_to_check, true, Some(0.0), None);
                if v != ValidationState::Valid {
                    state
                        .invalid_drafts
                        .insert(InspectorField::SceneShakeInterval, (raw.clone(), v));
                    return ApplyOutcome::ValidationOnly;
                }
                state
                    .invalid_drafts
                    .remove(&InspectorField::SceneShakeInterval);
                if let SceneActionCommand::StartShake { interval, .. } = cmd {
                    let next_dur = if parse_duration_expr(raw).is_some() {
                        raw.trim().to_string()
                    } else {
                        let unit = parse_duration_expr(&interval.to_hks())
                            .map(|(_, u)| u)
                            .unwrap_or(DurationUnit::Ms);
                        format_duration_expr(raw.trim(), unit)
                    };
                    *interval = ValueExpr::Literal(LiteralValue::Duration(next_dur));
                }
            }
            (InspectorField::SceneShakeInterval, PropertyEdit::DurationUnit(next_unit)) => {
                if let SceneActionCommand::StartShake { interval, .. } = cmd {
                    let (mag, cur_unit) = parse_duration_expr(&interval.to_hks())
                        .unwrap_or_else(|| ("40".into(), DurationUnit::Ms));
                    let next_mag = if cur_unit != *next_unit {
                        convert_duration_unit(&mag, *next_unit)
                    } else {
                        mag
                    };
                    *interval = ValueExpr::Literal(LiteralValue::Duration(format_duration_expr(
                        &next_mag, *next_unit,
                    )));
                }
            }
            _ => return ApplyOutcome::NoOp,
        },
        Operation::System(cmd) => match (&key, &edit) {
            (InspectorField::SystemAction, PropertyEdit::Select(act)) => {
                *cmd = match act.as_str() {
                    "log" => SystemCommand::Log(ValueExpr::string("checkpoint")),
                    "adjustSetting" => SystemCommand::AdjustSetting {
                        name: ValueExpr::string("masterVolume"),
                        delta: ValueExpr::Literal(LiteralValue::Float("0.1".into())),
                    },
                    "randomInt" => SystemCommand::RandomInt {
                        min: ValueExpr::Literal(LiteralValue::Int("0".into())),
                        max: ValueExpr::Literal(LiteralValue::Int("10".into())),
                    },
                    "screenEffects" => SystemCommand::ScreenEffects,
                    "exit" => SystemCommand::Exit,
                    _ => return ApplyOutcome::NoOp,
                };
                structural = true;
            }
            (InspectorField::SystemArgA, PropertyEdit::Text(raw)) => match cmd {
                SystemCommand::Log(msg) => {
                    if msg.as_str_literal().is_some() {
                        *msg = ValueExpr::string(raw);
                    } else {
                        if let Err(v) = validate_hks_expr_draft(raw) {
                            state
                                .invalid_drafts
                                .insert(InspectorField::SystemArgA, (raw.clone(), v));
                            return ApplyOutcome::ValidationOnly;
                        }
                        state.invalid_drafts.remove(&InspectorField::SystemArgA);
                        *msg = parse_snippet_value(raw, project);
                    }
                }
                SystemCommand::AdjustSetting { name, .. } => {
                    *name = ValueExpr::string(raw);
                }
                SystemCommand::RandomInt { min, .. } => {
                    let v = validate_number_raw(raw, false, None, None);
                    if v != ValidationState::Valid {
                        state
                            .invalid_drafts
                            .insert(InspectorField::SystemArgA, (raw.clone(), v));
                        return ApplyOutcome::ValidationOnly;
                    }
                    state.invalid_drafts.remove(&InspectorField::SystemArgA);
                    *min = ValueExpr::Literal(LiteralValue::Int(raw.trim().into()));
                }
                _ => return ApplyOutcome::NoOp,
            },
            (InspectorField::SystemArgB, PropertyEdit::Text(raw)) => match cmd {
                SystemCommand::AdjustSetting { delta, .. } => {
                    let v = validate_number_raw(raw, true, None, None);
                    if v != ValidationState::Valid {
                        state
                            .invalid_drafts
                            .insert(InspectorField::SystemArgB, (raw.clone(), v));
                        return ApplyOutcome::ValidationOnly;
                    }
                    state.invalid_drafts.remove(&InspectorField::SystemArgB);
                    *delta = ValueExpr::Literal(LiteralValue::Float(raw.trim().into()));
                }
                SystemCommand::RandomInt { max, .. } => {
                    let v = validate_number_raw(raw, false, None, None);
                    if v != ValidationState::Valid {
                        state
                            .invalid_drafts
                            .insert(InspectorField::SystemArgB, (raw.clone(), v));
                        return ApplyOutcome::ValidationOnly;
                    }
                    state.invalid_drafts.remove(&InspectorField::SystemArgB);
                    *max = ValueExpr::Literal(LiteralValue::Int(raw.trim().into()));
                }
                _ => return ApplyOutcome::NoOp,
            },
            _ => return ApplyOutcome::NoOp,
        },
        Operation::ProjectFn(f) => match (&key, &edit) {
            (InspectorField::ProjectFnTarget, PropertyEdit::Select(target_name)) => {
                if let Some(switched) = build_switched_project_fn(target_name, Some(f), project) {
                    new_inv.operation = Operation::ProjectFn(switched.0);
                    new_inv.execution = switched.1;
                    if !new_inv.can_await() {
                        new_inv.completion = CompletionMode::Direct;
                    }
                    state.reset_command_transient_state();
                    structural = true;
                } else {
                    return ApplyOutcome::NoOp;
                }
            }
            (InspectorField::ProjectFnParam(idx), _) => {
                let Some(param_sig) = f.params.get(*idx).cloned() else {
                    return ApplyOutcome::NoOp;
                };
                let str_ty = TypeRef("String".into());
                while f.args.len() <= *idx {
                    let p_ty = f
                        .params
                        .get(f.args.len())
                        .map(|p| &p.ty)
                        .unwrap_or(&str_ty);
                    f.args.push(CallArg::positional(default_typed_value_expr(p_ty)));
                }
                let old_arg = f.args[*idx].value.clone();
                match apply_typed_arg_edit(&key, &param_sig.ty, &old_arg, &edit, state, project) {
                    Ok((next_val, mode_changed)) => {
                        f.args[*idx].value = next_val;
                        structural = mode_changed;
                    }
                    Err(out) => return out,
                }
            }
            _ => return ApplyOutcome::NoOp,
        },
        Operation::Dynamic(_) => match (&key, &edit) {
            (InspectorField::DynamicSwitchToProjectFn, PropertyEdit::Select(target_name)) => {
                if let Some(switched) = build_switched_project_fn(target_name, None, project) {
                    new_inv.operation = Operation::ProjectFn(switched.0);
                    new_inv.execution = switched.1;
                    state.reset_command_transient_state();
                    structural = true;
                } else {
                    return ApplyOutcome::NoOp;
                }
            }
            (InspectorField::DynamicRawCall, PropertyEdit::Text(raw)) => {
                if let Err(v) = validate_hks_expr_draft(raw) {
                    state
                        .invalid_drafts
                        .insert(InspectorField::DynamicRawCall, (raw.clone(), v));
                    return ApplyOutcome::ValidationOnly;
                }
                state.invalid_drafts.remove(&InspectorField::DynamicRawCall);
                let mut full = old_inv
                    .binding
                    .as_ref()
                    .map(ResultBinding::to_hks_prefix)
                    .unwrap_or_default();
                full.push_str(raw.trim());
                if old_inv.completion == CompletionMode::Await && !raw.trim().ends_with(".await()")
                {
                    full.push_str(".await()");
                }
                if replace_current_statement_hks(project, full) {
                    refresh_drafts_after_patch(state, project);
                    return ApplyOutcome::AppliedInPlace;
                }
                return ApplyOutcome::NoOp;
            }
            _ => return ApplyOutcome::NoOp,
        },
        Operation::Catalog(cat) => {
            if let InspectorField::CatalogArg(idx) = &key {
                let entry = crate::model::authoring::engine_catalog().operation(cat.operation);
                let param_ty = entry
                    .and_then(|e| e.signature.params.get(*idx))
                    .map(|p| p.ty.clone())
                    .unwrap_or_else(|| TypeRef("Any".into()));
                while cat.args.len() <= *idx {
                    cat.args
                        .push(CallArg::positional(default_typed_value_expr(&param_ty)));
                }
                let old_arg = cat.args[*idx].value.clone();
                match apply_typed_arg_edit(&key, &param_ty, &old_arg, &edit, state, project) {
                    Ok((next_val, mode_changed)) => {
                        cat.args[*idx].value = next_val;
                        structural = mode_changed;
                    }
                    Err(out) => return out,
                }
            } else {
                return ApplyOutcome::NoOp;
            }
        }
        Operation::Fluent(_) => return ApplyOutcome::NoOp,
    }

    commit_semantic_statement(
        &SemanticStatement::Invoke(old_inv.clone()),
        &SemanticStatement::Invoke(new_inv),
        structural,
        state,
        project,
    )
}

fn build_switched_project_fn(
    target_name: &str,
    prev: Option<&ProjectFnCall>,
    project: &EditorProject,
) -> Option<(ProjectFnCall, ExecutionContract)> {
    let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
    let mut index = AuthoringIndex::default();
    if !project.authoring_index.functions.declarations.is_empty() {
        index = project.authoring_index.clone();
    }
    index.sync_project(project);
    let entry = index
        .functions
        .resolve_project_call(active_script, target_name)
        .or_else(|| index.functions.resolve_global_export(target_name))?;
    let args = entry
        .params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if i == 0
                && let Some(prev_fn) = prev
                && prev_fn.params.first().map(|pp| &pp.ty) == Some(&p.ty)
                && let Some(existing) = prev_fn.args.first()
            {
                return CallArg::positional(existing.value.clone());
            }
            CallArg::positional(default_typed_value_expr(&p.ty))
        })
        .collect();
    Some((
        ProjectFnCall {
            callee: target_name.to_string(),
            definition_path: entry.path.clone(),
            definition_line: entry.line,
            params: entry.params.clone(),
            return_type: entry.return_type.clone(),
            type_arguments: Vec::new(),
            args,
        },
        entry.execution.clone(),
    ))
}

fn update_duration_string(slot: &mut String, edit: &PropertyEdit) -> Result<bool, ValidationState> {
    match edit {
        PropertyEdit::Text(raw) => {
            if raw.trim().is_empty() {
                let changed = !slot.is_empty();
                slot.clear();
                return Ok(changed);
            }
            if let Some((mag, _)) = parse_duration_expr(raw) {
                let v = validate_number_raw(&mag, true, Some(0.0), None);
                if v != ValidationState::Valid {
                    return Err(v);
                }
                let changed = *slot != raw.trim();
                *slot = raw.trim().to_string();
                return Ok(changed);
            }
            let v = validate_number_raw(raw, true, Some(0.0), None);
            if v != ValidationState::Valid {
                return Err(v);
            }
            let unit = parse_duration_expr(slot)
                .map(|(_, u)| u)
                .unwrap_or(DurationUnit::Sec);
            let next = format_duration_expr(raw.trim(), unit);
            let changed = *slot != next;
            *slot = next;
            Ok(changed)
        }
        PropertyEdit::DurationUnit(next_unit) => {
            let (mag, cur_unit) =
                parse_duration_expr(slot).unwrap_or_else(|| ("0.5".into(), DurationUnit::Sec));
            let next_mag = if cur_unit != *next_unit {
                convert_duration_unit(&mag, *next_unit)
            } else {
                mag
            };
            let next = format_duration_expr(&next_mag, *next_unit);
            let changed = *slot != next;
            *slot = next;
            Ok(changed)
        }
        _ => Ok(false),
    }
}

fn apply_rgba_edit_with_mask(
    spec: RgbaChannelSpec,
    args: &mut Vec<String>,
    rgba: [f32; 4],
    requested_mask: u8,
) -> bool {
    let writable_mask = rgba_writable_channel_mask(spec, args);
    let effective_mask = requested_mask & writable_mask;
    if effective_mask == 0 {
        return false;
    }
    let count = if spec.has_alpha { 4 } else { 3 };
    let mut changed = false;
    for i in 0..count {
        if (effective_mask & (1u8 << i)) == 0 {
            continue;
        }
        let slot_idx = spec.start_arg + i;
        while args.len() <= slot_idx {
            args.push(format_rgba_channel(1.0, spec.is_byte_range));
        }
        let next = format_rgba_channel(rgba[i], spec.is_byte_range);
        if args[slot_idx] != next {
            args[slot_idx] = next;
            changed = true;
        }
    }
    changed
}

fn apply_fluent_slot_edit(
    project: Option<&EditorProject>,
    receiver_type: Option<&str>,
    callee_or_method: &str,
    args: &mut Vec<String>,
    arg_index: usize,
    key: &InspectorField,
    edit: &PropertyEdit,
    state: &mut InspectorState,
) -> Result<bool, ApplyOutcome> {
    if let Some(spec) =
        rgba_channel_spec_with_context(project, receiver_type, callee_or_method, args)
        && arg_index == spec.start_arg
    {
        match edit {
            PropertyEdit::RgbaChannel { index, text } => {
                let writable_mask = rgba_writable_channel_mask(spec, args);
                if *index >= 4 || (writable_mask & (1u8 << *index)) == 0 {
                    return Ok(false);
                }
                let v = validate_number_raw(
                    text,
                    !spec.is_byte_range,
                    Some(0.0),
                    Some(if spec.is_byte_range { 255.0 } else { 1.0 }),
                );
                if v != ValidationState::Valid {
                    state.invalid_drafts.insert(key.clone(), (text.clone(), v));
                    return Err(ApplyOutcome::ValidationOnly);
                }
                state.invalid_drafts.remove(key);
                let slot_idx = spec.start_arg + *index;
                while args.len() <= slot_idx {
                    args.push(format_rgba_channel(1.0, spec.is_byte_range));
                }
                let next = text.trim().to_string();
                let changed = args[slot_idx] != next;
                args[slot_idx] = next;
                return Ok(changed);
            }
            PropertyEdit::QuickPick(hex) => {
                if let Some(rgba) = parse_hex_preset(hex) {
                    state.invalid_drafts.remove(key);
                    return Ok(apply_rgba_edit_with_mask(
                        spec,
                        args,
                        rgba,
                        RGBA_CHANNEL_MASK_RGBA,
                    ));
                }
            }
            PropertyEdit::Text(raw) if raw.trim_start().starts_with('#') => {
                if let Some(rgba) = parse_hex_preset(raw) {
                    state.invalid_drafts.remove(key);
                    return Ok(apply_rgba_edit_with_mask(
                        spec,
                        args,
                        rgba,
                        RGBA_CHANNEL_MASK_RGBA,
                    ));
                }
            }
            PropertyEdit::RgbaPreset(rgba) => {
                state.invalid_drafts.remove(key);
                return Ok(apply_rgba_edit_with_mask(
                    spec,
                    args,
                    *rgba,
                    RGBA_CHANNEL_MASK_RGBA,
                ));
            }
            PropertyEdit::RgbaMasked { rgba, changed_mask } => {
                state.invalid_drafts.remove(key);
                return Ok(apply_rgba_edit_with_mask(spec, args, *rgba, *changed_mask));
            }
            _ => {}
        }
    }

    while args.len() <= arg_index {
        args.push(String::new());
    }
    let slot = &mut args[arg_index];
    match edit {
        PropertyEdit::PointKind(next_kind) => {
            let (_, x, y) =
                parse_point_expr(slot).unwrap_or((PointKind::Pos, "0".into(), "0".into()));
            let next = format_point_expr(*next_kind, &x, &y);
            let changed = *slot != next;
            *slot = next;
            state.invalid_drafts.remove(key);
            Ok(changed)
        }
        PropertyEdit::PointAxis { is_y, text } => {
            let v = validate_number_raw(text, true, None, None);
            if v != ValidationState::Valid {
                state.invalid_drafts.insert(key.clone(), (text.clone(), v));
                return Err(ApplyOutcome::ValidationOnly);
            }
            state.invalid_drafts.remove(key);
            let (kind, mut x, mut y) =
                parse_point_expr(slot).unwrap_or((PointKind::Pos, "0".into(), "0".into()));
            if *is_y {
                y = text.trim().to_string();
            } else {
                x = text.trim().to_string();
            }
            let next = format_point_expr(kind, &x, &y);
            let changed = *slot != next;
            *slot = next;
            Ok(changed)
        }
        PropertyEdit::DurationUnit(_) => match update_duration_string(slot, edit) {
            Ok(changed) => {
                state.invalid_drafts.remove(key);
                Ok(changed)
            }
            Err(v) => {
                state.invalid_drafts.insert(key.clone(), (slot.clone(), v));
                Err(ApplyOutcome::ValidationOnly)
            }
        },
        PropertyEdit::Bool(b) => {
            state.invalid_drafts.remove(key);
            let next = b.to_string();
            let changed = *slot != next;
            *slot = next;
            Ok(changed)
        }
        PropertyEdit::Select(s) | PropertyEdit::QuickPick(s) => {
            state.invalid_drafts.remove(key);
            let changed = *slot != *s;
            *slot = s.clone();
            Ok(changed)
        }
        PropertyEdit::Text(raw) => {
            if parse_duration_expr(slot).is_some() {
                match update_duration_string(slot, edit) {
                    Ok(changed) => {
                        state.invalid_drafts.remove(key);
                        return Ok(changed);
                    }
                    Err(v) => {
                        state.invalid_drafts.insert(key.clone(), (raw.clone(), v));
                        return Err(ApplyOutcome::ValidationOnly);
                    }
                }
            }
            let trimmed = raw.trim();
            if !trimmed.is_empty()
                && looks_like_numeric_literal_draft(trimmed)
                && let Some(v) = validate_against_schema_bounds(
                    project,
                    receiver_type,
                    callee_or_method,
                    arg_index,
                    trimmed,
                )
            {
                state.invalid_drafts.insert(key.clone(), (raw.clone(), v));
                return Err(ApplyOutcome::ValidationOnly);
            }
            if let Err(v) = validate_hks_expr_draft(raw) {
                state.invalid_drafts.insert(key.clone(), (raw.clone(), v));
                return Err(ApplyOutcome::ValidationOnly);
            }
            state.invalid_drafts.remove(key);
            let changed = *slot != *raw;
            *slot = raw.clone();
            Ok(changed)
        }
        _ => Ok(false),
    }
}

fn apply_tier1_draft_edit(
    key: InspectorField,
    edit: PropertyEdit,
    state: &mut InspectorState,
    project: &mut EditorProject,
) -> ApplyOutcome {
    let Some(mut draft) = state.draft.clone() else {
        return ApplyOutcome::NoOp;
    };
    let mut structural = false;
    let mut changed = false;

    match (&mut draft, &key, &edit) {
        (CommandFields::Comment { text }, InspectorField::CommentText, PropertyEdit::Text(v)) => {
            if *text != *v {
                *text = v.clone();
                changed = true;
            }
        }
        (
            CommandFields::Dialogue {
                mode,
                speaker,
                speaker_is_ident,
                language,
                ..
            },
            InspectorField::DialogueMode,
            PropertyEdit::Select(id),
        ) => {
            if let Some(next_mode) = parse_dialogue_mode_id(id)
                && *mode != next_mode
            {
                *mode = next_mode;
                if next_mode.is_actor_chain() {
                    *speaker_is_ident = true;
                    if speaker.trim().is_empty() {
                        *speaker = "actor.pose(\"smile\")".into();
                    }
                } else if next_mode.has_reading() && language.trim().is_empty() {
                    *language = "ja".into();
                }
                changed = true;
                structural = true;
            }
        }
        (
            CommandFields::Dialogue { speaker, .. },
            InspectorField::DialogueSpeaker | InspectorField::DialogueSpeakerPicker,
            PropertyEdit::Text(v) | PropertyEdit::QuickPick(v) | PropertyEdit::Select(v),
        ) => {
            if *speaker != *v {
                *speaker = v.clone();
                changed = true;
            }
        }
        (
            CommandFields::Dialogue {
                speaker_is_ident, ..
            },
            InspectorField::DialogueSpeakerKind,
            PropertyEdit::Select(id),
        ) => {
            let next_ident = id == "ident";
            if *speaker_is_ident != next_ident {
                *speaker_is_ident = next_ident;
                changed = true;
            }
        }
        (CommandFields::Dialogue { text, .. }, InspectorField::DialogueText, PropertyEdit::Text(v)) => {
            if *text != *v {
                *text = v.clone();
                changed = true;
            }
        }
        (
            CommandFields::Dialogue { reading, .. },
            InspectorField::DialogueReading,
            PropertyEdit::Text(v),
        ) => {
            if *reading != *v {
                *reading = v.clone();
                changed = true;
            }
        }
        (
            CommandFields::Dialogue { language, .. },
            InspectorField::DialogueLanguage,
            PropertyEdit::Text(v) | PropertyEdit::QuickPick(v),
        ) => {
            if *language != *v {
                *language = v.clone();
                changed = true;
            }
        }
        (
            CommandFields::Dialogue {
                reading_summary, ..
            },
            InspectorField::DialogueSummary,
            PropertyEdit::Text(v),
        ) => {
            if *reading_summary != *v {
                *reading_summary = v.clone();
                changed = true;
            }
        }
        (
            CommandFields::Background { asset, .. },
            InspectorField::BackgroundAsset | InspectorField::BackgroundAssetPicker,
            PropertyEdit::Text(v) | PropertyEdit::QuickPick(v) | PropertyEdit::Select(v),
        ) => {
            if *asset != *v {
                *asset = v.clone();
                changed = true;
            }
        }
        (
            CommandFields::Background { frame, .. },
            InspectorField::BackgroundFraming,
            PropertyEdit::Select(id),
        ) => {
            let next_frame = match id.as_str() {
                "fit" => "",
                "cover" => "50, 50, 1.125, 0, 1",
                _ => frame.as_str(),
            };
            if frame != next_frame {
                *frame = next_frame.to_string();
                changed = true;
            }
        }
        (CommandFields::Background { frame, .. }, InspectorField::BackgroundFrame, PropertyEdit::Text(v)) => {
            if *frame != *v {
                *frame = v.clone();
                changed = true;
            }
        }
        (
            CommandFields::Background { transition, .. },
            InspectorField::BackgroundTransition | InspectorField::BackgroundTransitionPicker,
            PropertyEdit::Text(v) | PropertyEdit::Select(v),
        ) => {
            if *transition != *v {
                *transition = v.clone();
                changed = true;
            }
        }
        (CommandFields::Background { duration, .. }, InspectorField::BackgroundDuration, _) => {
            match update_duration_string(duration, &edit) {
                Ok(c) => {
                    state.invalid_drafts.remove(&key);
                    changed = c;
                }
                Err(v) => {
                    if let PropertyEdit::Text(raw) = edit {
                        state.invalid_drafts.insert(key, (raw, v));
                    }
                    return ApplyOutcome::ValidationOnly;
                }
            }
        }
        (
            CommandFields::Background { awaited, .. },
            InspectorField::BackgroundAwait,
            PropertyEdit::Bool(b),
        ) => {
            if *awaited != *b {
                *awaited = *b;
                changed = true;
            }
        }
        (
            CommandFields::Character { name, .. },
            InspectorField::CharacterName | InspectorField::CharacterNamePicker,
            PropertyEdit::Text(v) | PropertyEdit::QuickPick(v) | PropertyEdit::Select(v),
        ) => {
            if *name != *v {
                *name = v.clone();
                changed = true;
            }
        }
        (
            CommandFields::Character { visibility, .. },
            InspectorField::CharacterVisibility,
            PropertyEdit::Select(id),
        ) => {
            let next_vis = match id.as_str() {
                "show" => "show",
                "hide" => "hide",
                _ => "",
            };
            if visibility != next_vis {
                *visibility = next_vis.to_string();
                changed = true;
            }
        }
        (CommandFields::Character { pose, .. }, InspectorField::CharacterPose, PropertyEdit::Text(v)) => {
            if *pose != *v {
                *pose = v.clone();
                changed = true;
            }
        }
        (
            CommandFields::Character { slot, .. },
            InspectorField::CharacterPosition,
            PropertyEdit::QuickPick(v),
        ) => {
            if !super::schema::is_static_compact_position_draft(slot) {
                return ApplyOutcome::NoOp;
            }
            if *slot != *v {
                *slot = v.clone();
                changed = true;
            }
        }
        (
            CommandFields::Character { slot, .. },
            InspectorField::CharacterPosition,
            PropertyEdit::Text(v),
        ) => {
            if *slot != *v {
                *slot = v.clone();
                changed = true;
            }
        }
        (CommandFields::Character { duration, .. }, InspectorField::CharacterDuration, _) => {
            match update_duration_string(duration, &edit) {
                Ok(c) => {
                    state.invalid_drafts.remove(&key);
                    changed = c;
                }
                Err(v) => {
                    if let PropertyEdit::Text(raw) = edit {
                        state.invalid_drafts.insert(key, (raw, v));
                    }
                    return ApplyOutcome::ValidationOnly;
                }
            }
        }
        (
            CommandFields::Character { awaited, .. },
            InspectorField::CharacterAwait,
            PropertyEdit::Bool(b),
        ) => {
            if *awaited != *b {
                *awaited = *b;
                changed = true;
            }
        }
        (
            CommandFields::Audio {
                kind,
                duration,
                looped,
                ..
            },
            InspectorField::AudioKind,
            PropertyEdit::Select(id),
        ) => {
            if kind != id {
                if id == "voice" {
                    duration.clear();
                    *looped = None;
                }
                *kind = id.clone();
                changed = true;
                structural = true;
            }
        }
        (
            CommandFields::Audio { track, .. },
            InspectorField::AudioTrack | InspectorField::AudioTrackPicker,
            PropertyEdit::Text(v) | PropertyEdit::QuickPick(v) | PropertyEdit::Select(v),
        ) => {
            if *track != *v {
                *track = v.clone();
                changed = true;
            }
        }
        (CommandFields::Audio { channel, .. }, InspectorField::AudioChannel, PropertyEdit::Text(v)) => {
            if *channel != *v {
                *channel = v.clone();
                changed = true;
            }
        }
        (CommandFields::Audio { volume, .. }, InspectorField::AudioVolume, PropertyEdit::Text(v)) => {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                if looks_like_numeric_literal_draft(trimmed) {
                    let num_v = validate_number_raw(trimmed, true, Some(0.0), Some(2.0));
                    if num_v != ValidationState::Valid {
                        state.invalid_drafts.insert(key, (v.clone(), num_v));
                        return ApplyOutcome::ValidationOnly;
                    }
                } else if let Err(val_err) = validate_hks_expr_draft(v) {
                    state.invalid_drafts.insert(key, (v.clone(), val_err));
                    return ApplyOutcome::ValidationOnly;
                }
            }
            state.invalid_drafts.remove(&key);
            if *volume != *v {
                *volume = v.clone();
                changed = true;
            }
        }
        (CommandFields::Audio { duration, .. }, InspectorField::AudioDuration, _) => {
            match update_duration_string(duration, &edit) {
                Ok(c) => {
                    state.invalid_drafts.remove(&key);
                    changed = c;
                }
                Err(v) => {
                    if let PropertyEdit::Text(raw) = edit {
                        state.invalid_drafts.insert(key, (raw, v));
                    }
                    return ApplyOutcome::ValidationOnly;
                }
            }
        }
        (
            CommandFields::Audio {
                kind,
                channel,
                looped,
                ..
            },
            InspectorField::AudioLooped,
            PropertyEdit::Select(id),
        ) => {
            let next_loop = match id.as_str() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            };
            if *looped != next_loop {
                *looped = next_loop;
                if next_loop.is_some() && kind == "sfx" && channel.trim().is_empty() {
                    *channel = "se1".into();
                }
                changed = true;
            }
        }
        (CommandFields::Audio { awaited, .. }, InspectorField::AudioAwait, PropertyEdit::Bool(b)) => {
            if *awaited != *b {
                *awaited = *b;
                changed = true;
            }
        }
        (
            CommandFields::AudioStop {
                action,
                channel,
                duration,
                awaited,
            },
            InspectorField::AudioStopAction,
            PropertyEdit::Select(id),
        ) => {
            if let Some(next_act) = parse_audio_stop_action_id(id)
                && *action != next_act
            {
                *action = next_act;
                if next_act.uses_channel() && channel.trim().is_empty() {
                    *channel = "se1".into();
                }
                if !next_act.supports_fade_and_await() {
                    duration.clear();
                    *awaited = false;
                }
                changed = true;
                structural = true;
            }
        }
        (
            CommandFields::AudioStop { channel, .. },
            InspectorField::AudioStopChannel,
            PropertyEdit::Text(v),
        ) => {
            if *channel != *v {
                *channel = v.clone();
                changed = true;
            }
        }
        (CommandFields::AudioStop { duration, .. }, InspectorField::AudioStopDuration, _) => {
            match update_duration_string(duration, &edit) {
                Ok(c) => {
                    state.invalid_drafts.remove(&key);
                    changed = c;
                }
                Err(v) => {
                    if let PropertyEdit::Text(raw) = edit {
                        state.invalid_drafts.insert(key, (raw, v));
                    }
                    return ApplyOutcome::ValidationOnly;
                }
            }
        }
        (
            CommandFields::AudioStop { awaited, .. },
            InspectorField::AudioStopAwait,
            PropertyEdit::Bool(b),
        ) => {
            if *awaited != *b {
                *awaited = *b;
                changed = true;
            }
        }
        (
            CommandFields::Choice {
                prompt,
                prompt_is_expr,
                prompt_span,
                has_dynamic_prompt_branch,
            },
            InspectorField::ChoicePrompt,
            PropertyEdit::Text(v),
        ) => {
            if *has_dynamic_prompt_branch && prompt_span.is_none() {
                return ApplyOutcome::ValidationOnly;
            }
            if *prompt_is_expr {
                if !v.trim().is_empty()
                    && let Err(val_err) = validate_hks_expr_draft(v)
                {
                    state.invalid_drafts.insert(key, (v.clone(), val_err));
                    return ApplyOutcome::ValidationOnly;
                }
                state.invalid_drafts.remove(&key);
                if v.trim().is_empty() {
                    *prompt_is_expr = false;
                }
            }
            if *prompt != *v {
                *prompt = v.clone();
                changed = true;
            }
        }
        (
            CommandFields::ChoiceOption { label, .. },
            InspectorField::ChoiceOptionLabel,
            PropertyEdit::Text(v),
        ) => {
            if *label != *v {
                *label = v.clone();
                changed = true;
            }
        }
        (
            CommandFields::ChoiceOption { enable, .. },
            InspectorField::ChoiceOptionEnable,
            PropertyEdit::Text(v),
        ) => {
            if !v.trim().is_empty()
                && let Err(val_err) = validate_hks_expr_draft(v)
            {
                state.invalid_drafts.insert(key, (v.clone(), val_err));
                return ApplyOutcome::ValidationOnly;
            }
            state.invalid_drafts.remove(&key);
            if *enable != *v {
                *enable = v.clone();
                changed = true;
            }
        }
        (
            CommandFields::ChoiceOption { params, .. },
            InspectorField::ChoiceOptionParams,
            PropertyEdit::Text(v) | PropertyEdit::QuickPick(v),
        ) => {
            if !v.trim().is_empty()
                && let Err(val_err) = validate_hks_expr_draft(v)
            {
                state.invalid_drafts.insert(key, (v.clone(), val_err));
                return ApplyOutcome::ValidationOnly;
            }
            state.invalid_drafts.remove(&key);
            if *params != *v {
                *params = v.clone();
                changed = true;
            }
        }
        (
            CommandFields::If { condition, .. } | CommandFields::While { condition },
            InspectorField::ConditionRawExpr,
            PropertyEdit::Text(v),
        ) => {
            if let Err(val_err) = validate_hks_expr_draft(v) {
                state.invalid_drafts.insert(key, (v.clone(), val_err));
                return ApplyOutcome::ValidationOnly;
            }
            state.invalid_drafts.remove(&key);
            if *condition != *v {
                *condition = v.clone();
                state.condition_draft = None;
                changed = true;
            }
        }
        (CommandFields::Wait { duration, .. }, InspectorField::WaitDuration, _) => {
            match update_duration_string(duration, &edit) {
                Ok(c) => {
                    state.invalid_drafts.remove(&key);
                    changed = c;
                }
                Err(v) => {
                    if let PropertyEdit::Text(raw) = edit {
                        state.invalid_drafts.insert(key, (raw, v));
                    }
                    return ApplyOutcome::ValidationOnly;
                }
            }
        }
        (
            CommandFields::Wait { unscaled, .. },
            InspectorField::WaitUnscaled,
            PropertyEdit::Bool(b),
        ) => {
            if *unscaled != *b {
                *unscaled = *b;
                changed = true;
            }
        }
        (
            CommandFields::Wait { interruptible, .. },
            InspectorField::WaitInterruptible,
            PropertyEdit::Bool(b),
        ) => {
            if *interruptible != *b {
                *interruptible = *b;
                changed = true;
            }
        }
        (CommandFields::Wait { awaited, .. }, InspectorField::WaitAwait, PropertyEdit::Bool(b)) => {
            if *awaited != *b {
                *awaited = *b;
                changed = true;
            }
        }
        (
            CommandFields::Navigate { is_call, .. },
            InspectorField::NavigateIsCall,
            PropertyEdit::Bool(b),
        ) => {
            if *is_call != *b {
                *is_call = *b;
                changed = true;
                structural = true;
            }
        }
        (
            CommandFields::Navigate { target, .. },
            InspectorField::NavigateTarget | InspectorField::NavigateTargetPicker,
            PropertyEdit::Text(v) | PropertyEdit::QuickPick(v) | PropertyEdit::Select(v),
        ) => {
            if !v.trim().is_empty()
                && let Err(val_err) = validate_hks_expr_draft(v)
            {
                state.invalid_drafts.insert(key, (v.clone(), val_err));
                return ApplyOutcome::ValidationOnly;
            }
            state.invalid_drafts.remove(&key);
            if *target != *v {
                *target = v.clone();
                changed = true;
            }
        }
        (
            CommandFields::Navigate { reset, .. },
            InspectorField::NavigateOptions,
            PropertyEdit::Text(v) | PropertyEdit::QuickPick(v),
        ) => {
            if !v.trim().is_empty()
                && let Err(val_err) = validate_hks_expr_draft(v)
            {
                state.invalid_drafts.insert(key, (v.clone(), val_err));
                return ApplyOutcome::ValidationOnly;
            }
            state.invalid_drafts.remove(&key);
            if *reset != *v {
                *reset = v.clone();
                changed = true;
            }
        }
        (CommandFields::ScopedBlock(scoped), _, _) => match (scoped, &key, &edit) {
            (
                ScopedCommand::WithInput { patch },
                InspectorField::ScopedInputPatchPreset,
                PropertyEdit::QuickPick(expr),
            ) => {
                if let Some(next_patch) = parse_input_patch_expr(expr)
                    && *patch != next_patch
                {
                    *patch = next_patch;
                    changed = true;
                }
            }
            (
                ScopedCommand::WithInput { patch },
                InspectorField::ScopedInputPatchToggle(field),
                PropertyEdit::Select(sel),
            ) => {
                let val = match sel.as_str() {
                    "true" => Some(true),
                    "false" => Some(false),
                    _ => None,
                };
                if let Some(applied) =
                    try_apply_input_patch_via_session(true, *field, val, state, project)
                {
                    return if applied {
                        refresh_drafts_after_patch(state, project);
                        ApplyOutcome::AppliedInPlace
                    } else {
                        ApplyOutcome::NoOp
                    };
                }
                apply_input_patch_field(patch, *field, val);
                changed = true;
            }
            (
                ScopedCommand::WithUiRole { role, .. },
                InspectorField::ScopedUiRole,
                PropertyEdit::Text(v) | PropertyEdit::QuickPick(v),
            ) => {
                if let Err(val_err) = validate_hks_expr_draft(v) {
                    state.invalid_drafts.insert(key, (v.clone(), val_err));
                    return ApplyOutcome::ValidationOnly;
                }
                state.invalid_drafts.remove(&key);
                *role = parse_snippet_value(v, project);
                changed = true;
            }
            (
                ScopedCommand::WithUiRole { screen, .. },
                InspectorField::ScopedUiScreen | InspectorField::ScopedUiScreenPicker,
                PropertyEdit::Text(v) | PropertyEdit::QuickPick(v) | PropertyEdit::Select(v),
            ) => {
                if let Err(val_err) = validate_hks_expr_draft(v) {
                    state.invalid_drafts.insert(key, (v.clone(), val_err));
                    return ApplyOutcome::ValidationOnly;
                }
                state.invalid_drafts.remove(&key);
                *screen = parse_snippet_value(v, project);
                changed = true;
            }
            (
                ScopedCommand::Custom { args, .. },
                InspectorField::ScopedCustomArg(idx),
                PropertyEdit::Text(v),
            ) => {
                if let Err(val_err) = validate_hks_expr_draft(v) {
                    state.invalid_drafts.insert(key, (v.clone(), val_err));
                    return ApplyOutcome::ValidationOnly;
                }
                state.invalid_drafts.remove(&key);
                if let Some(slot) = args.get_mut(*idx) {
                    slot.value = parse_snippet_value(v, project);
                    changed = true;
                }
            }
            _ => return ApplyOutcome::NoOp,
        },
        (
            CommandFields::AsyncBlock {
                is_par,
                exec_mode,
                handle_name,
            },
            _,
            _,
        ) => match (&key, &edit) {
            (InspectorField::AsyncGroupKind, PropertyEdit::Select(id)) => {
                let next_par = id == "par";
                if *is_par != next_par {
                    *is_par = next_par;
                    changed = true;
                    structural = true;
                }
            }
            (InspectorField::AsyncTiming, PropertyEdit::Select(id)) => {
                let next_mode = match id.as_str() {
                    "bg" => AsyncExecMode::Background,
                    "handle" => {
                        if handle_name.trim().is_empty() {
                            *handle_name = "task_1".into();
                        }
                        AsyncExecMode::Handle
                    }
                    _ => AsyncExecMode::WaitHere,
                };
                if *exec_mode != next_mode {
                    *exec_mode = next_mode;
                    changed = true;
                    structural = true;
                }
            }
            (InspectorField::AsyncHandleName, PropertyEdit::Text(v)) => {
                let trimmed = v.trim();
                if trimmed.is_empty()
                    || !trimmed.chars().all(|c| c.is_alphanumeric() || c == '_')
                {
                    state
                        .invalid_drafts
                        .insert(key, (v.clone(), ValidationState::Incomplete));
                    return ApplyOutcome::ValidationOnly;
                }
                state.invalid_drafts.remove(&key);
                if handle_name != trimmed {
                    *handle_name = trimmed.to_string();
                    changed = true;
                }
            }
            _ => return ApplyOutcome::NoOp,
        },
        (CommandFields::AwaitTask { handle, is_cancel }, _, _) => match (&key, &edit) {
            (InspectorField::AwaitTaskMode, PropertyEdit::Select(id)) => {
                let next_cancel = id == "cancel";
                if *is_cancel != next_cancel {
                    *is_cancel = next_cancel;
                    changed = true;
                    structural = true;
                }
            }
            (
                InspectorField::AwaitTaskHandle | InspectorField::AwaitTaskTargetPicker,
                PropertyEdit::Text(v) | PropertyEdit::Select(v) | PropertyEdit::QuickPick(v),
            ) => {
                let trimmed = v.trim();
                if trimmed.is_empty() {
                    state
                        .invalid_drafts
                        .insert(key, (v.clone(), ValidationState::Incomplete));
                    return ApplyOutcome::ValidationOnly;
                }
                state.invalid_drafts.remove(&key);
                if handle != trimmed {
                    *handle = trimmed.to_string();
                    changed = true;
                }
            }
            _ => return ApplyOutcome::NoOp,
        },
        (CommandFields::FluentCall { .. }, _, _) => {
            match apply_fluent_draft_edit(&mut draft, &key, &edit, state, project) {
                Ok((c, s)) => {
                    changed = c;
                    structural = s;
                }
                Err(out) => return out,
            }
        }
        (CommandFields::Raw { code }, InspectorField::RawCode, PropertyEdit::Text(v)) => {
            if let Err(val_err) = validate_hks_stmt_draft(v) {
                state.invalid_drafts.insert(key, (v.clone(), val_err));
                return ApplyOutcome::ValidationOnly;
            }
            state.invalid_drafts.remove(&key);
            if *code != *v {
                *code = v.clone();
                changed = true;
            }
        }
        _ => return ApplyOutcome::NoOp,
    }

    if !changed {
        return ApplyOutcome::NoOp;
    }
    if project.apply_inspector_edit_and_save(draft) {
        refresh_drafts_after_patch(state, project);
        if structural {
            ApplyOutcome::AppliedStructural
        } else {
            ApplyOutcome::AppliedInPlace
        }
    } else {
        ApplyOutcome::NoOp
    }
}

fn apply_fluent_draft_edit(
    draft: &mut CommandFields,
    key: &InspectorField,
    edit: &PropertyEdit,
    state: &mut InspectorState,
    project: &EditorProject,
) -> Result<(bool, bool), ApplyOutcome> {
    if matches!(key, InspectorField::FluentFamily)
        && let PropertyEdit::Select(target) = edit
    {
        let is_var = matches!(
            draft,
            CommandFields::FluentCall {
                receiver_is_var: true,
                ..
            }
        );
        let c = switch_fluent_family_call(draft, target, is_var, project);
        return Ok((c, true));
    }

    let CommandFields::FluentCall {
        root_callee,
        receiver_is_var,
        builder_type,
        root_args,
        modifiers,
        handle_name,
    } = draft
    else {
        return Ok((false, false));
    };

    match (key, edit) {
        (
            InspectorField::FluentReceiverHandle,
            PropertyEdit::Select(h) | PropertyEdit::QuickPick(h) | PropertyEdit::Text(h),
        ) => {
            if root_callee != h {
                *root_callee = h.clone();
                return Ok((true, false));
            }
            Ok((false, false))
        }
        (
            InspectorField::FluentRootArg(idx) | InspectorField::FluentRootArgPicker(idx),
            _,
        ) => {
            let callee_copy = root_callee.clone();
            let c = apply_fluent_slot_edit(
                Some(project),
                None,
                &callee_copy,
                root_args,
                *idx,
                key,
                edit,
                state,
            )?;
            Ok((c, false))
        }
        (
            InspectorField::FluentModifierArg {
                mod_index,
                arg_index,
            }
            | InspectorField::FluentModifierArgPicker {
                mod_index,
                arg_index,
            },
            _,
        ) => {
            let Some(m) = modifiers.get(*mod_index) else {
                return Ok((false, false));
            };
            // 0-param modifier toggle off removes the modifier
            if m.args.is_empty() && matches!(edit, PropertyEdit::Bool(false)) {
                modifiers.remove(*mod_index);
                return Ok((true, true));
            }
            let mut cur_builder = builder_type.as_str();
            let schema = story_fluent_schema();
            for prev_mod in modifiers.iter().take(*mod_index) {
                if let Some(ms) = schema
                    .builder(cur_builder)
                    .and_then(|b| b.methods.iter().find(|entry| entry.name == prev_mod.method))
                {
                    cur_builder = ms.return_type.as_str();
                }
            }
            let receiver_for_mod = cur_builder.to_owned();
            let entry = &mut modifiers[*mod_index];
            let method_copy = entry.method.clone();
            let c = apply_fluent_slot_edit(
                Some(project),
                Some(&receiver_for_mod),
                &method_copy,
                &mut entry.args,
                *arg_index,
                key,
                edit,
                state,
            )?;
            Ok((c, false))
        }
        (InspectorField::FluentExclusiveGroup(group_key), PropertyEdit::Select(selected)) => {
            let schema = story_fluent_schema();
            let Some(builder) = schema.builder(builder_type) else {
                return Ok((false, false));
            };
            let group_methods: Vec<String> = builder
                .methods
                .iter()
                .filter(|m| {
                    matches!(
                        m.property.cardinality,
                        hiraku_engine::authoring::FluentCardinality::ExclusiveGroup(gk)
                            if gk == group_key.as_str()
                    )
                })
                .map(|m| m.name.clone())
                .collect();
            let replacement = if selected == "__default__" {
                None
            } else {
                builder
                    .methods
                    .iter()
                    .find(|m| m.name == *selected)
                    .map(|ms| {
                        let actor_hint = infer_actor_character_id(
                            project,
                            root_callee,
                            *receiver_is_var,
                            root_args,
                        );
                        FluentModifierCall {
                            method: ms.name.clone(),
                            args: default_fluent_method_args(ms, project, actor_hint.as_deref()),
                        }
                    })
            };
            set_fluent_exclusive_group_modifier(modifiers, &group_methods, replacement);
            Ok((true, true))
        }
        (InspectorField::CompletionAwait, PropertyEdit::Bool(awaited)) => {
            let has_await = modifiers.iter().any(|m| m.method == "await");
            if *awaited && !has_await {
                modifiers.push(FluentModifierCall {
                    method: "await".into(),
                    args: Vec::new(),
                });
                return Ok((true, true));
            } else if !*awaited && has_await {
                modifiers.retain(|m| m.method != "await");
                return Ok((true, true));
            }
            Ok((false, false))
        }
        (InspectorField::FluentHandleName, PropertyEdit::Text(h)) => {
            let trimmed = h.trim();
            if trimmed.is_empty() || !trimmed.chars().all(|c| c.is_alphanumeric() || c == '_') {
                state
                    .invalid_drafts
                    .insert(key.clone(), (h.clone(), ValidationState::Incomplete));
                return Err(ApplyOutcome::ValidationOnly);
            }
            state.invalid_drafts.remove(key);
            if handle_name != trimmed {
                *handle_name = trimmed.to_string();
                return Ok((true, false));
            }
            Ok((false, false))
        }
        _ => Ok((false, false)),
    }
}

pub(super) fn reconcile_inspector_form_in_place(
    commands: &mut Commands,
    q_form_root: &Query<Entity, With<InspectorFormRoot>>,
    q_preview: &mut Query<&mut Text, With<InspectorSourcePreview>>,
    state: &InspectorState,
    project: &EditorProject,
) {
    if let Ok(mut preview) = q_preview.single_mut()
        && let Some(item) = project.selected_command_item()
    {
        preview.0 = truncate_multiline(&item.raw_source, 8, 480);
    }
    let Ok(form_root) = q_form_root.single() else {
        return;
    };
    let Some(item) = project.selected_command_item() else {
        return;
    };
    let Some(draft) = state.draft.as_ref() else {
        return;
    };
    let (_header, form) = build_command_inspector_schema(
        item,
        draft,
        state.semantic_draft.as_ref(),
        state,
        project,
    );
    let form_gen = state.form_generation;
    commands.queue(move |world: &mut World| {
        if world.get_entity(form_root).is_ok() {
            mount_or_reconcile_property_form(world, form_root, form_gen, form);
        }
    });
}

fn inspector_transaction_id(selected_cmd: Option<usize>, key: &InspectorField) -> String {
    format!("inspector:{selected_cmd:?}:{key:?}")
}

pub(super) fn on_inspector_property_edited(
    ev: On<PropertyEdited<InspectorField>>,
    q_form_root: Query<Entity, With<InspectorFormRoot>>,
    mut q_preview: Query<&mut Text, With<InspectorSourcePreview>>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
    mut commands: Commands,
) {
    if ev.form_generation != state.form_generation {
        return;
    }
    let tx_target = project
        .active_tab
        .clone()
        .map(|path| (path, inspector_transaction_id(project.selected_command, &ev.key)));

    if ev.cancelled {
        state.invalid_drafts.remove(&ev.key);
        if let Some((ref path, ref tx_id)) = tx_target
            && project.is_edit_transaction_active(path, tx_id)
            && project.cancel_edit_transaction(path, tx_id)
        {
            refresh_drafts_after_patch(&mut state, &mut project);
        }
        state.last_revision = project.revision;
        reconcile_inspector_form_in_place(
            &mut commands,
            &q_form_root,
            &mut q_preview,
            &state,
            &project,
        );
        return;
    }

    let outcome = if !ev.committed {
        if let Some((ref path, ref tx_id)) = tx_target {
            project.begin_edit_transaction(path, tx_id);
        }
        apply_property_edit(ev.key.clone(), ev.edit.clone(), &mut state, &mut project)
    } else if let Some((ref path, ref tx_id)) = tx_target
        && project.is_edit_transaction_active(path, tx_id)
    {
        let out = apply_property_edit(ev.key.clone(), ev.edit.clone(), &mut state, &mut project);
        project.commit_edit_transaction(path, tx_id);
        out
    } else {
        project.commit_any_active_edit_transaction();
        apply_property_edit(ev.key.clone(), ev.edit.clone(), &mut state, &mut project)
    };

    match outcome {
        ApplyOutcome::NoOp => {}
        ApplyOutcome::ValidationOnly => {
            reconcile_inspector_form_in_place(
                &mut commands,
                &q_form_root,
                &mut q_preview,
                &state,
                &project,
            );
        }
        ApplyOutcome::AppliedInPlace => {
            // Keep focus & cursor inside active input without despawning InspectorBody.
            state.last_revision = project.revision;
            reconcile_inspector_form_in_place(
                &mut commands,
                &q_form_root,
                &mut q_preview,
                &state,
                &project,
            );
        }
        ApplyOutcome::AppliedStructural => {
            // Leave state.last_revision != project.revision so rebuild_inspector_on_change
            // refreshes header/extras while reconciling PropertyForm cleanly.
        }
    }
}

pub(super) fn apply_dropdown_selection(
    target: DropdownTarget,
    option_id: String,
    state: &mut InspectorState,
    project: &mut EditorProject,
    commands: &mut Commands,
) {
    match target {
        DropdownTarget::None => {}
        DropdownTarget::PropertyPicker { key, kind } => {
            let edit = match kind {
                PickerKind::ProfileKey | PickerKind::SaveSlot => PropertyEdit::Select(option_id),
                _ => PropertyEdit::Select(option_id),
            };
            let _ = apply_property_edit(key, edit, state, project);
        }
        DropdownTarget::CharacterQuickMotion | DropdownTarget::CharacterQuickPlay => {
            let is_play = matches!(target, DropdownTarget::CharacterQuickPlay);
            if let Some(draft) = state.draft.as_mut() {
                if let Some(expanded) = expand_compact_fluent_view(draft) {
                    *draft = expanded;
                }
                if let CommandFields::FluentCall { modifiers, .. } = draft {
                    let new_mod = if !is_play && option_id == "__stopMotion__" {
                        FluentModifierCall {
                            method: "stopMotion".into(),
                            args: Vec::new(),
                        }
                    } else {
                        FluentModifierCall {
                            method: if is_play { "play" } else { "motion" }.into(),
                            args: vec![option_id],
                        }
                    };
                    insert_fluent_modifier_smart(modifiers, new_mod, false);
                    if let Some(updated) = state.draft.clone() {
                        project.apply_inspector_edit_and_save(updated);
                        refresh_drafts_after_patch(state, project);
                    }
                }
            }
        }
        DropdownTarget::FluentModifierArg {
            mod_index,
            arg_index,
        } => {
            let _ = apply_property_edit(
                InspectorField::FluentModifierArg {
                    mod_index,
                    arg_index,
                },
                PropertyEdit::Select(option_id),
                state,
                project,
            );
        }
        DropdownTarget::AddFluentModifier { current_builder } => {
            let schema = story_fluent_schema();
            if let Some(builder) = schema.builder(&current_builder)
                && let Some(ms) = builder.methods.iter().find(|m| m.name == option_id)
                && let Some(draft) = state.draft.as_mut()
            {
                if !matches!(draft, CommandFields::FluentCall { .. })
                    && let Some(expanded) = expand_compact_fluent_view(draft)
                {
                    *draft = expanded;
                }
                if let CommandFields::FluentCall {
                    root_callee,
                    receiver_is_var,
                    root_args,
                    modifiers,
                    ..
                } = draft
                {
                    let actor_hint = infer_actor_character_id(
                        project,
                        root_callee,
                        *receiver_is_var,
                        root_args,
                    );
                    let default_args =
                        default_fluent_method_args(ms, project, actor_hint.as_deref());
                    insert_fluent_modifier_smart(
                        modifiers,
                        FluentModifierCall {
                            method: ms.name.clone(),
                            args: default_args,
                        },
                        ms.property.cardinality
                            == hiraku_engine::authoring::FluentCardinality::OrderedList,
                    );
                    if let Some(updated) = state.draft.clone() {
                        project.apply_inspector_edit_and_save(updated);
                        refresh_drafts_after_patch(state, project);
                    }
                }
            }
        }
        DropdownTarget::AddFluentListItem { method, .. } => {
            if let Some(CommandFields::FluentCall { modifiers, .. }) = state.draft.as_mut() {
                insert_fluent_modifier_smart(
                    modifiers,
                    FluentModifierCall {
                        method,
                        args: vec![option_id],
                    },
                    true,
                );
                if let Some(updated) = state.draft.clone() {
                    project.apply_inspector_edit_and_save(updated);
                    refresh_drafts_after_patch(state, project);
                }
            }
        }
        DropdownTarget::AwaitTaskTarget => {
            let _ = apply_property_edit(
                InspectorField::AwaitTaskHandle,
                PropertyEdit::Select(option_id),
                state,
                project,
            );
        }
        DropdownTarget::ConditionLhs { path } => {
            if let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    Some(condition.clone())
                }
                _ => None,
            }) {
                let mut tree = active_condition_tree(state, project, &cond_snapshot);
                if let Some(ConditionNode::Atom(atom)) = tree.node_mut(&path) {
                    atom.set_lhs_value(parse_snippet_value(&option_id, project));
                    commit_condition_tree_edit(state, project, tree, true);
                }
            }
        }
        DropdownTarget::ConditionOp { path } => {
            if let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    Some(condition.clone())
                }
                _ => None,
            }) {
                let mut tree = active_condition_tree(state, project, &cond_snapshot);
                if let Some(ConditionNode::Atom(atom)) = tree.node_mut(&path)
                    && let Some(next_op) =
                        ConditionOp::ALL.into_iter().find(|o| o.label() == option_id)
                {
                    let was_rhs = atom.op.takes_rhs();
                    atom.op = next_op;
                    atom.original = None;
                    if !was_rhs && next_op.takes_rhs() && atom.rhs.trim().is_empty() {
                        atom.set_rhs_value(Some(ValueExpr::Literal(LiteralValue::Bool(true))));
                    }
                    commit_condition_tree_edit(state, project, tree, true);
                }
            }
        }
        DropdownTarget::ConditionRhs { path } => {
            if let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    Some(condition.clone())
                }
                _ => None,
            }) {
                let mut tree = active_condition_tree(state, project, &cond_snapshot);
                if let Some(ConditionNode::Atom(atom)) = tree.node_mut(&path) {
                    atom.set_rhs_value(Some(parse_snippet_value(&option_id, project)));
                    commit_condition_tree_edit(state, project, tree, true);
                }
            }
        }
    }
    let _ = commands;
    let _ = format_input_patch_expr;
    let _ = serialize_condition_tree;
}

pub(super) fn on_add_choice_option_clicked(_: On<bevy::ui_widgets::Activate>, mut project: ResMut<EditorProject>) {
    project.add_option_to_selected_choice();
}

pub(super) fn on_add_option_dialogue_clicked(_: On<bevy::ui_widgets::Activate>, mut project: ResMut<EditorProject>) {
    project.insert_command_inside_selected_block(NewCommandPreset::Dialogue);
}

pub(super) fn on_add_option_goto_clicked(_: On<bevy::ui_widgets::Activate>, mut project: ResMut<EditorProject>) {
    project.insert_command_inside_selected_block(NewCommandPreset::Navigate);
}

pub(super) fn on_add_else_branch_clicked(_: On<bevy::ui_widgets::Activate>, mut project: ResMut<EditorProject>) {
    project.add_else_to_selected_if();
}

pub(super) fn on_add_scene_title_press(
    mut press: On<PointerPress>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    project.sync_authoring_index();
    let Some(SemanticStatement::Invoke(old_inv)) = state.semantic_draft.clone() else {
        return;
    };
    let mut new_inv = old_inv.clone();
    if let Operation::Story(StoryCommand::SceneTitles(val)) = &mut new_inv.operation {
        match val {
            ValueExpr::StringList(titles) => {
                titles.push(format!("Subtitle {}", titles.len() + 1));
            }
            _ => {
                *val = ValueExpr::StringList(vec!["Chapter 1".into()]);
            }
        }
        let _ = commit_semantic_statement(
            &SemanticStatement::Invoke(old_inv),
            &SemanticStatement::Invoke(new_inv),
            true,
            &mut state,
            &mut project,
        );
    }
    let _ = AddSceneTitleBtn;
}

pub(super) fn on_remove_scene_title_press(
    mut press: On<PointerPress>,
    q_btn: Query<&RemoveSceneTitleBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btn.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    project.sync_authoring_index();
    let Some(SemanticStatement::Invoke(old_inv)) = state.semantic_draft.clone() else {
        return;
    };
    let mut new_inv = old_inv.clone();
    if let Operation::Story(StoryCommand::SceneTitles(ValueExpr::StringList(titles))) =
        &mut new_inv.operation
        && btn.0 < titles.len()
    {
        titles.remove(btn.0);
        let _ = commit_semantic_statement(
            &SemanticStatement::Invoke(old_inv),
            &SemanticStatement::Invoke(new_inv),
            true,
            &mut state,
            &mut project,
        );
    }
}

#[cfg(test)]
mod scalar_and_color_tests {
    use super::*;
    use crate::model::ScriptDocument;
    use crate::ui::inspector::{InspectorBody, InspectorPlugin, InspectorScrollArea};
    use crate::ui::widgets::{
        ColorPanelChange, ColorPanelPopover, EditorWidgetsPlugin, OverlayStack, PetalsColorSwatch,
    };
    use bevy::clipboard::Clipboard;
    use bevy::text::{FontCx, LayoutCx};
    use bevy::ui_widgets::Activate;
    use bevy::window::RequestRedraw;

    fn project_with_script(source: &str) -> EditorProject {
        let mut project = EditorProject::load_embedded_demo();
        let path = "startup.hks".to_string();
        let mut doc = ScriptDocument::from_source(path.clone(), source.to_string(), false);
        doc.ensure_parsed();
        project.documents.insert(path.clone(), doc);
        project.open_tabs = vec![path.clone()];
        project.active_tab = Some(path);
        project.selected_command = Some(0);
        project.sync_authoring_index();
        project
    }

    #[test]
    fn color_panel_popover_updates_byte_and_float_hks_commands_with_escape_and_single_undo() {
        // 1. Byte-range 4-channel RGBA command (`bg("bg/default").tint(255, 255, 255, 255)`):
        //    Swatch click -> ColorPanelPopover -> multi-frame scrub -> Escape dismiss -> 1 Undo step!
        let initial_byte_src = "bg(\"bg/default\").tint(255, 255, 255, 255)\n";
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            EditorWidgetsPlugin,
            InspectorPlugin,
        ))
        .init_asset::<Font>()
        .insert_resource(project_with_script(initial_byte_src))
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<FontCx>()
        .init_resource::<LayoutCx>()
        .init_resource::<Clipboard>()
        .add_message::<RequestRedraw>();
        app.world_mut().register_component::<Window>();
        app.world_mut()
            .spawn((InspectorScrollArea, ScrollPosition::default()));
        app.world_mut().spawn((InspectorBody, Node::default()));

        app.update();

        let swatch = app
            .world_mut()
            .query_filtered::<Entity, With<PetalsColorSwatch>>()
            .single(app.world())
            .expect("Inspector ColorDrawer swatch mounted");

        app.world_mut().trigger(Activate { entity: swatch });
        app.world_mut().flush();
        assert_eq!(app.world().resource::<OverlayStack>().entries.len(), 1);

        let popover = *app
            .world_mut()
            .query::<&ColorPanelPopover>()
            .single(app.world())
            .expect("ColorPanelPopover mounted");

        // Scrub through 3 live preview frames (`committed: false`) then commit (`committed: true`).
        for preview_rgba in [
            [1.0, 0.8, 0.6, 1.0],
            [1.0, 0.6, 0.2, 0.9],
            [1.0, 128.0 / 255.0, 0.0, 191.0 / 255.0],
        ] {
            app.world_mut().trigger(ColorPanelChange {
                entity: popover.color_panel,
                rgba: preview_rgba,
                committed: false,
                ..Default::default()
            });
            app.update();
        }
        app.world_mut().trigger(ColorPanelChange {
            entity: popover.color_panel,
            rgba: [1.0, 128.0 / 255.0, 0.0, 191.0 / 255.0],
            committed: true,
            ..Default::default()
        });
        app.update();

        assert_eq!(
            app.world().resource::<EditorProject>().documents["startup.hks"].source,
            "bg(\"bg/default\").tint(255, 128, 0, 191)\n"
        );
        assert!(
            crate::model::snippet_tests::check_story(
                "startup.hks",
                &app.world().resource::<EditorProject>().documents["startup.hks"].source
            )
            .is_empty()
        );

        // Escape dismisses the Color Panel popover cleanly via OverlayStack.
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.reset_all();
            keys.press(KeyCode::Escape);
        }
        app.update();
        assert!(app.world().resource::<OverlayStack>().entries.is_empty());

        // Entire multi-frame scrub coalesced into ONE single Undo step!
        assert!(app.world_mut().resource_mut::<EditorProject>().undo_active());
        assert_eq!(
            app.world().resource::<EditorProject>().documents["startup.hks"].source,
            initial_byte_src
        );

        // 2. Byte-range `scene.tintPicture("p1", r, g, b, a)` (start_arg = 1, has_alpha = true).
        {
            let mut proj =
                project_with_script("scene.tintPicture(\"p1\", 255, 255, 255, 255)\n");
            let mut st = InspectorState {
                draft: proj.selected_command_item().map(|c| c.fields.clone()),
                ..default()
            };
            let out = apply_property_edit(
                InspectorField::FluentRootArg(1),
                PropertyEdit::RgbaPreset([0.0, 128.0 / 255.0, 1.0, 1.0]),
                &mut st,
                &mut proj,
            );
            assert_eq!(out, ApplyOutcome::AppliedInPlace);
            assert_eq!(
                proj.documents["startup.hks"].source,
                "scene.tintPicture(\"p1\", 0, 128, 255, 255)\n"
            );
        }

        // 3. Float-range 3-channel RGB `setLightColor("sun", r, g, b)` (is_byte_range = false, has_alpha = false).
        {
            let mut proj = project_with_script(
                "let st = scene.stage(\"room\")\nst.setLightColor(\"sun\", 1.0, 1.0, 1.0)\n",
            );
            proj.selected_command = Some(1);
            let mut st = InspectorState {
                draft: proj.selected_command_item().map(|c| c.fields.clone()),
                ..default()
            };
            let out = apply_property_edit(
                InspectorField::FluentModifierArg {
                    mod_index: 0,
                    arg_index: 1,
                },
                PropertyEdit::RgbaPreset([0.25, 0.5, 1.0, 0.35]),
                &mut st,
                &mut proj,
            );
            assert_eq!(out, ApplyOutcome::AppliedInPlace);
            assert_eq!(
                proj.documents["startup.hks"].source,
                "let st = scene.stage(\"room\")\nst.setLightColor(\"sun\", 0.25, 0.5, 1.0)\n",
                "3-channel float RGB must omit alpha and preserve string arg 0"
            );
        }

        // 4. Float-range 4-channel RGBA fluent `.surface(r, g, b, a)` & `.color(r, g, b, a)`.
        for method in ["surface", "color"] {
            let mut args = vec!["1.0".into(), "1.0".into(), "1.0".into(), "1.0".into()];
            let mut st = InspectorState::default();
            let changed = apply_fluent_slot_edit(
                None,
                None,
                method,
                &mut args,
                0,
                &InspectorField::FluentModifierArg {
                    mod_index: 0,
                    arg_index: 0,
                },
                &PropertyEdit::RgbaPreset([0.2, 0.4, 0.8, 0.9]),
                &mut st,
            )
            .expect("apply float RGBA preset");
            assert!(changed);
            assert_eq!(args, vec!["0.2", "0.4", "0.8", "0.9"]);
        }
    }

    #[test]
    fn inspector_scrub_at_undo_capacity_80_preserves_history_and_cancel_rolls_back() {
        use crate::model::project::MAX_DOCUMENT_UNDO_ENTRIES;
        use crate::ui::widgets::ColorPanelCancelled;

        let initial_src = "bg(\"bg/default\").tint(255, 255, 255, 255)\n";
        let mut proj = project_with_script(initial_src);
        {
            let doc = proj.documents.get_mut("startup.hks").unwrap();
            doc.undo_stack.clear();
            for i in 0..MAX_DOCUMENT_UNDO_ENTRIES {
                doc.undo_stack
                    .push(format!("bg(\"bg/default\").tint({i}, 0, 0, 255)\n"));
            }
            assert_eq!(doc.undo_stack.len(), 80);
        }

        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            EditorWidgetsPlugin,
            InspectorPlugin,
        ))
        .init_asset::<Font>()
        .insert_resource(proj)
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<FontCx>()
        .init_resource::<LayoutCx>()
        .init_resource::<Clipboard>()
        .add_message::<RequestRedraw>();
        app.world_mut().register_component::<Window>();
        app.world_mut()
            .spawn((InspectorScrollArea, ScrollPosition::default()));
        app.world_mut().spawn((InspectorBody, Node::default()));
        app.update();

        let swatch = app
            .world_mut()
            .query_filtered::<Entity, With<PetalsColorSwatch>>()
            .single(app.world())
            .expect("swatch mounted");
        app.world_mut().trigger(Activate { entity: swatch });
        app.world_mut().flush();
        let popover = *app
            .world_mut()
            .query::<&ColorPanelPopover>()
            .single(app.world())
            .expect("ColorPanelPopover mounted");

        // 1. Live scrub 10 frames then emit `ColorPanelCancelled` (§7.5):
        //    must roll back `.hks` source to `initial_src` with ZERO eviction from the 80 undo entries!
        for step in 1..=10 {
            app.world_mut().trigger(ColorPanelChange {
                entity: popover.color_panel,
                rgba: [step as f32 / 10.0, 0.2, 0.4, 1.0],
                committed: false,
                ..Default::default()
            });
            app.update();
        }
        assert_ne!(
            app.world().resource::<EditorProject>().documents["startup.hks"].source,
            initial_src
        );
        app.world_mut().trigger(ColorPanelCancelled {
            entity: popover.color_panel,
            restored_rgba: [1.0, 1.0, 1.0, 1.0],
        });
        app.update();
        {
            let doc = &app.world().resource::<EditorProject>().documents["startup.hks"];
            assert_eq!(doc.source, initial_src);
            assert_eq!(doc.undo_stack.len(), 80);
            assert_eq!(doc.undo_stack[0], "bg(\"bg/default\").tint(0, 0, 0, 255)\n");
        }

        // 2. Scrub 30 frames at capacity 80 then commit (§7.3):
        //    79 old entries (`1..=79`) + 1 pre-scrub base (`initial_src`) = 80 entries!
        for step in 1..=30 {
            let g = (step * 5) as f32 / 255.0;
            app.world_mut().trigger(ColorPanelChange {
                entity: popover.color_panel,
                rgba: [1.0, g, 0.0, 1.0],
                committed: false,
                ..Default::default()
            });
            app.update();
            let stack = &app.world().resource::<EditorProject>().documents["startup.hks"].undo_stack;
            assert_eq!(stack.len(), 80);
            assert_eq!(
                stack[0],
                "bg(\"bg/default\").tint(0, 0, 0, 255)\n",
                "step {step} must not evict old undo history mid-scrub"
            );
        }
        app.world_mut().trigger(ColorPanelChange {
            entity: popover.color_panel,
            rgba: [1.0, 150.0 / 255.0, 0.0, 1.0],
            committed: true,
            ..Default::default()
        });
        app.update();

        {
            let doc = &app.world().resource::<EditorProject>().documents["startup.hks"];
            assert_eq!(doc.source, "bg(\"bg/default\").tint(255, 150, 0, 255)\n");
            assert_eq!(doc.undo_stack.len(), 80);
            assert_eq!(doc.undo_stack[0], "bg(\"bg/default\").tint(1, 0, 0, 255)\n");
            assert_eq!(
                doc.undo_stack[78],
                "bg(\"bg/default\").tint(79, 0, 0, 255)\n"
            );
            assert_eq!(doc.undo_stack[79], initial_src);
        }
    }
}
