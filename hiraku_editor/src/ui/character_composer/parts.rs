use super::components::{
    DeletePartAction, DuplicatePartAction, RemoveSlotAction, SelectPartForEditAction,
};
use super::state::{CharacterComposerState, PartSourceMode};
use crate::model::EditorProject;
use crate::model::character_doc::PartMaskCoverage;
use crate::ui::character_preview::CharacterPreviewState;
use crate::ui::widgets::{QuickPickActivated, SegmentSelected};
use bevy::prelude::*;
use bevy::ui_widgets::Activate;
use bevy::window::RequestRedraw;

pub(super) fn on_add_slot_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let slot = composer.new_slot_name.trim().to_string();
    if slot.is_empty() {
        return;
    }
    match composer.commit_add_slot(&mut project, Some(&mut preview), &slot) {
        Ok(true) => {
            composer.new_slot_name.clear();
            composer.pending_seed_slot = true;
            composer.part_slot = slot;
        }
        Ok(false) => {}
        Err(err) => {
            project.log_warn(format!("Could not add slot `{slot}`: {err}"));
        }
    }
}

pub(super) fn on_remove_slot_press(
    mut press: On<PointerPress>,
    q: Query<&RemoveSlotAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let slot = act.0.clone();
        if let Ok(true) = composer.commit_remove_slot(&mut project, Some(&mut preview), &slot) {
            if composer.parts_slot_filter.as_deref() == Some(slot.as_str()) {
                composer.parts_slot_filter = None;
            }
            if composer.expr_parts_slot_filter.as_deref() == Some(slot.as_str()) {
                composer.expr_parts_slot_filter = None;
            }
        }
        press.propagate(false);
    }
}

pub(super) fn on_bulk_clear_slots_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    match composer.commit_bulk_clear_slots(&mut project, Some(&mut preview)) {
        Ok(0) => {
            project.log_info("All declared slots already have clear/<slot> expressions");
        }
        Ok(_) => {}
        Err(err) => {
            project.log_warn(format!("Bulk clear slots failed: {err}"));
        }
    }
}

pub(super) fn on_save_stack_as_expr_composer_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    composer.save_pose_stack_as_expression(&mut project, &mut preview);
}

pub(super) fn on_toggle_part_source_mode_press(
    mut press: On<PointerPress>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    composer.part_source_mode = composer.part_source_mode.toggle();
    composer.ui_dirty = true;
    press.propagate(false);
    redraw.write(RequestRedraw);
}

pub(super) const SLOT_NONE_ID: &str = "__none__";
pub(super) const SLOT_ALL_ID: &str = "__all__";

pub(super) fn on_pick_part_slot_selected(
    ev: On<SegmentSelected>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    composer.part_slot = if ev.selected_id == SLOT_NONE_ID {
        String::new()
    } else {
        ev.selected_id.clone()
    };
    composer.ui_dirty = true;
    redraw.write(RequestRedraw);
}

pub(super) fn on_pick_part_tex_activated(
    ev: On<QuickPickActivated>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    composer.part_source_mode = PartSourceMode::Texture;
    composer.part_texture = ev.value.clone();
    if composer.part_id.trim().is_empty() {
        let tail = ev.value.rsplit('/').next().unwrap_or(&ev.value);
        composer.part_id = tail.to_string();
    }
    composer.pending_seed_part = true;
    composer.ui_dirty = true;
    redraw.write(RequestRedraw);
}

pub(super) fn on_bulk_add_matching_textures_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let query = composer.part_texture.trim().to_string();
    let tex_ids: Vec<String> = project
        .assets
        .matching_texture_ids(&query, 24)
        .into_iter()
        .map(ToString::to_string)
        .collect();
    if tex_ids.is_empty() {
        project.log_warn("No matching textures found to bulk-add");
        return;
    }
    match composer.commit_bulk_add_textures(&mut project, Some(&mut preview), &tex_ids) {
        Ok(0) => {
            project.log_info("All matching textures are already attached as parts");
        }
        Ok(_) => {}
        Err(err) => {
            project.log_warn(format!("Bulk add textures failed: {err}"));
        }
    }
}

pub(super) fn on_toggle_part_blend_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let next_blend = composer.part_blend.toggle();
    let _ = composer.edit_part_blend_live(&mut project, Some(&mut preview), next_blend);
    press.propagate(false);
    redraw.write(RequestRedraw);
}

pub(super) fn on_toggle_part_rect_press(
    mut press: On<PointerPress>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    composer.part_rect_enabled = !composer.part_rect_enabled;
    composer.ui_dirty = true;
    composer.controls_dirty = true;
    press.propagate(false);
    redraw.write(RequestRedraw);
}

pub(super) fn on_cycle_part_mask_mode_press(
    mut press: On<PointerPress>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    composer.part_mask_mode = composer.part_mask_mode.next();
    composer.ui_dirty = true;
    composer.controls_dirty = true;
    press.propagate(false);
    redraw.write(RequestRedraw);
}

pub(super) fn on_cycle_part_mask_visible_press(
    mut press: On<PointerPress>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    composer.part_mask_visible = match composer.part_mask_visible {
        None => Some(false),
        Some(false) => Some(true),
        Some(true) => None,
    };
    composer.ui_dirty = true;
    press.propagate(false);
    redraw.write(RequestRedraw);
}

pub(super) fn on_cycle_part_mask_coverage_press(
    mut press: On<PointerPress>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    composer.part_mask_coverage = match composer.part_mask_coverage {
        None => Some(PartMaskCoverage::Alpha),
        Some(PartMaskCoverage::Alpha) => Some(PartMaskCoverage::Stencil),
        Some(PartMaskCoverage::Stencil) => None,
    };
    composer.ui_dirty = true;
    press.propagate(false);
    redraw.write(RequestRedraw);
}

pub(super) fn on_upsert_part_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if let Err(err) = composer.commit_upsert_part_from_form(&mut project, Some(&mut preview)) {
        project.log_warn(err);
    }
}

pub(super) fn on_rename_part_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if let Err(err) = composer.commit_rename_editing_part(&mut project, Some(&mut preview)) {
        project.log_warn(err);
    }
}

pub(super) fn on_duplicate_editing_part_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let Some(src_id) = composer.editing_part_id.clone() else {
        return;
    };
    if let Err(err) = composer.commit_duplicate_part(&mut project, Some(&mut preview), &src_id) {
        project.log_warn(err);
    }
}

pub(super) fn on_select_part_for_edit_press(
    mut press: On<PointerPress>,
    q: Query<&SelectPartForEditAction>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target())
        && let Some(part) = composer
            .doc
            .as_ref()
            .and_then(|d| d.parts.get(&act.0).cloned())
    {
        composer.load_part_into_form(&act.0, &part);
        composer.ui_dirty = true;
        composer.controls_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_duplicate_part_press(
    mut press: On<PointerPress>,
    q: Query<&DuplicatePartAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let src_id = act.0.clone();
        if let Err(err) = composer.commit_duplicate_part(&mut project, Some(&mut preview), &src_id)
        {
            project.log_warn(err);
        }
        press.propagate(false);
    }
}

pub(super) fn on_delete_part_press(
    mut press: On<PointerPress>,
    q: Query<&DeletePartAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let id = act.0.clone();
        if let Err(err) = composer.commit_delete_part(&mut project, Some(&mut preview), &id) {
            project.log_warn(err);
        }
        press.propagate(false);
    }
}

pub(super) fn on_filter_parts_slot_selected(
    ev: On<SegmentSelected>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    composer.parts_slot_filter = (ev.selected_id != SLOT_ALL_ID).then(|| ev.selected_id.clone());
    composer.ui_dirty = true;
    redraw.write(RequestRedraw);
}

pub(super) fn on_filter_expr_parts_slot_selected(
    ev: On<SegmentSelected>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    composer.expr_parts_slot_filter =
        (ev.selected_id != SLOT_ALL_ID).then(|| ev.selected_id.clone());
    composer.ui_dirty = true;
    redraw.write(RequestRedraw);
}
