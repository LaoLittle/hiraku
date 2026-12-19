use super::components::{
    UiCanvasWidgetBox, UiCodeEditorInput, UiDraftField, UiDraftInput, UiInspectorBody,
    UiInspectorScrollArea, UiLeftBody, UiLeftScrollArea,
};
use super::state::{UiDragKind, UiEditorState, apply_ui_source_edit};
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::EditorProject;
use crate::model::ui_document::update_widget_rect;
use crate::ui::multi_window::{DetachablePanel, MultiWindowManager, PanelWindowQuery};
use crate::ui::start_screen::AppViewMode;
use bevy::input::mouse::{MouseMotion, MouseScrollUnit, MouseWheel};
use bevy::input_focus::InputFocus;
use bevy::picking::hover::HoverMap;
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
    q_input: Query<&EditableText, With<UiCodeEditorInput>>,
    mut project: ResMut<EditorProject>,
    state: Res<UiEditorState>,
) {
    if !state.code_mode || focus.get() != Some(change.event_target()) {
        return;
    }
    if let Ok(editable) = q_input.get(change.event_target()) {
        let new_src = editable.value().to_string();
        if let Some(path) = state.active_doc.clone()
            && project
                .documents
                .get(&path)
                .is_some_and(|d| d.source != new_src)
        {
            project.update_raw_source(&path, new_src);
        }
    }
}

pub(super) fn on_ui_draft_input_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q_inputs: Query<(&UiDraftInput, &EditableText)>,
    mut state: ResMut<UiEditorState>,
) {
    if focus.get() != Some(change.event_target()) {
        return;
    }
    let Ok((field, editable)) = q_inputs.get(change.event_target()) else {
        return;
    };
    let val = editable.value().to_string();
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

pub(super) fn handle_ui_editor_scroll(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    multi_window: Res<MultiWindowManager>,
    mut wheel: MessageReader<MouseWheel>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    mut q_left: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        (With<UiLeftScrollArea>, Without<UiInspectorScrollArea>),
    >,
    q_left_body: Query<
        &ComputedNode,
        (
            With<UiLeftBody>,
            Without<UiLeftScrollArea>,
            Without<UiInspectorScrollArea>,
        ),
    >,
    mut q_insp: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        (With<UiInspectorScrollArea>, Without<UiLeftScrollArea>),
    >,
    q_insp_body: Query<
        &ComputedNode,
        (
            With<UiInspectorBody>,
            Without<UiInspectorScrollArea>,
            Without<UiLeftScrollArea>,
        ),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let ui_active = *workspace_tab == WorkbenchWorkspaceTab::Ui
        || multi_window.is_detached(DetachablePanel::UiEditor);
    if *view_mode != AppViewMode::Workbench || !ui_active {
        wheel.clear();
        return;
    }
    let mut dy = 0.0f32;
    for ev in wheel.read() {
        dy += match ev.unit {
            MouseScrollUnit::Line => ev.y * 28.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    if dy.abs() < f32::EPSILON {
        return;
    }
    let is_hovered = |root: Entity| {
        hover_map.values().any(|m| {
            m.keys()
                .any(|&e| e == root || parents.iter_ancestors(e).any(|a| a == root))
        })
    };
    if let Ok((ent, comp, mut sp)) = q_left.single_mut()
        && is_hovered(ent)
    {
        let vh = (comp.size().y * comp.inverse_scale_factor() - 12.0).max(1.0);
        let ch = q_left_body
            .single()
            .ok()
            .map(|b| b.size().y * b.inverse_scale_factor())
            .unwrap_or(0.0);
        sp.y = (sp.y - dy).clamp(0.0, (ch - vh).max(0.0));
        redraw.write(RequestRedraw);
    }
    if let Ok((ent, comp, mut sp)) = q_insp.single_mut()
        && is_hovered(ent)
    {
        let vh = (comp.size().y * comp.inverse_scale_factor() - 12.0).max(1.0);
        let ch = q_insp_body
            .single()
            .ok()
            .map(|b| b.size().y * b.inverse_scale_factor())
            .unwrap_or(0.0);
        sp.y = (sp.y - dy).clamp(0.0, (ch - vh).max(0.0));
        redraw.write(RequestRedraw);
    }
}
