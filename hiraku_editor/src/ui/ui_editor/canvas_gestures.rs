use super::components::{UiCanvasWidgetBox, UiCodeEditorInput, UiDraftField, UiDraftInput};
use super::state::{UiDragKind, UiEditorState, apply_ui_source_edit};
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::EditorProject;
use crate::model::ui_document::update_widget_rect;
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

    let scale = state.canvas_scale.max(0.05);
    if mouse.pressed(MouseButton::Left) {
        if moved && let Some(cursor) = panel_win.cursor(DetachablePanel::UiEditor) {
            let delta = (cursor - drag.start_cursor) / scale;
            match drag.kind {
                UiDragKind::Move => {
                    drag.current_rect[0] = (drag.start_rect[0] + delta.x).round();
                    drag.current_rect[1] = (drag.start_rect[1] + delta.y).round();
                }
                UiDragKind::Resize => {
                    drag.current_rect[2] = (drag.start_rect[2] + delta.x).round().max(16.0);
                    drag.current_rect[3] = (drag.start_rect[3] + delta.y).round().max(16.0);
                }
            }
            if let Some(n) = state.model.nodes.get_mut(drag.widget_id) {
                n.resolved_rect = drag.current_rect;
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
            state.drag = Some(drag);
            redraw.write(RequestRedraw);
        }
        return;
    }

    state.drag = None;
    if drag.current_rect != drag.start_rect
        && let Some(path) = state.active_doc.clone()
        && let Some(source) = project.documents.get(&path).map(|d| d.source.clone())
        && let Some(node) = state.model.node(drag.widget_id).cloned()
    {
        let updated = update_widget_rect(
            &source,
            &node,
            drag.parent_rect,
            drag.current_rect[0],
            drag.current_rect[1],
            drag.current_rect[2],
            drag.current_rect[3],
        );
        if updated != source {
            apply_ui_source_edit(&mut project, &mut state, updated);
        }
    }
}
