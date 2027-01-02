use bevy::input::mouse::{MouseMotion, MouseScrollUnit, MouseWheel};
use bevy::picking::hover::HoverMap;
use bevy::prelude::*;
use bevy::ui::UiGlobalTransform;
use bevy::window::RequestRedraw;
use crate::model::EditorProject;
use crate::ui::multi_window::{DetachablePanel, PanelWindowQuery};
use super::{MAX_ZOOM, MIN_ZOOM};
use super::components::{GraphNodeAnim, GraphNodeCard, GraphViewport, NodeGraphPanelRoot};
use super::selection::NodeGraphVisibility;
use super::state::{ContextMenuTarget, GraphCanvasView, GraphContextMenuState, GraphSyncState};
use crate::ui::widgets::Overlay;

/// True when the pointer currently hovers any shared overlay (context menu, dropdown, popover).
/// Wheel input over an overlay belongs to it and must never zoom the graph behind it.
pub(super) fn pointer_over_overlay(
    hover_map: &HoverMap,
    parents: &Query<&ChildOf>,
    overlays: &Query<(), With<Overlay>>,
) -> bool {
    hover_map.values().any(|map| {
        map.keys().any(|&ent| {
            overlays.contains(ent) || parents.iter_ancestors(ent).any(|a| overlays.contains(a))
        })
    })
}

pub(super) fn handle_graph_pan_zoom_and_node_drag(
    view_mode: Option<Res<crate::ui::start_screen::AppViewMode>>,
    hover_map: Res<HoverMap>,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    mut motion: MessageReader<MouseMotion>,
    mut wheel: MessageReader<MouseWheel>,
    panel_win: PanelWindowQuery,
    parents: Query<&ChildOf>,
    overlays: Query<(), With<Overlay>>,
    q_vp: Query<(Entity, &ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    mut view: ResMut<GraphCanvasView>,
    mut project: ResMut<EditorProject>,
    mut sync: ResMut<GraphSyncState>,
    mut menu: ResMut<GraphContextMenuState>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut q_cards: Query<(
        &GraphNodeCard,
        &mut Node,
        &mut GraphNodeAnim,
        &ComputedNode,
        &UiGlobalTransform,
    )>,
) {
    if view_mode.as_deref() == Some(&crate::ui::start_screen::AppViewMode::Hub) {
        motion.clear();
        wheel.clear();
        return;
    }
    let mut mouse_delta = Vec2::ZERO;
    for ev in motion.read() {
        mouse_delta += ev.delta;
    }

    // Handle active drag-to-connect wire authoring before normal pan/node drag.
    if view.wire_drag.is_some() {
        if let Ok((_vp_e, vp_computed, vp_tf)) = q_vp.single() {
            let vp_size = vp_computed.size();
            let vp_top_left = vp_tf.to_scale_angle_translation().2 - vp_size * 0.5;
            let inv = vp_computed.inverse_scale_factor();
            let scale = if inv > 0.0 { 1.0 / inv } else { 1.0 };
            if let Some(cursor_logical) = panel_win.cursor(DetachablePanel::NodeGraph)
            {
                let cursor_phys = cursor_logical * scale;
                let local_logical = (cursor_phys - vp_top_left) * inv;
                let source_node_id = view
                    .wire_drag
                    .as_ref()
                    .map(|d| d.source_node_id.clone())
                    .unwrap_or_default();
                let mut hovered_target: Option<(String, String)> = None;
                for (card, _, _, c_comp, c_tf) in &q_cards {
                    if card.node_id == source_node_id {
                        continue;
                    }
                    let sz = c_comp.size();
                    if sz.x <= 1.0 || sz.y <= 1.0 {
                        continue;
                    }
                    let (c_scale, _, c_center) = c_tf.to_scale_angle_translation();
                    let half = Vec2::new(sz.x * c_scale.x.abs(), sz.y * c_scale.y.abs()) * 0.5
                        + Vec2::splat(10.0 * scale);
                    if (cursor_phys.x - c_center.x).abs() <= half.x
                        && (cursor_phys.y - c_center.y).abs() <= half.y
                    {
                        let target_script = card
                            .primary_script
                            .clone()
                            .or_else(|| card.member_scripts.first().cloned());
                        if let Some(ts) = target_script {
                            hovered_target = Some((card.node_id.clone(), ts));
                            break;
                        }
                    }
                }
                if let Some(drag) = view.wire_drag.as_mut() {
                    drag.cursor_screen_logical = local_logical;
                    drag.hovered_target = hovered_target;
                }
            }
        }

        if !mouse_buttons.pressed(MouseButton::Left) {
            if let Some(drag) = view.wire_drag.take() {
                redraw.write(RequestRedraw);
                let world_pos = (drag.cursor_screen_logical - view.offset) / view.zoom.max(MIN_ZOOM);
                if let Some((_, target_script)) = drag.hovered_target {
                    if target_script != drag.source_script && drag.source_line > 0 {
                        project.set_connection_target_at_line(
                            &drag.source_script,
                            drag.source_line,
                            Some(&target_script),
                        );
                    }
                } else if (drag.cursor_screen_logical - drag.start_screen_logical).length() > 28.0
                    && drag.source_line > 0
                {
                    menu.open_at(
                        drag.cursor_screen_logical,
                        world_pos,
                        ContextMenuTarget::ConnectNewScript {
                            source_script: drag.source_script,
                            source_line: drag.source_line,
                            is_call: drag.is_call,
                        },
                    );
                }
            }
        }
        return;
    }

    if !mouse_buttons.pressed(MouseButton::Left) && !mouse_buttons.pressed(MouseButton::Middle) {
        if view.panning || view.dragging_node.is_some() || view.dragging_minimap {
            view.panning = false;
            view.dragging_node = None;
            view.dragging_minimap = false;
        }
    } else if !mouse_buttons.pressed(MouseButton::Left)
        && (view.dragging_node.is_some() || view.dragging_minimap)
    {
        view.dragging_node = None;
        view.dragging_minimap = false;
    }

    // Minimap viewport frame dragging (steady world-space pan using scale locked at press).
    if view.dragging_minimap {
        if mouse_delta != Vec2::ZERO {
            menu.close();
            let zoom = view.zoom.max(MIN_ZOOM);
            let scale = view.drag_minimap_scale.max(0.0005);
            let world_delta = mouse_delta / scale;
            view.offset -= world_delta * zoom;
            view.target_offset = view.offset;
        }
    } else if let Some(node_id) = view.dragging_node.clone() {
        if mouse_delta != Vec2::ZERO {
            menu.close();
            let world_delta = mouse_delta / view.zoom.max(MIN_ZOOM);
            let group_drag = view.multi_selected_nodes.contains(&node_id)
                && view.multi_selected_nodes.len() > 1;
            let mut moved: Vec<(String, Vec2)> = Vec::new();
            for (card, mut style, mut anim, _, _) in &mut q_cards {
                let should_move = if group_drag {
                    view.multi_selected_nodes.contains(&card.node_id)
                } else {
                    card.node_id == node_id
                };
                if should_move {
                    let new_pos = anim.current + world_delta;
                    anim.current = new_pos;
                    anim.target = new_pos;
                    style.left = px(new_pos.x);
                    style.top = px(new_pos.y);
                    moved.push((card.node_id.clone(), new_pos));
                }
            }
            for (moved_id, new_pos) in moved {
                project.set_node_position(moved_id.clone(), new_pos);
                sync.last_rendered_positions.insert(moved_id, new_pos);
                sync.pending_camera_sync = sync.pending_camera_sync.max(1);
            }
        }
    } else if view.panning && mouse_delta != Vec2::ZERO {
        menu.close();
        view.offset += mouse_delta;
        view.target_offset = view.offset;
    }

    // Wheel zoom when cursor hovers inside GraphViewport (smoothly damped toward target).
    let Ok((vp_entity, vp_computed, vp_tf)) = q_vp.single() else {
        return;
    };
    let mut scroll_y = 0.0f32;
    for ev in wheel.read() {
        scroll_y += match ev.unit {
            MouseScrollUnit::Line => ev.y,
            MouseScrollUnit::Pixel => ev.y / 40.0,
        };
    }
    if scroll_y.abs() < f32::EPSILON {
        return;
    }
    if pointer_over_overlay(&hover_map, &parents, &overlays) {
        return;
    }

    let hovered = hover_map.values().any(|map| {
        map.keys().any(|&ent| {
            ent == vp_entity || parents.iter_ancestors(ent).any(|a| a == vp_entity)
        })
    });
    if !hovered {
        return;
    }

    menu.close();
    let old_zoom = view.target_zoom;
    let new_zoom = (old_zoom * (1.0 + scroll_y * 0.12)).clamp(MIN_ZOOM, MAX_ZOOM);
    if (new_zoom - old_zoom).abs() > f32::EPSILON {
        let inv = vp_computed.inverse_scale_factor();
        let vp_logical = vp_computed.size() * inv;
        let anchor = panel_win
            .cursor(DetachablePanel::NodeGraph)
            .map(|cursor| {
                let vp_top_left =
                    (vp_tf.to_scale_angle_translation().2 - vp_computed.size() * 0.5) * inv;
                (cursor - vp_top_left).clamp(Vec2::ZERO, vp_logical)
            })
            .unwrap_or(vp_logical * 0.5);
        let world_anchor = (anchor - view.target_offset) / old_zoom.max(MIN_ZOOM);
        view.target_zoom = new_zoom;
        view.target_offset = anchor - world_anchor * new_zoom;
    }
}

/// Steps coupled camera `(offset, zoom)` damping by `factor`, guaranteeing both components
/// stay linearly coupled and snap together only when screen-space error is sub-pixel everywhere
/// (eliminating the end-of-zoom jump when far away from the origin / entry block).
pub(super) fn step_coupled_camera_damping(view: &mut GraphCanvasView, factor: f32) -> bool {
    let offset_err = view.offset.distance(view.target_offset);
    let zoom_err = (view.zoom - view.target_zoom).abs();
    let world_dist = (view.offset.length() / view.zoom.max(MIN_ZOOM))
        .max(view.target_offset.length() / view.target_zoom.max(MIN_ZOOM))
        .max(400.0);
    let zoom_pixel_err = zoom_err * world_dist;

    if offset_err > 0.12 || zoom_pixel_err > 0.12 {
        view.offset = view.offset.lerp(view.target_offset, factor);
        view.zoom += (view.target_zoom - view.zoom) * factor;
        true
    } else if view.offset != view.target_offset || view.zoom != view.target_zoom {
        view.offset = view.target_offset;
        view.zoom = view.target_zoom;
        true
    } else {
        false
    }
}

/// Smoothly damps graph camera pan/zoom and auto-layout node card positions at 60/120fps.
pub(super) fn animate_graph_camera_and_nodes(
    graph_vis: NodeGraphVisibility,
    time: Res<Time>,
    mut view: ResMut<GraphCanvasView>,
    mut sync: ResMut<GraphSyncState>,
    mut q_cards: Query<
        (&GraphNodeCard, &mut Node, &mut GraphNodeAnim),
        (Without<NodeGraphPanelRoot>, Without<GraphViewport>),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let panel_active = graph_vis.is_active();
    if !panel_active {
        if view.offset != view.target_offset || view.zoom != view.target_zoom {
            view.offset = view.target_offset;
            view.zoom = view.target_zoom;
        }
        for (card, mut style, mut anim) in &mut q_cards {
            if anim.current != anim.target {
                anim.current = anim.target;
                style.left = px(anim.current.x);
                style.top = px(anim.current.y);
                sync.last_rendered_positions
                    .insert(card.node_id.clone(), anim.current);
                sync.pending_camera_sync = sync.pending_camera_sync.max(1);
            }
        }
        return;
    }

    let dt = time.delta_secs().clamp(0.0, 0.05);
    let factor = 1.0 - (-16.0 * dt).exp();
    let mut animating = if view.offset != view.target_offset || view.zoom != view.target_zoom {
        step_coupled_camera_damping(&mut view, factor)
    } else {
        false
    };

    for (card, mut style, mut anim) in &mut q_cards {
        if anim.current.distance(anim.target) > 0.25 {
            anim.current = anim.current.lerp(anim.target, factor);
            style.left = px(anim.current.x);
            style.top = px(anim.current.y);
            sync.last_rendered_positions
                .insert(card.node_id.clone(), anim.current);
            sync.pending_camera_sync = sync.pending_camera_sync.max(1);
            animating = true;
        } else if anim.current != anim.target {
            anim.current = anim.target;
            style.left = px(anim.current.x);
            style.top = px(anim.current.y);
            sync.last_rendered_positions
                .insert(card.node_id.clone(), anim.current);
            sync.pending_camera_sync = sync.pending_camera_sync.max(1);
        }
    }

    if animating {
        redraw.write(RequestRedraw);
    }
}
