use super::conditions::active_condition_tree;
use super::operations::default_action_arg_expr;
use super::panel::truncate_multiline;
use super::persistence::collect_script_variables;
use super::schema::format_rgba_channel;
use super::state::{
    ActionArgFieldBinding, ActionArgSourceModeBtn, AudioLoopedChip, AudioStopActionChip,
    AudioVolumeTargetChip, ConditionDraftCache, ConditionLivePreviewText, ConditionTextBinding,
    DialogueModeChip, FieldBinding, FluentDurationBinding, FluentDurationUnitToggleBtn,
    FluentFieldBinding, FluentPointAxisBinding, FluentPointKindToggleBtn, InspectorSourcePreview,
    InspectorState, QuickPickChip, RgbaPresetChip, ScopedArgFieldBinding,
};
use crate::model::{
    AsyncExecMode, CommandFields, ConditionNode, DurationUnit, EditorProject, NewCommandPreset,
    PointKind, ValueSourceMode, classify_value_expr, collect_project_functions,
    format_duration_expr, format_point_expr, parse_duration_expr, parse_point_expr,
    serialize_condition_tree,
};
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::{EditableText, TextEditChange};
use bevy::ui::Checked;
use bevy::ui_widgets::{Activate, ValueChange};

#[allow(clippy::type_complexity)]
pub(super) fn on_field_text_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q_all: Query<(
        &EditableText,
        Option<&FieldBinding>,
        Option<&FluentFieldBinding>,
        Option<&ActionArgFieldBinding>,
        Option<&ScopedArgFieldBinding>,
        Option<&ConditionTextBinding>,
        Option<&FluentPointAxisBinding>,
        Option<&FluentDurationBinding>,
    )>,
    mut q_preview: Query<&mut Text, With<InspectorSourcePreview>>,
    mut q_cond_preview: Query<
        &mut Text,
        (
            With<ConditionLivePreviewText>,
            Without<InspectorSourcePreview>,
        ),
    >,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    // Only commit live auto-save when the user is actively typing in this focused field;
    // ignore programmatic `seed_initial_text_inputs` edits so multi-line or initial text never mutates disk.
    if state.pending_text_seed || focus.get() != Some(change.event_target()) {
        return;
    }
    let Ok((
        editable,
        field_binding,
        fluent_binding,
        action_binding,
        scoped_binding,
        cond_binding,
        point_binding,
        dur_binding,
    )) = q_all.get(change.event_target())
    else {
        return;
    };
    let val = editable.value().to_string();
    let mut changed = false;
    let mut updated_condition_expr: Option<String> = None;
    if let Some(cond_b) = cond_binding {
        let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
            CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                Some(condition.clone())
            }
            _ => None,
        }) else {
            return;
        };
        let mut tree = active_condition_tree(&state, &project, &cond_snapshot);
        if let Some(node) = tree.node_mut(&cond_b.path) {
            match node {
                ConditionNode::Atom(atom) => {
                    if cond_b.is_rhs {
                        atom.rhs = val;
                    } else {
                        atom.lhs = val;
                    }
                }
                ConditionNode::Raw(expr) => {
                    *expr = val;
                }
                ConditionNode::Group { .. } => return,
            }
            let next_cond = serialize_condition_tree(&tree);
            state.condition_draft = Some(ConditionDraftCache {
                script: project.active_tab.clone(),
                cmd_idx: project.selected_command,
                synced_hks: next_cond.clone(),
                tree,
            });
            if let Some(CommandFields::If { condition, .. } | CommandFields::While { condition }) =
                state.draft.as_mut()
                && *condition != next_cond
            {
                *condition = next_cond.clone();
                updated_condition_expr = Some(next_cond);
                changed = true;
            }
        }
    } else if let Some(draft) = state.draft.as_mut() {
        if let Some(pt_b) = point_binding {
        if let CommandFields::FluentCall {
            root_args,
            modifiers,
            ..
        } = draft
        {
            let slot = match pt_b.mod_index {
                None => root_args.get_mut(pt_b.arg_index),
                Some(m) => modifiers
                    .get_mut(m)
                    .and_then(|entry| entry.args.get_mut(pt_b.arg_index)),
            };
            if let Some(slot) = slot
                && let Some((kind, mut x, mut y)) = parse_point_expr(slot)
            {
                if pt_b.is_y {
                    y = val;
                } else {
                    x = val;
                }
                let formatted = format_point_expr(kind, &x, &y);
                if *slot != formatted {
                    *slot = formatted;
                    changed = true;
                }
            }
        }
    } else if let Some(dur_b) = dur_binding {
        if let CommandFields::FluentCall {
            root_args,
            modifiers,
            ..
        } = draft
        {
            let slot = match dur_b.mod_index {
                None => root_args.get_mut(dur_b.arg_index),
                Some(m) => modifiers
                    .get_mut(m)
                    .and_then(|entry| entry.args.get_mut(dur_b.arg_index)),
            };
            if let Some(slot) = slot {
                let unit = parse_duration_expr(slot)
                    .map(|(_, u)| u)
                    .unwrap_or(DurationUnit::Sec);
                let formatted = format_duration_expr(&val, unit);
                if *slot != formatted {
                    *slot = formatted;
                    changed = true;
                }
            }
        }
    } else if let Some(scoped_b) = scoped_binding {
        if let CommandFields::ScopedBlock { args, .. } = draft {
            while args.len() <= scoped_b.arg_index {
                args.push(String::new());
            }
            if args[scoped_b.arg_index] != val {
                args[scoped_b.arg_index] = val;
                changed = true;
            }
        }
    } else if let Some(action_b) = action_binding {
        if let CommandFields::ActionCall { args, .. } = draft
            && let Some(slot) = args.get_mut(action_b.arg_index)
            && *slot != val
        {
            *slot = val;
            changed = true;
        }
    } else if let Some(fluent_b) = fluent_binding {
        if let CommandFields::FluentCall {
            root_args,
            modifiers,
            ..
        } = draft
        {
            let slot = match fluent_b.mod_index {
                None => root_args.get_mut(fluent_b.arg_index),
                Some(m) => modifiers
                    .get_mut(m)
                    .and_then(|entry| entry.args.get_mut(fluent_b.arg_index)),
            };
            if let Some(slot) = slot
                && *slot != val
            {
                *slot = val;
                changed = true;
            }
        }
    } else if let Some(&binding) = field_binding {
        let slot = match (draft, binding) {
            (CommandFields::Comment { text }, FieldBinding::TextA) => text,
            (CommandFields::Dialogue { speaker, .. }, FieldBinding::TextA) => speaker,
            (CommandFields::Dialogue { text, .. }, FieldBinding::TextB) => text,
            (CommandFields::Dialogue { reading, .. }, FieldBinding::TextC) => reading,
            (CommandFields::Dialogue { language, .. }, FieldBinding::TextD) => language,
            (CommandFields::Dialogue { reading_summary, .. }, FieldBinding::TextE) => {
                reading_summary
            }
            (CommandFields::Background { asset, .. }, FieldBinding::TextA) => asset,
            (CommandFields::Background { transition, .. }, FieldBinding::TextB) => transition,
            (CommandFields::Background { duration, .. }, FieldBinding::TextC) => duration,
            (CommandFields::Background { frame, .. }, FieldBinding::TextD) => frame,
            (CommandFields::Character { name, .. }, FieldBinding::TextA) => name,
            (CommandFields::Character { pose, .. }, FieldBinding::TextB) => pose,
            (CommandFields::Character { slot, .. }, FieldBinding::TextC) => slot,
            (CommandFields::Character { duration, .. }, FieldBinding::TextD) => duration,
            (CommandFields::Audio { track, .. }, FieldBinding::TextA) => track,
            (CommandFields::Audio { channel, .. }, FieldBinding::TextB) => channel,
            (CommandFields::Audio { volume, .. }, FieldBinding::TextC) => volume,
            (CommandFields::Audio { duration, .. }, FieldBinding::TextD) => duration,
            (CommandFields::AudioStop { channel, .. }, FieldBinding::TextA) => channel,
            (CommandFields::AudioStop { duration, .. }, FieldBinding::TextB) => duration,
            (CommandFields::Choice { prompt }, FieldBinding::TextA) => prompt,
            (CommandFields::ChoiceOption { label, .. }, FieldBinding::TextA) => label,
            (CommandFields::ChoiceOption { enable, .. }, FieldBinding::TextB) => enable,
            (CommandFields::ChoiceOption { params, .. }, FieldBinding::TextC) => params,
            (CommandFields::If { condition, .. }, FieldBinding::TextA) => condition,
            (CommandFields::While { condition }, FieldBinding::TextA) => condition,
            (CommandFields::Wait { duration, .. }, FieldBinding::TextA) => duration,
            (CommandFields::Navigate { target, .. }, FieldBinding::TextA) => target,
            (CommandFields::Navigate { reset, .. }, FieldBinding::TextB) => reset,
            (CommandFields::Variable { name, .. }, FieldBinding::TextA) => name,
            (CommandFields::Variable { expr, .. }, FieldBinding::TextB) => expr,
            (CommandFields::Variable { type_annotation, .. }, FieldBinding::TextC) => type_annotation,
            (CommandFields::Assign { target, .. }, FieldBinding::TextA) => target,
            (CommandFields::Assign { expr, .. }, FieldBinding::TextB) => expr,
            (CommandFields::AsyncBlock { handle_name, .. }, FieldBinding::TextA) => handle_name,
            (CommandFields::AwaitTask { handle, .. }, FieldBinding::TextA) => handle,
            (CommandFields::ActionCall { callee, .. }, FieldBinding::TextA) => callee,
            (CommandFields::ActionCall { handle_name, .. }, FieldBinding::TextB) => handle_name,
            (CommandFields::FluentCall { handle_name, .. }, FieldBinding::TextA) => handle_name,
            (CommandFields::Raw { code }, FieldBinding::TextA) => code,
            _ => return,
        };
        if *slot != val {
            *slot = val;
            changed = true;
        }
        }
    }

    if !changed {
        return;
    }
    if let Some(updated) = state.draft.clone()
        && project.apply_inspector_edit_and_save(updated)
    {
        // Keep focus & cursor inside the active FeathersTextInput without rebuilding InspectorBody or PopoutBody.
        state.last_revision = project.revision;
        state.last_popout_revision = project.revision;
        if let Some(expr_text) = updated_condition_expr {
            for mut cond_preview in &mut q_cond_preview {
                cond_preview.0 = expr_text.clone();
            }
        }
        if let Ok(mut preview) = q_preview.single_mut()
            && let Some(item) = project.selected_command_item()
        {
            preview.0 = truncate_multiline(&item.raw_source, 8, 480);
        }
    }
}

pub(super) fn on_field_bool_changed(
    change: On<ValueChange<bool>>,
    q_checks: Query<&FieldBinding>,
    mut q_preview: Query<&mut Text, With<InspectorSourcePreview>>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
    mut commands: Commands,
) {
    let Ok(&binding) = q_checks.get(change.source) else {
        return;
    };
    if !matches!(
        binding,
        FieldBinding::BoolFlag | FieldBinding::BoolFlagB | FieldBinding::BoolFlagC
    ) {
        return;
    }
    if change.value {
        commands.entity(change.source).insert(Checked);
    } else {
        commands.entity(change.source).remove::<Checked>();
    }
    let Some(draft) = state.draft.as_mut() else {
        return;
    };
    let flag = match (draft, binding) {
        (CommandFields::Background { awaited, .. }, FieldBinding::BoolFlag) => awaited,
        (CommandFields::Character { awaited, .. }, FieldBinding::BoolFlag) => awaited,
        (CommandFields::Audio { awaited, .. }, FieldBinding::BoolFlag) => awaited,
        (CommandFields::AudioStop { awaited, .. }, FieldBinding::BoolFlag) => awaited,
        (CommandFields::Wait { unscaled, .. }, FieldBinding::BoolFlag) => unscaled,
        (CommandFields::Wait { interruptible, .. }, FieldBinding::BoolFlagB) => interruptible,
        (CommandFields::Wait { awaited, .. }, FieldBinding::BoolFlagC) => awaited,
        (CommandFields::Navigate { is_call, .. }, FieldBinding::BoolFlag) => is_call,
        (CommandFields::Variable { mutable, .. }, FieldBinding::BoolFlag) => mutable,
        (CommandFields::Variable { global, .. }, FieldBinding::BoolFlagB) => global,
        (CommandFields::ActionCall { awaited, .. }, FieldBinding::BoolFlag) => awaited,
        (CommandFields::AwaitTask { is_cancel, .. }, FieldBinding::BoolFlag) => is_cancel,
        _ => return,
    };
    if *flag == change.value {
        return;
    }
    *flag = change.value;
    if let Some(updated) = state.draft.clone()
        && project.apply_inspector_edit_and_save(updated)
    {
        state.last_revision = project.revision;
        if let Ok(mut preview) = q_preview.single_mut()
            && let Some(item) = project.selected_command_item()
        {
            preview.0 = truncate_multiline(&item.raw_source, 8, 480);
        }
    }
}

pub(super) fn on_add_choice_option_clicked(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.add_option_to_selected_choice();
}

pub(super) fn on_add_option_dialogue_clicked(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.insert_command_inside_selected_block(NewCommandPreset::Dialogue);
}

pub(super) fn on_add_option_goto_clicked(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.insert_command_inside_selected_block(NewCommandPreset::Navigate);
}

pub(super) fn on_add_else_branch_clicked(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.add_else_to_selected_if();
}

pub(super) fn on_quick_pick_chip_press(
    mut press: On<PointerPress>,
    chips: Query<&QuickPickChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = chips.get(press.event_target()) else {
        return;
    };
    let Some(draft) = state.draft.as_mut() else {
        return;
    };
    let text = chip.value.clone();
    match (draft, chip.binding) {
        (CommandFields::Dialogue { speaker, .. }, FieldBinding::TextA) => *speaker = text,
        (CommandFields::Dialogue { language, .. }, FieldBinding::TextD) => *language = text,
        (CommandFields::Background { asset, .. }, FieldBinding::TextA) => *asset = text,
        (CommandFields::Background { frame, .. }, FieldBinding::ModeSelect) => *frame = text,
        (CommandFields::ChoiceOption { params, .. }, FieldBinding::TextC) => *params = text,
        (CommandFields::Character { name, .. }, FieldBinding::TextA) => *name = text,
        (CommandFields::Character { visibility, .. }, FieldBinding::ModeSelect) => {
            *visibility = text;
        }
        (CommandFields::Audio { kind, duration, looped, .. }, FieldBinding::ModeSelect) => {
            if text == "voice" {
                duration.clear();
                *looped = None;
            }
            *kind = text;
        }
        (CommandFields::Audio { track, .. }, FieldBinding::TextA) => *track = text,
        (CommandFields::Navigate { target, .. }, FieldBinding::TextA) => *target = text,
        (CommandFields::Navigate { reset, .. }, FieldBinding::TextB) => *reset = text,
        (CommandFields::Variable { expr, .. }, FieldBinding::TextB) => *expr = text,
        (CommandFields::Assign { target, .. }, FieldBinding::TextA) => *target = text,
        (CommandFields::Assign { expr, .. }, FieldBinding::TextB) => *expr = text,
        (
            CommandFields::AsyncBlock {
                is_par,
                exec_mode,
                handle_name,
            },
            FieldBinding::ModeSelect,
        ) => match text.as_str() {
            "par" => *is_par = true,
            "seq" => *is_par = false,
            "wait" => *exec_mode = AsyncExecMode::WaitHere,
            "bg" => *exec_mode = AsyncExecMode::Background,
            "handle" => {
                if handle_name.trim().is_empty() {
                    *handle_name = "task_1".to_string();
                }
                *exec_mode = AsyncExecMode::Handle;
            }
            _ => {}
        },
        (CommandFields::AwaitTask { is_cancel, .. }, FieldBinding::ModeSelect) => {
            *is_cancel = text == "cancel";
        }
        (CommandFields::AwaitTask { handle, .. }, FieldBinding::TextA) => {
            *handle = text;
        }
        _ => return,
    }
    if let Some(updated) = state.draft.clone() {
        project.apply_inspector_edit_and_save(updated);
    }
    press.propagate(false);
}

pub(super) fn on_toggle_dialogue_speaker_mode(
    mut press: On<PointerPress>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Some(CommandFields::Dialogue {
        speaker_is_ident, ..
    }) = state.draft.as_mut()
    else {
        return;
    };
    *speaker_is_ident = !*speaker_is_ident;
    if let Some(updated) = state.draft.clone() {
        project.apply_inspector_edit_and_save(updated);
    }
    press.propagate(false);
}

pub(super) fn on_action_arg_source_mode_press(
    mut press: On<PointerPress>,
    q_btns: Query<&ActionArgSourceModeBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&btn) = q_btns.get(press.event_target()) else {
        return;
    };
    let Some(CommandFields::ActionCall { callee, args, .. }) = state.draft.as_mut() else {
        return;
    };
    let Some(slot) = args.get_mut(btn.arg_index) else {
        return;
    };
    let callee_copy = callee.clone();
    match btn.mode {
        0 => {
            let type_hint = collect_project_functions(&project, project.active_tab.as_deref())
                .into_iter()
                .find(|s| s.call_name == callee_copy.trim())
                .and_then(|s| s.params.get(btn.arg_index).map(|p| p.type_name.clone()))
                .unwrap_or_default();
            *slot = default_action_arg_expr(&type_hint);
        }
        1 => {
            if classify_value_expr(slot) != ValueSourceMode::Variable {
                *slot = collect_script_variables(&project)
                    .into_iter()
                    .next()
                    .map(|(n, _)| n)
                    .unwrap_or_else(|| "flag".to_string());
            }
        }
        2 => {
            if classify_value_expr(slot) != ValueSourceMode::FunctionCall {
                *slot = "fn_name()".to_string();
            }
        }
        _ => {
            if classify_value_expr(slot) != ValueSourceMode::Expression {
                *slot = format!("({slot})");
            }
        }
    }
    if let Some(updated) = state.draft.clone() {
        project.apply_inspector_edit_and_save(updated);
    }
    press.propagate(false);
}

pub(super) fn on_fluent_point_kind_toggle(
    mut press: On<PointerPress>,
    q_btns: Query<&FluentPointKindToggleBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&btn) = q_btns.get(press.event_target()) else {
        return;
    };
    let Some(CommandFields::FluentCall {
        root_args,
        modifiers,
        ..
    }) = state.draft.as_mut()
    else {
        return;
    };
    let slot = match btn.mod_index {
        None => root_args.get_mut(btn.arg_index),
        Some(m) => modifiers
            .get_mut(m)
            .and_then(|entry| entry.args.get_mut(btn.arg_index)),
    };
    if let Some(slot) = slot
        && let Some((kind, x, y)) = parse_point_expr(slot)
    {
        let next_kind = match kind {
            PointKind::Pos => PointKind::Rel,
            PointKind::Rel => PointKind::Pos,
        };
        *slot = format_point_expr(next_kind, &x, &y);
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

pub(super) fn on_fluent_duration_unit_toggle(
    mut press: On<PointerPress>,
    q_btns: Query<&FluentDurationUnitToggleBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&btn) = q_btns.get(press.event_target()) else {
        return;
    };
    let Some(CommandFields::FluentCall {
        root_args,
        modifiers,
        ..
    }) = state.draft.as_mut()
    else {
        return;
    };
    let slot = match btn.mod_index {
        None => root_args.get_mut(btn.arg_index),
        Some(m) => modifiers
            .get_mut(m)
            .and_then(|entry| entry.args.get_mut(btn.arg_index)),
    };
    if let Some(slot) = slot
        && let Some((num_str, unit)) = parse_duration_expr(slot)
    {
        let (next_num, next_unit) = match unit {
            DurationUnit::Sec => {
                let converted = num_str
                    .parse::<f64>()
                    .map(|v| format!("{}", (v * 1000.0).round() as i64))
                    .unwrap_or(num_str);
                (converted, DurationUnit::Ms)
            }
            DurationUnit::Ms => {
                let converted = num_str
                    .parse::<f64>()
                    .map(|v| {
                        let s = v / 1000.0;
                        let formatted = format!("{s:.3}");
                        formatted
                            .trim_end_matches('0')
                            .trim_end_matches('.')
                            .to_string()
                    })
                    .unwrap_or(num_str);
                (converted, DurationUnit::Sec)
            }
        };
        *slot = format_duration_expr(&next_num, next_unit);
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

pub(super) fn on_rgba_preset_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&RgbaPresetChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    let Some(CommandFields::FluentCall {
        root_args,
        modifiers,
        ..
    }) = state.draft.as_mut()
    else {
        return;
    };
    let args = match chip.mod_index {
        None => Some(root_args),
        Some(idx) => modifiers.get_mut(idx).map(|m| &mut m.args),
    };
    if let Some(args) = args {
        let count = if chip.has_alpha { 4 } else { 3 };
        while args.len() < chip.start_arg + count {
            args.push(format_rgba_channel(1.0, chip.is_byte_range));
        }
        for i in 0..count {
            args[chip.start_arg + i] = format_rgba_channel(chip.rgba[i], chip.is_byte_range);
        }
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

pub(super) fn on_dialogue_mode_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&DialogueModeChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&DialogueModeChip(next_mode)) = q_chips.get(press.event_target()) else {
        return;
    };
    if let Some(CommandFields::Dialogue {
        mode,
        speaker,
        speaker_is_ident,
        language,
        ..
    }) = state.draft.as_mut()
    {
        *mode = next_mode;
        if next_mode.is_actor_chain() {
            *speaker_is_ident = true;
            if speaker.trim().is_empty() {
                *speaker = "actor.pose(\"smile\")".to_string();
            }
        } else if next_mode.has_reading() && language.trim().is_empty() {
            *language = "ja".to_string();
        }
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

pub(super) fn on_audio_looped_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&AudioLoopedChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&AudioLoopedChip(val)) = q_chips.get(press.event_target()) else {
        return;
    };
    if let Some(CommandFields::Audio {
        kind,
        channel,
        looped,
        ..
    }) = state.draft.as_mut()
    {
        *looped = val;
        if val.is_some() && kind == "sfx" && channel.trim().is_empty() {
            *channel = "se1".to_string();
        }
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

pub(super) fn on_audio_stop_action_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&AudioStopActionChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&AudioStopActionChip(next_action)) = q_chips.get(press.event_target()) else {
        return;
    };
    if let Some(CommandFields::AudioStop {
        action,
        channel,
        duration,
        awaited,
    }) = state.draft.as_mut()
    {
        *action = next_action;
        if next_action.uses_channel() && channel.trim().is_empty() {
            *channel = "se1".to_string();
        }
        if !next_action.supports_fade_and_await() {
            duration.clear();
            *awaited = false;
        }
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

pub(super) fn on_audio_volume_target_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&AudioVolumeTargetChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    if let Some(CommandFields::FluentCall { root_args, .. }) = state.draft.as_mut() {
        if root_args.is_empty() {
            root_args.push(chip.value.clone());
        } else {
            root_args[0] = chip.value.clone();
        }
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}
