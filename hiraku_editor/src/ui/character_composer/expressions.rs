use super::components::{
    DeleteExprAction, SelectExprAction, SetExprClearSlotAction, ToggleExprBasisAction,
    ToggleExprDefaultAction, ToggleExprNestedAction, ToggleExprPartAction,
};
use super::state::CharacterComposerState;
use crate::model::EditorProject;
use crate::model::character_doc::CharacterExpressionDoc;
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
    if let Some(doc) = composer.doc.as_mut() {
        if !doc.expressions.contains_key(&name) {
            doc.upsert_expression(name.clone(), CharacterExpressionDoc::default());
        }
        composer.selected_expr = Some(name.clone());
        composer.expr_rename_input = name.clone();
        composer.pending_seed_expr_rename = true;
        composer.new_expr_name.clear();
        composer.pending_seed_expr = true;
        preview.selected_poses = vec![name.clone()];
        composer.save_and_refresh(
            &mut project,
            &mut preview,
            format!("Created expression `{name}`"),
        );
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
    let new_name = composer.expr_rename_input.trim().to_string();
    if new_name.is_empty() || new_name == old_name {
        project.log_warn("Enter a new expression name before renaming");
        return;
    }
    if composer
        .doc
        .as_mut()
        .is_some_and(|d| d.rename_expression(&old_name, &new_name))
    {
        composer.selected_expr = Some(new_name.clone());
        composer.expr_rename_input = new_name.clone();
        composer.pending_seed_expr_rename = true;
        for pose in &mut preview.selected_poses {
            if pose == &old_name {
                *pose = new_name.clone();
            }
        }
        composer.save_and_refresh(
            &mut project,
            &mut preview,
            format!("Renamed expression `{old_name}` -> `{new_name}`"),
        );
    } else {
        project.log_warn(format!(
            "Could not rename expression `{old_name}` to `{new_name}`"
        ));
    }
}

pub(super) fn on_duplicate_expr_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let Some(src_name) = composer.selected_expr.clone() else {
        return;
    };
    if let Some(new_name) = composer
        .doc
        .as_mut()
        .and_then(|d| d.duplicate_expression(&src_name, None))
    {
        composer.selected_expr = Some(new_name.clone());
        composer.expr_rename_input = new_name.clone();
        composer.pending_seed_expr_rename = true;
        preview.selected_poses = vec![new_name.clone()];
        composer.save_and_refresh(
            &mut project,
            &mut preview,
            format!("Duplicated expression `{src_name}` -> `{new_name}`"),
        );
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
        if composer
            .doc
            .as_mut()
            .is_some_and(|d| d.remove_expression(&name))
        {
            if composer.selected_expr.as_deref() == Some(name.as_str()) {
                let next_sel = composer
                    .doc
                    .as_ref()
                    .and_then(|d| d.expressions.keys().next().cloned());
                composer.selected_expr = next_sel.clone();
                composer.expr_rename_input = next_sel.unwrap_or_default();
                composer.pending_seed_expr_rename = true;
            }
            preview.selected_poses.retain(|p| p != &name);
            composer.save_and_refresh(
                &mut project,
                &mut preview,
                format!("Removed expression `{name}`"),
            );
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
        if composer
            .doc
            .as_mut()
            .is_some_and(|d| d.toggle_basis_expression(&name))
        {
            composer.save_and_refresh(
                &mut project,
                &mut preview,
                format!("Updated basis for `{name}`"),
            );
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
        if composer
            .doc
            .as_mut()
            .is_some_and(|d| d.toggle_default_expression(&name))
        {
            composer.save_and_refresh(
                &mut project,
                &mut preview,
                format!("Updated default_expression for `{name}`"),
            );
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
        if let Some(doc) = composer.doc.as_mut()
            && let Some(expr) = doc.expressions.get_mut(&expr_name)
        {
            expr.slot = slot;
            if expr.slot.is_some() {
                expr.parts.clear();
                expr.expressions.clear();
            }
            preview.selected_poses = vec![expr_name.clone()];
            composer.save_and_refresh(
                &mut project,
                &mut preview,
                format!("Updated expression `{expr_name}`"),
            );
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
        if composer
            .doc
            .as_mut()
            .is_some_and(|d| d.toggle_part_in_expression(&expr_name, &part_id))
        {
            preview.selected_poses = vec![expr_name.clone()];
            composer.save_and_refresh(
                &mut project,
                &mut preview,
                format!("Updated expression `{expr_name}`"),
            );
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
        if let Some(doc) = composer.doc.as_mut()
            && let Some(expr) = doc.expressions.get_mut(&expr_name)
        {
            if let Some(pos) = expr.expressions.iter().position(|e| e == &nested) {
                expr.expressions.remove(pos);
            } else {
                expr.slot = None;
                expr.expressions.push(nested);
            }
            preview.selected_poses = vec![expr_name.clone()];
            composer.save_and_refresh(
                &mut project,
                &mut preview,
                format!("Updated expression `{expr_name}`"),
            );
        }
        press.propagate(false);
    }
}
