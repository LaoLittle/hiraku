use super::components::{
    DeletePartAction, DuplicatePartAction, FilterExprPartsSlotAction, FilterPartsSlotAction,
    PickPartSlotAction, PickPartTexAction, RemoveSlotAction, SelectPartForEditAction,
};
use super::state::{CharacterComposerState, PartSourceMode};
use crate::model::EditorProject;
use crate::model::character_doc::{CharacterDocument, CharacterExpressionDoc, PartMaskCoverage};
use crate::ui::character_preview::CharacterPreviewState;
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
    let added = composer.doc.as_mut().is_some_and(|d| d.add_slot(&slot));
    if added {
        composer.new_slot_name.clear();
        composer.pending_seed_slot = true;
        composer.part_slot = slot.clone();
        composer.save_and_refresh(&mut project, &mut preview, format!("Added slot `{slot}`"));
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
        if composer.doc.as_mut().is_some_and(|d| d.remove_slot(&slot)) {
            if composer.parts_slot_filter.as_deref() == Some(slot.as_str()) {
                composer.parts_slot_filter = None;
            }
            if composer.expr_parts_slot_filter.as_deref() == Some(slot.as_str()) {
                composer.expr_parts_slot_filter = None;
            }
            composer.save_and_refresh(&mut project, &mut preview, format!("Removed slot `{slot}`"));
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
    let added = composer
        .doc
        .as_mut()
        .map(CharacterDocument::generate_slot_clear_expressions)
        .unwrap_or(0);
    if added > 0 {
        composer.save_and_refresh(
            &mut project,
            &mut preview,
            format!("Generated {added} slot clear expression(s)"),
        );
    } else {
        project.log_info("All declared slots already have clear/<slot> expressions");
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

pub(super) fn on_pick_part_slot_press(
    mut press: On<PointerPress>,
    q: Query<&PickPartSlotAction>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        composer.part_slot = act.0.clone();
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_pick_part_tex_press(
    mut press: On<PointerPress>,
    q: Query<&PickPartTexAction>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        composer.part_source_mode = PartSourceMode::Texture;
        composer.part_texture = act.0.clone();
        if composer.part_id.trim().is_empty() {
            let tail = act.0.rsplit('/').next().unwrap_or(&act.0);
            composer.part_id = tail.to_string();
        }
        composer.pending_seed_part = true;
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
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
    let slot = {
        let s = composer.part_slot.trim();
        (!s.is_empty()).then(|| s.to_string())
    };
    let layer = composer.part_layer.trim().parse::<f32>().unwrap_or(0.0);
    let added = composer
        .doc
        .as_mut()
        .map(|doc| doc.bulk_add_parts_from_textures(&tex_ids, slot.as_deref(), layer))
        .unwrap_or(0);
    if added > 0 {
        composer.save_and_refresh(
            &mut project,
            &mut preview,
            format!("Bulk-added {added} part(s) from matching textures"),
        );
    } else {
        project.log_info("All matching textures are already attached as parts");
    }
}

pub(super) fn on_toggle_part_blend_press(
    mut press: On<PointerPress>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    composer.part_blend = composer.part_blend.toggle();
    composer.ui_dirty = true;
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
    let source_val = composer.part_texture.trim().to_string();
    if source_val.is_empty() {
        project.log_warn(match composer.part_source_mode {
            PartSourceMode::Texture => "Select or enter a texture ID for the part",
            PartSourceMode::Path => "Enter a relative image path for the part",
        });
        return;
    }
    let part_id = {
        let raw = composer.part_id.trim();
        if raw.is_empty() {
            source_val
                .rsplit('/')
                .next()
                .unwrap_or(&source_val)
                .trim_end_matches(".png")
                .trim_end_matches(".webp")
                .to_string()
        } else {
            raw.to_string()
        }
    };
    let slot = {
        let s = composer.part_slot.trim();
        (!s.is_empty()).then(|| s.to_string())
    };
    let ox = composer.part_offset_x.trim().parse::<f32>().unwrap_or(0.0);
    let oy = composer.part_offset_y.trim().parse::<f32>().unwrap_or(0.0);
    let layer = composer.part_layer.trim().parse::<f32>().unwrap_or(0.0);
    let blend = composer.part_blend;
    let color = [
        composer.part_color_r.trim().parse::<u8>().unwrap_or(255),
        composer.part_color_g.trim().parse::<u8>().unwrap_or(255),
        composer.part_color_b.trim().parse::<u8>().unwrap_or(255),
        composer.part_color_a.trim().parse::<u8>().unwrap_or(255),
    ];
    let rect = composer.part_rect_enabled.then(|| {
        [
            composer.part_rect_x.trim().parse::<f32>().unwrap_or(0.0),
            composer.part_rect_y.trim().parse::<f32>().unwrap_or(0.0),
            composer.part_rect_w.trim().parse::<f32>().unwrap_or(0.0),
            composer.part_rect_h.trim().parse::<f32>().unwrap_or(0.0),
        ]
    });
    let mask = composer.build_part_mask_from_form();
    let source_mode = composer.part_source_mode;

    if let Some(doc) = composer.doc.as_mut() {
        let mut part = doc.parts.get(&part_id).cloned().unwrap_or_default();
        match source_mode {
            PartSourceMode::Texture => {
                part.texture = Some(source_val);
                part.path = None;
            }
            PartSourceMode::Path => {
                part.texture = None;
                part.path = Some(source_val);
            }
        }
        part.slot = slot;
        part.offset = [ox, oy];
        part.layer = layer;
        part.blend = blend;
        part.color = color;
        part.rect = rect;
        part.mask = mask;
        doc.upsert_part(part_id.clone(), part);

        if doc.expressions.is_empty() {
            doc.upsert_expression(
                "Default".to_string(),
                CharacterExpressionDoc {
                    slot: None,
                    parts: vec![part_id.clone()],
                    expressions: Vec::new(),
                },
            );
            doc.toggle_basis_expression("Default");
            composer.selected_expr = Some("Default".to_string());
            composer.expr_rename_input = "Default".to_string();
            composer.pending_seed_expr_rename = true;
        }
        composer.editing_part_id = Some(part_id.clone());
        composer.part_id = part_id.clone();
        composer.pending_seed_part = true;
        composer.save_and_refresh(&mut project, &mut preview, format!("Saved part `{part_id}`"));
    }
}

pub(super) fn on_rename_part_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let Some(old_id) = composer.editing_part_id.clone() else {
        return;
    };
    let new_id = composer.part_id.trim().to_string();
    if new_id.is_empty() || new_id == old_id {
        project.log_warn("Enter a different Part ID before renaming");
        return;
    }
    if composer
        .doc
        .as_mut()
        .is_some_and(|d| d.rename_part(&old_id, &new_id))
    {
        composer.editing_part_id = Some(new_id.clone());
        composer.part_id = new_id.clone();
        composer.pending_seed_part = true;
        composer.save_and_refresh(
            &mut project,
            &mut preview,
            format!("Renamed part `{old_id}` -> `{new_id}`"),
        );
    } else {
        project.log_warn(format!("Could not rename part `{old_id}` to `{new_id}`"));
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
    let duplicated = composer
        .doc
        .as_mut()
        .and_then(|d| d.duplicate_part(&src_id, None));
    if let Some(new_id) = duplicated {
        if let Some(part) = composer.doc.as_ref().and_then(|d| d.parts.get(&new_id).cloned()) {
            composer.load_part_into_form(&new_id, &part);
        }
        composer.save_and_refresh(
            &mut project,
            &mut preview,
            format!("Duplicated part `{src_id}` -> `{new_id}`"),
        );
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
        && let Some(doc) = composer.doc.as_ref()
        && let Some(part) = doc.parts.get(&act.0).cloned()
    {
        composer.load_part_into_form(&act.0, &part);
        composer.ui_dirty = true;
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
        if let Some(new_id) = composer
            .doc
            .as_mut()
            .and_then(|d| d.duplicate_part(&src_id, None))
        {
            if let Some(part) = composer.doc.as_ref().and_then(|d| d.parts.get(&new_id).cloned()) {
                composer.load_part_into_form(&new_id, &part);
            }
            composer.save_and_refresh(
                &mut project,
                &mut preview,
                format!("Duplicated part `{src_id}` -> `{new_id}`"),
            );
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
        if composer.doc.as_mut().is_some_and(|d| d.remove_part(&id)) {
            if composer.editing_part_id.as_deref() == Some(id.as_str()) {
                composer.editing_part_id = None;
            }
            composer.save_and_refresh(&mut project, &mut preview, format!("Removed part `{id}`"));
        }
        press.propagate(false);
    }
}

pub(super) fn on_filter_parts_slot_press(
    mut press: On<PointerPress>,
    q: Query<&FilterPartsSlotAction>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        composer.parts_slot_filter = act.0.clone();
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_filter_expr_parts_slot_press(
    mut press: On<PointerPress>,
    q: Query<&FilterExprPartsSlotAction>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        composer.expr_parts_slot_filter = act.0.clone();
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}
