use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::EditableText;
use bevy::ui::UiGlobalTransform;
use crate::model::EditorProject;
use crate::theme::colors;
use crate::ui::multi_window::{DetachablePanel, PanelWindowQuery};
use super::MIN_ZOOM;
use super::components::{GraphPortDragHandle, GraphPortRowMeta, GraphViewport};
use super::rebuild::active_display_graph;
use super::state::{ContextMenuTarget, GraphCanvasView, GraphContextMenuState, WireDragState};
use crate::ui::widgets::OverlayStack;

pub(super) fn handle_graph_shortcuts(
    view_mode: Option<Res<crate::ui::start_screen::AppViewMode>>,
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    editable: Query<(), Or<(With<EditableText>, With<crate::ui::script_editor::CodeEditorSurface>)>>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
    mut menu: ResMut<GraphContextMenuState>,
    overlays: Option<Res<OverlayStack>>,
) {
    if view_mode.as_deref() == Some(&crate::ui::start_screen::AppViewMode::Hub) {
        return;
    }
    if keys.just_pressed(KeyCode::Escape) && view.wire_drag.is_some() {
        view.wire_drag = None;
        return;
    }
    // Any open shared overlay (graph context menu included) owns this Escape press: the
    // `OverlayStack` dismisses only the topmost layer, so no graph-level Escape action runs.
    if keys.just_pressed(KeyCode::Escape)
        && overlays
            .as_deref()
            .is_some_and(|stack| stack.escaped_this_frame || !stack.entries.is_empty())
    {
        return;
    }
    if keys.just_pressed(KeyCode::Escape) && menu.open {
        // Fallback for hosts without `EditorWidgetsPlugin`.
        menu.close();
        return;
    }
    if keys.just_pressed(KeyCode::Escape) && view.expanded_portal_target.is_some() {
        view.expanded_portal_target = None;
        view.hovered_portal_channel = None;
        view.hovered_portal_edge = None;
        return;
    }
    if focus.get().is_some_and(|e| editable.contains(e)) {
        return;
    }
    let no_mod = !keys.any_pressed([
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
        KeyCode::AltLeft,
        KeyCode::AltRight,
    ]);
    if no_mod && keys.just_pressed(KeyCode::KeyF) {
        if let Some(sel_id) = project.selected_graph_node.as_deref() {
            let graph = active_display_graph(&project);
            if let Some(node) = graph.node(sel_id) {
                let vp_size = q_vp
                    .single()
                    .map(|c| c.size() * c.inverse_scale_factor())
                    .unwrap_or(Vec2::new(720.0, 340.0));
                view.target_zoom = view.target_zoom.clamp(0.82, 1.12);
                let center_world = node.position + Vec2::new(118.0, 64.0);
                view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
            }
        }
        return;
    }
    if no_mod && keys.just_pressed(KeyCode::KeyA) {
        let graph = active_display_graph(&project);
        if !graph.nodes.is_empty() {
            let mut min_pt = Vec2::splat(f32::MAX);
            let mut max_pt = Vec2::splat(f32::MIN);
            for node in &graph.nodes {
                min_pt = min_pt.min(node.position);
                max_pt = max_pt.max(node.position + Vec2::new(240.0, 160.0));
            }
            let bounds = (max_pt - min_pt).max(Vec2::splat(100.0));
            let vp_size = q_vp
                .single()
                .map(|c| c.size() * c.inverse_scale_factor())
                .unwrap_or(Vec2::new(720.0, 340.0));
            let scale_x = (vp_size.x - 48.0) / bounds.x;
            let scale_y = (vp_size.y - 48.0) / bounds.y;
            view.target_zoom = scale_x.min(scale_y).clamp(MIN_ZOOM, 1.25);
            let center_world = (min_pt + max_pt) * 0.5;
            view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
        }
        return;
    }
    if keys.just_pressed(KeyCode::Escape) && project.step_up_graph_scope() {
        view.multi_selected_nodes.clear();
        view.target_offset = Vec2::new(24.0, 48.0);
        view.target_zoom = 0.92;
    }
}

pub(super) fn on_port_drag_over(
    over: On<PointerOver>,
    mut q: Query<(&GraphPortDragHandle, &mut BackgroundColor, &mut BorderColor)>,
) {
    if let Ok((_h, mut bg, mut border)) = q.get_mut(over.event_target()) {
        bg.0 = colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.45);
        *border = BorderColor::all(colors::GRAPH_NODE_SELECTED_BORDER);
    }
}

pub(super) fn on_port_drag_out(
    out: On<PointerOut>,
    mut q: Query<(&GraphPortDragHandle, &mut BackgroundColor, &mut BorderColor)>,
) {
    if let Ok((h, mut bg, mut border)) = q.get_mut(out.event_target()) {
        bg.0 = colors::GRAPH_BG;
        *border = BorderColor::all(h.base_border);
    }
}

pub(super) fn on_port_drag_press(
    mut press: On<PointerPress>,
    handles: Query<&GraphPortDragHandle>,
    panel_win: PanelWindowQuery,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    mut view: ResMut<GraphCanvasView>,
    mut menu: ResMut<GraphContextMenuState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(handle) = handles.get(press.event_target()) else {
        return;
    };
    if handle.source_line == 0 {
        return;
    }
    press.propagate(false);
    menu.close();
    view.panning = false;
    view.dragging_node = None;
    view.dragging_minimap = false;

    let local_pos = q_vp
        .single()
        .ok()
        .and_then(|(vp, tf)| {
            let cursor = panel_win.cursor(DetachablePanel::NodeGraph)?;
            let vp_top_left = tf.to_scale_angle_translation().2 - vp.size() * 0.5;
            let inv = vp.inverse_scale_factor();
            let scale = if inv > 0.0 { 1.0 / inv } else { 1.0 };
            Some((cursor * scale - vp_top_left) * inv)
        })
        .unwrap_or(Vec2::ZERO);

    view.wire_drag = Some(WireDragState {
        source_script: handle.source_script.clone(),
        source_node_id: handle.source_node_id.clone(),
        source_port_index: handle.port_index,
        source_line: handle.source_line,
        is_call: handle.is_call,
        start_screen_logical: local_pos,
        cursor_screen_logical: local_pos,
        hovered_target: None,
    });
}

pub(super) fn on_port_row_press(
    mut press: On<PointerPress>,
    rows: Query<&GraphPortRowMeta>,
    keys: Res<ButtonInput<KeyCode>>,
    panel_win: PanelWindowQuery,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    mut view: ResMut<GraphCanvasView>,
    mut project: ResMut<EditorProject>,
    mut menu: ResMut<GraphContextMenuState>,
) {
    let Ok(meta) = rows.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let alt_held = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    if press.button == PointerButton::Secondary {
        if let Ok((vp, tf)) = q_vp.single()
            && let Some(cursor) = panel_win.cursor(DetachablePanel::NodeGraph)
        {
            let vp_top_left = tf.to_scale_angle_translation().2 - vp.size() * 0.5;
            let inv = vp.inverse_scale_factor();
            let scale = if inv > 0.0 { 1.0 / inv } else { 1.0 };
            let local_pos = (cursor * scale - vp_top_left) * inv;
            let world_pos = (local_pos - view.offset) / view.zoom.max(MIN_ZOOM);
            menu.open_at(
                local_pos,
                world_pos,
                ContextMenuTarget::PortEdge {
                    source_script: meta.source_script.clone(),
                    source_line: meta.source_line,
                    target_script: meta.target_script.clone(),
                    target_node_id: meta.target_node_id.clone(),
                    is_call: meta.is_call,
                    is_unconnected: meta.is_unconnected,
                },
            );
        }
    } else if press.button == PointerButton::Primary {
        menu.close();
        if alt_held && !meta.is_unconnected && meta.source_line > 0 {
            project.set_connection_target_at_line(&meta.source_script, meta.source_line, None);
            return;
        }
        // Pressing an unconnected port row starts dragging immediately AND selects its line.
        if meta.is_unconnected && meta.source_line > 0 {
            project.jump_to_script_line(&meta.source_script, meta.source_line);
            view.panning = false;
            view.dragging_node = None;
            view.dragging_minimap = false;
            let local_pos = q_vp
                .single()
                .ok()
                .and_then(|(vp, tf)| {
                    let cursor = panel_win.cursor(DetachablePanel::NodeGraph)?;
                    let vp_top_left = tf.to_scale_angle_translation().2 - vp.size() * 0.5;
                    let inv = vp.inverse_scale_factor();
                    let scale = if inv > 0.0 { 1.0 / inv } else { 1.0 };
                    Some((cursor * scale - vp_top_left) * inv)
                })
                .unwrap_or(Vec2::ZERO);
            view.wire_drag = Some(WireDragState {
                source_script: meta.source_script.clone(),
                source_node_id: meta.source_node_id.clone(),
                source_port_index: meta.port_index,
                source_line: meta.source_line,
                is_call: meta.is_call,
                start_screen_logical: local_pos,
                cursor_screen_logical: local_pos,
                hovered_target: None,
            });
            return;
        }
        if meta.source_line > 0 {
            project.jump_to_script_line(&meta.source_script, meta.source_line);
        } else if let Some(line) =
            project.find_connection_line(&meta.source_script, &meta.target_script, meta.is_call)
        {
            project.jump_to_script_line(&meta.source_script, line);
        }
    }
}
