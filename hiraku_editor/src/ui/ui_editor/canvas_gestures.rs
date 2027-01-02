use super::components::{UiCanvasWidgetBox, UiCodeEditorInput, UiDraftField, UiDraftInput};
use super::state::{UiDragKind, UiEditorState, apply_ui_source_edit, quick_hash};
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::EditorProject;
use crate::model::ui_document::{
    FlowMainAxis, UiWidgetKind, apply_canvas_move_via_hks_in_entry_with_env,
    apply_canvas_resize_via_hks_in_entry_with_env, parse_ui_document_entry_with_env,
    reorder_widget_to_sibling_index_with_env,
};
use crate::ui::multi_window::{DetachablePanel, PanelWindowQuery};
use crate::ui::widgets::{FieldSync, should_emit_text_edit};
use bevy::input::mouse::MouseMotion;
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::{EditableText, TextEditChange};
use bevy::ui_widgets::Activate;
use bevy::window::RequestRedraw;

pub(super) fn on_toggle_grid_clicked(_: On<Activate>, mut state: ResMut<UiEditorState>) {
    state.show_grid = !state.show_grid;
    state.canvas_dirty = true;
}

pub(super) fn on_zoom_in_clicked(_: On<Activate>, mut state: ResMut<UiEditorState>) {
    state.zoom = (state.zoom * 1.15).clamp(0.4, 2.5);
    state.canvas_dirty = true;
}

pub(super) fn on_zoom_out_clicked(_: On<Activate>, mut state: ResMut<UiEditorState>) {
    state.zoom = (state.zoom / 1.15).clamp(0.4, 2.5);
    state.canvas_dirty = true;
}

pub(super) fn on_zoom_reset_clicked(_: On<Activate>, mut state: ResMut<UiEditorState>) {
    state.zoom = 1.0;
    state.canvas_dirty = true;
}

pub(super) fn on_toggle_code_mode_clicked(_: On<Activate>, mut state: ResMut<UiEditorState>) {
    state.code_mode = !state.code_mode;
    state.canvas_dirty = true;
    if state.code_mode {
        state.pending_code_seed = true;
    }
}

pub(super) fn on_ui_code_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    mut q_input: Query<(&EditableText, &mut FieldSync), With<UiCodeEditorInput>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if !state.code_mode {
        return;
    }
    let target = change.event_target();
    if let Ok((editable, mut sync)) = q_input.get_mut(target)
        && let Some(new_src) = should_emit_text_edit(target, editable, &mut sync, &focus)
        && let Some(path) = state.active_doc.clone()
        && project
            .documents
            .get(&path)
            .is_some_and(|d| d.source != new_src)
    {
        project.update_raw_source(&path, new_src);
        project.sync_authoring_index();
        state.authoring_index.sync_project(&project);
    }
}

pub(super) fn on_ui_draft_input_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    mut q_inputs: Query<(&UiDraftInput, &EditableText, &mut FieldSync)>,
    mut state: ResMut<UiEditorState>,
) {
    let target = change.event_target();
    let Ok((field, editable, mut sync)) = q_inputs.get_mut(target) else {
        return;
    };
    let Some(val) = should_emit_text_edit(target, editable, &mut sync, &focus) else {
        return;
    };
    match field.0 {
        UiDraftField::CustomScreenName => state.custom_screen_name = val,
        UiDraftField::TextureFilter => {
            if state.texture_filter != val {
                state.texture_filter = val;
                state.inspector_dirty = true;
            }
        }
        UiDraftField::ParamName => state.draft_param_name = val,
        UiDraftField::ParamType => state.draft_param_type = val,
        UiDraftField::ImportNames => state.draft_import_names = val,
        UiDraftField::ImportModule => state.draft_import_module = val,
        UiDraftField::VarName => state.draft_var_name = val,
        UiDraftField::VarType => state.draft_var_type = val,
        UiDraftField::VarInit => state.draft_var_init = val,
        UiDraftField::HelperName => state.draft_helper_name = val,
        UiDraftField::HelperParams => state.draft_helper_params = val,
        UiDraftField::HelperRet => state.draft_helper_ret = val,
        UiDraftField::HelperBody => state.draft_helper_body = val,
    }
}

// ---------------------------------------------------------------------------
// Direct Canvas Drag-to-Move & Corner Resize
// ---------------------------------------------------------------------------

pub(super) fn handle_ui_canvas_drag(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    mouse: Res<ButtonInput<MouseButton>>,
    mut motion: MessageReader<MouseMotion>,
    panel_win: PanelWindowQuery,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
    mut q_boxes: Query<(&UiCanvasWidgetBox, &mut Node)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let ui_active = *workspace_tab == WorkbenchWorkspaceTab::Ui
        || panel_win.multi.is_detached(DetachablePanel::UiEditor);
    if !ui_active {
        motion.clear();
        state.drag = None;
        return;
    }

    let moved = motion.read().next().is_some();
    let Some(mut drag) = state.drag.clone() else {
        return;
    };

    // R2-P0-1: Validate document path, source generation, source hash, and active entry BEFORE
    // continuing or committing ANY drag gesture so undo/external edits never slice stale spans.
    let current_doc = project.documents.get(&drag.doc_path);
    let drag_still_valid = state.active_doc.as_deref() == Some(drag.doc_path.as_str())
        && current_doc.is_some_and(|d| {
            d.source_generation == drag.source_generation
                && quick_hash(&d.source) == drag.source_hash
        })
        && (state.active_entry.is_none()
            || drag.entry_name.is_none()
            || state.active_entry == drag.entry_name);
    if !drag_still_valid {
        state.drag = None;
        if let Some(active_path) = state.active_doc.clone()
            && let Some(doc_src) = project.documents.get(&active_path).map(|d| d.source.clone())
        {
            let env = state.build_preview_environment(&project, &doc_src);
            state.model = parse_ui_document_entry_with_env(
                &doc_src,
                &env,
                state.active_entry.as_deref(),
            );
            state.last_doc_source_hash = quick_hash(&doc_src);
        }
        state.canvas_dirty = true;
        return;
    }

    let scale = state.canvas_scale.max(0.05);
    if mouse.pressed(MouseButton::Left) {
        if moved && let Some(cursor) = panel_win.cursor(DetachablePanel::UiEditor) {
            let prev_rect = drag.current_rect;
            let delta = (cursor - drag.start_cursor) / scale;
            match drag.kind {
                UiDragKind::Move => {
                    drag.current_rect[0] = (drag.start_rect[0] + delta.x).round();
                    drag.current_rect[1] = (drag.start_rect[1] + delta.y).round();
                }
                UiDragKind::Resize => {
                    // Protect weighted flow main axis (P1-13): lock main axis to start_rect so
                    // corner resize only mutates the cross axis.
                    if drag.weighted_axis != Some(FlowMainAxis::Horizontal) {
                        drag.current_rect[2] = (drag.start_rect[2] + delta.x).round().max(16.0);
                    } else {
                        drag.current_rect[2] = drag.start_rect[2];
                    }
                    if drag.weighted_axis != Some(FlowMainAxis::Vertical) {
                        drag.current_rect[3] = (drag.start_rect[3] + delta.y).round().max(16.0);
                    } else {
                        drag.current_rect[3] = drag.start_rect[3];
                    }
                }
            }
            for (wbox, mut node) in &mut q_boxes {
                if wbox.0 == drag.widget_id {
                    node.left = px((drag.current_rect[0] * scale).round());
                    node.top = px((drag.current_rect[1] * scale).round());
                    node.width = px((drag.current_rect[2] * scale).round().max(12.0));
                    node.height = px((drag.current_rect[3] * scale).round().max(12.0));
                    break;
                }
            }
            if drag.current_rect != prev_rect {
                state.canvas_dirty = true;
            }
            state.drag = Some(drag);
            redraw.write(RequestRedraw);
        }
        return;
    }

    state.drag = None;
    let entry_name = drag
        .entry_name
        .clone()
        .or_else(|| state.active_entry.clone());
    let expected_identity = Some((drag.callee_name.as_str(), &drag.invocation_span));

    if drag.current_rect != drag.start_rect
        && let Some(doc) = project.documents.get(&drag.doc_path)
        && doc.source_generation == drag.source_generation
        && quick_hash(&doc.source) == drag.source_hash
    {
        let path = drag.doc_path.clone();
        let source = doc.source.clone();
        let env = state.build_preview_environment(&project, &source);
        match drag.kind {
            UiDragKind::Move if drag.is_flow_child => {
                // Flow children ONLY reorder among siblings — never silently converted to `.position`.
                // Evaluate target slot against the immutable pre-drag layout snapshot (P1-14) and
                // verify source+destination identities on the authoritative parse (R2-P0-1).
                if let Some(target_idx) = compute_flow_drop_sibling_index(
                    &drag.layout_snapshot,
                    drag.widget_id,
                    drag.current_rect,
                ) && let Some((updated, new_id)) = reorder_widget_to_sibling_index_with_env(
                    &source,
                    &drag.layout_snapshot,
                    drag.widget_id,
                    target_idx,
                    &env,
                ) && updated != source
                {
                    state.selected_widget = Some(new_id);
                    apply_ui_source_edit(&mut project, &mut state, updated);
                } else {
                    // Restore authoritative Taffy preview rect if dropped in place or failed.
                    state.model = drag.layout_snapshot;
                    state.canvas_dirty = true;
                }
            }
            UiDragKind::Move => {
                if let Ok(updated) = apply_canvas_move_via_hks_in_entry_with_env(
                    &source,
                    &path,
                    entry_name.as_deref(),
                    drag.widget_id,
                    expected_identity,
                    &env,
                    drag.current_rect[0],
                    drag.current_rect[1],
                ) && updated != source
                {
                    apply_ui_source_edit(&mut project, &mut state, updated);
                } else {
                    state.model = drag.layout_snapshot;
                    state.canvas_dirty = true;
                }
            }
            UiDragKind::Resize => {
                let changed_w = (drag.current_rect[2] - drag.start_rect[2]).abs() >= 0.5;
                let changed_h = (drag.current_rect[3] - drag.start_rect[3]).abs() >= 0.5;
                if let Ok(updated) = apply_canvas_resize_via_hks_in_entry_with_env(
                    &source,
                    &path,
                    entry_name.as_deref(),
                    drag.widget_id,
                    expected_identity,
                    &env,
                    changed_w.then_some(drag.current_rect[2]),
                    changed_h.then_some(drag.current_rect[3]),
                ) && updated != source
                {
                    apply_ui_source_edit(&mut project, &mut state, updated);
                } else {
                    state.model = drag.layout_snapshot;
                    state.canvas_dirty = true;
                }
            }
        }
    } else {
        // Restore visual box if mouse was dragged and returned to start_rect.
        state.canvas_dirty = true;
    }
}

pub(crate) fn compute_flow_drop_sibling_index(
    snapshot: &crate::model::ui_document::UiDocumentModel,
    widget_id: usize,
    dragged_rect: [f32; 4],
) -> Option<usize> {
    let node = snapshot.node(widget_id)?;
    let parent_id = node.parent_id?;
    let parent = snapshot.node(parent_id)?;
    if parent.children.len() < 2 {
        return None;
    }
    let cx = dragged_rect[0] + dragged_rect[2] * 0.5;
    let cy = dragged_rect[1] + dragged_rect[3] * 0.5;
    let is_row = parent.kind == UiWidgetKind::Row;
    let is_grid = parent.kind == UiWidgetKind::Grid;

    if is_grid {
        let orig_r = node.resolved_rect;
        let ox = orig_r[0] + orig_r[2] * 0.5;
        let oy = orig_r[1] + orig_r[3] * 0.5;
        let orig_dist = (cx - ox).powi(2) + (cy - oy).powi(2);

        let mut best_idx: Option<usize> = None;
        let mut best_dist = f32::INFINITY;
        for (idx, &sid) in parent.children.iter().enumerate() {
            if sid == widget_id {
                continue;
            }
            let Some(sib) = snapshot.node(sid) else {
                continue;
            };
            if sib.kind.is_control_flow() || sib.layout.position.is_some() {
                continue;
            }
            let sr = sib.resolved_rect;
            let sx = sr[0] + sr[2] * 0.5;
            let sy = sr[1] + sr[3] * 0.5;
            let d = (cx - sx).powi(2) + (cy - sy).powi(2);
            if d < best_dist {
                best_dist = d;
                best_idx = Some(idx);
            }
        }
        return best_idx.filter(|_| best_dist < orig_dist);
    }

    let mut target = 0usize;
    for (idx, &sid) in parent.children.iter().enumerate() {
        if sid == widget_id {
            continue;
        }
        let Some(sib) = snapshot.node(sid) else {
            continue;
        };
        if sib.kind.is_control_flow() || sib.layout.position.is_some() {
            continue;
        }
        let sr = sib.resolved_rect;
        let mid = if is_row {
            sr[0] + sr[2] * 0.5
        } else {
            sr[1] + sr[3] * 0.5
        };
        let drag_coord = if is_row { cx } else { cy };
        if drag_coord > mid {
            target = idx + 1;
        }
    }
    let cur_idx = parent.children.iter().position(|&id| id == widget_id)?;
    if target > cur_idx {
        target = target.saturating_sub(1);
    }
    Some(target.min(parent.children.len().saturating_sub(1)))
}
