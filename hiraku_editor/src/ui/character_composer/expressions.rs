use super::components::{
    DeleteExprAction, SelectExprAction, SetExprClearSlotAction, ToggleExprBasisAction,
    ToggleExprDefaultAction, ToggleExprNestedAction, ToggleExprPartAction,
};
use super::state::CharacterComposerState;
use crate::model::EditorProject;
use crate::ui::character_preview::CharacterPreviewState;
use bevy::prelude::*;
use bevy::ui_widgets::Activate;
use bevy::window::RequestRedraw;

pub(super) fn on_add_expr_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let name = composer.new_expr_name.trim().to_string();
    if name.is_empty() {
        return;
    }
    match composer.commit_add_expression(&mut project, Some(&mut preview), &name) {
        Ok(_) => {
            composer.selected_expr = Some(name.clone());
            composer.expr_rename_input = name.clone();
            composer.pending_seed_expr_rename = true;
            composer.new_expr_name.clear();
            composer.pending_seed_expr = true;
            preview.selected_poses = vec![name];
            preview.mark_render_dirty();
            composer.ui_dirty = true;
        }
        Err(err) => {
            project.log_warn(format!("Could not create expression `{name}`: {err}"));
        }
    }
}

pub(super) fn on_rename_expr_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let Some(old_name) = composer.selected_expr.clone() else {
        return;
    };
    match composer.commit_rename_selected_expression(&mut project, Some(&mut preview)) {
        Ok(new_name) => {
            for pose in &mut preview.selected_poses {
                if pose == &old_name {
                    *pose = new_name.clone();
                }
            }
            preview.mark_render_dirty();
        }
        Err(err) => {
            project.log_warn(err);
        }
    }
}

pub(super) fn on_duplicate_expr_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    match composer.commit_duplicate_selected_expression(&mut project, Some(&mut preview)) {
        Ok(new_name) => {
            preview.selected_poses = vec![new_name];
            preview.mark_render_dirty();
        }
        Err(err) => {
            project.log_warn(err);
        }
    }
}

pub(super) fn on_select_expr_press(
    mut press: On<PointerPress>,
    q: Query<&SelectExprAction>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        composer.selected_expr = Some(act.0.clone());
        composer.expr_rename_input = act.0.clone();
        composer.pending_seed_expr_rename = true;
        composer.ui_dirty = true;
        preview.selected_poses = vec![act.0.clone()];
        preview.mark_render_dirty();
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_delete_expr_press(
    mut press: On<PointerPress>,
    q: Query<&DeleteExprAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let name = act.0.clone();
        preview.selected_poses.retain(|p| p != &name);
        if let Err(err) = composer.commit_delete_expression(&mut project, Some(&mut preview), &name)
        {
            project.log_warn(err);
        }
        press.propagate(false);
    }
}

pub(super) fn on_toggle_expr_basis_press(
    mut press: On<PointerPress>,
    q: Query<&ToggleExprBasisAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let name = act.0.clone();
        if let Err(err) =
            composer.commit_toggle_basis_expression(&mut project, Some(&mut preview), &name)
        {
            project.log_warn(err.to_string());
        }
        press.propagate(false);
    }
}

pub(super) fn on_toggle_expr_default_press(
    mut press: On<PointerPress>,
    q: Query<&ToggleExprDefaultAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let name = act.0.clone();
        if let Err(err) =
            composer.commit_toggle_default_expression(&mut project, Some(&mut preview), &name)
        {
            project.log_warn(err.to_string());
        }
        press.propagate(false);
    }
}

pub(super) fn on_set_expr_clear_slot_press(
    mut press: On<PointerPress>,
    q: Query<&SetExprClearSlotAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let expr_name = act.expr.clone();
        let slot = act.slot.clone();
        preview.selected_poses = vec![expr_name.clone()];
        if let Err(err) =
            composer.commit_set_expr_clear_slot(&mut project, Some(&mut preview), &expr_name, slot)
        {
            project.log_warn(err);
        }
        press.propagate(false);
    }
}

pub(super) fn on_toggle_expr_part_press(
    mut press: On<PointerPress>,
    q: Query<&ToggleExprPartAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let expr_name = act.expr.clone();
        let part_id = act.part.clone();
        preview.selected_poses = vec![expr_name.clone()];
        if let Err(err) =
            composer.commit_toggle_expr_part(&mut project, Some(&mut preview), &expr_name, &part_id)
        {
            project.log_warn(err);
        }
        press.propagate(false);
    }
}

pub(super) fn on_toggle_expr_nested_press(
    mut press: On<PointerPress>,
    q: Query<&ToggleExprNestedAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let expr_name = act.expr.clone();
        let nested = act.nested.clone();
        preview.selected_poses = vec![expr_name.clone()];
        if let Err(err) = composer.commit_toggle_expr_nested(
            &mut project,
            Some(&mut preview),
            &expr_name,
            &nested,
        ) {
            project.log_warn(err);
        }
        press.propagate(false);
    }
}
