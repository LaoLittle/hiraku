use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::ui::UiGlobalTransform;
use bevy::window::SystemCursorIcon;
use crate::theme::color_to_linear_vec4;
use crate::ui::multi_window::{DetachablePanel, PanelWindowQuery};
use super::{
    MINIMAP_H, MINIMAP_NODE_H, MINIMAP_NODE_W, MINIMAP_PAD, MINIMAP_W, MIN_ZOOM,
    reroute_dot_local_scale,
};
use super::components::{
    GraphGridSurface, GraphMinimapSurface, GraphMinimapViewportFrame, GraphNodeAnim, GraphNodeCard,
    GraphRerouteDot, GraphViewport, GraphWorldLayer, MinimapMaskStrip, MinimapNodeRect,
};
use super::materials::GraphGridMaterial;
use super::state::{GraphCanvasView, GraphSyncState};

pub(super) fn on_minimap_frame_press(
    mut press: On<PointerPress>,
    mut view: ResMut<GraphCanvasView>,
) {
    press.propagate(false);
    if press.button != PointerButton::Primary {
        return;
    }
    view.dragging_minimap = true;
    view.drag_minimap_scale = view.minimap_scale.max(0.0005);
    view.panning = false;
    view.dragging_node = None;
    view.target_offset = view.offset;
}

pub(super) fn on_minimap_frame_over(_: On<PointerOver>, mut view: ResMut<GraphCanvasView>) {
    view.minimap_frame_hovered = true;
}

pub(super) fn on_minimap_frame_out(_: On<PointerOut>, mut view: ResMut<GraphCanvasView>) {
    view.minimap_frame_hovered = false;
}

pub(super) fn on_minimap_surface_press(
    mut press: On<PointerPress>,
    panel_win: PanelWindowQuery,
    q_minimap: Query<(&ComputedNode, &UiGlobalTransform), With<GraphMinimapSurface>>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut view: ResMut<GraphCanvasView>,
) {
    press.propagate(false);
    if press.button != PointerButton::Primary {
        return;
    }
    let Some(cursor_logical) = panel_win.cursor(DetachablePanel::NodeGraph) else {
        return;
    };
    let Ok((mm_computed, mm_tf)) = q_minimap.single() else {
        return;
    };
    let vp_size = q_vp
        .single()
        .map(|c| c.size() * c.inverse_scale_factor())
        .unwrap_or(Vec2::new(720.0, 340.0));

    let (_s, _a, mm_center_phys) = mm_tf.to_scale_angle_translation();
    let mm_top_left_logical =
        (mm_center_phys - mm_computed.size() * 0.5) * mm_computed.inverse_scale_factor();
    let local_pos = cursor_logical - mm_top_left_logical;

    let scale = view.minimap_scale.max(0.0005);
    let world_target = view.minimap_origin + local_pos / scale;
    let zoom = view.zoom.max(MIN_ZOOM);
    let new_offset = vp_size * 0.5 - world_target * zoom;
    view.offset = new_offset;
    view.target_offset = new_offset;
    view.dragging_minimap = true;
    view.drag_minimap_scale = scale;
    view.panning = false;
    view.dragging_node = None;
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MinimapProjection {
    pub(super) world_origin: Vec2,
    pub(super) scale: f32,
}

/// Computes the ReactFlow-style dynamic union bounding box projection combining
/// all visible graph nodes AND the active camera viewport rectangle.
///
/// - Zooming out expands `vp_world`, causing the union to expand and nodes to shrink proportionally.
/// - Zooming in clamps the union to the node cluster so nodes stay crisp while the viewport cutout shrinks.
/// - Panning far away expands the union to keep both the node cluster and off-canvas viewport visible.
pub(super) fn compute_minimap_projection(
    nodes_min: Vec2,
    nodes_max: Vec2,
    vp_world_min: Vec2,
    vp_world_max: Vec2,
) -> MinimapProjection {
    let union_min = nodes_min.min(vp_world_min);
    let union_max = nodes_max.max(vp_world_max);
    let union_size = (union_max - union_min).max(Vec2::splat(120.0));
    let inner_w = (MINIMAP_W - MINIMAP_PAD * 2.0).max(20.0);
    let inner_h = (MINIMAP_H - MINIMAP_PAD * 2.0).max(20.0);
    let scale = (inner_w / union_size.x)
        .min(inner_h / union_size.y)
        .clamp(0.0005, 0.35);
    let union_center = (union_min + union_max) * 0.5;
    let minimap_center = Vec2::new(MINIMAP_W * 0.5, MINIMAP_H * 0.5);
    let world_origin = union_center - minimap_center / scale;
    MinimapProjection {
        world_origin,
        scale,
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn apply_canvas_transform_and_grid(
    theme: Option<Res<crate::theme::ThemeManager>>,
    mut view: ResMut<GraphCanvasView>,
    mut sync: ResMut<GraphSyncState>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut q_world: Query<&mut UiTransform, With<GraphWorldLayer>>,
    mut q_reroutes: Query<&mut UiTransform, (With<GraphRerouteDot>, Without<GraphWorldLayer>)>,
    q_grid: Query<&MaterialNode<GraphGridMaterial>, With<GraphGridSurface>>,
    mut grid_mats: ResMut<Assets<GraphGridMaterial>>,
    mut q_cards_vis: Query<(&GraphNodeCard, &GraphNodeAnim, &ComputedNode, &mut Visibility)>,
    mut q_minimap_nodes: Query<
        (&MinimapNodeRect, &mut Node),
        (Without<GraphMinimapViewportFrame>, Without<MinimapMaskStrip>),
    >,
    mut q_minimap_masks: Query<
        (&MinimapMaskStrip, &mut Node),
        (Without<GraphMinimapViewportFrame>, Without<MinimapNodeRect>),
    >,
    mut q_minimap_vp: Query<
        (
            &mut Node,
            &mut BackgroundColor,
            &mut BorderColor,
            &mut EntityCursor,
        ),
        (
            With<GraphMinimapViewportFrame>,
            Without<MinimapNodeRect>,
            Without<MinimapMaskStrip>,
        ),
    >,
) {
    let (scale_factor, vp_logical) = q_vp
        .single()
        .map(|c| {
            let inv = c.inverse_scale_factor();
            let sf = if inv > 0.0 { 1.0 / inv } else { 1.0 };
            (sf, c.size() * inv)
        })
        .unwrap_or((1.0, Vec2::new(720.0, 340.0)));

    let card_count = q_cards_vis.iter().len();
    let theme_changed = theme.as_ref().is_some_and(|t| t.is_changed());
    let changed = theme_changed
        || sync.pending_camera_sync > 0
        || sync.last_card_count != card_count
        || (sync.last_offset - view.offset).length_squared() > 1e-8
        || (sync.last_zoom - view.zoom).abs() > 1e-7
        || (sync.last_vp_logical - vp_logical).length_squared() > 0.25
        || (sync.last_scale_factor - scale_factor).abs() > 1e-4
        || sync.last_mm_hovered != view.minimap_frame_hovered
        || sync.last_mm_dragging != view.dragging_minimap;

    if !changed {
        return;
    }

    sync.pending_camera_sync = sync.pending_camera_sync.saturating_sub(1);
    sync.last_card_count = card_count;
    sync.last_offset = view.offset;
    sync.last_zoom = view.zoom;
    sync.last_vp_logical = vp_logical;
    sync.last_scale_factor = scale_factor;
    sync.last_mm_hovered = view.minimap_frame_hovered;
    sync.last_mm_dragging = view.dragging_minimap;

    if let Ok(mut tf) = q_world.single_mut() {
        let desired_trans = Val2::px(view.offset.x, view.offset.y);
        let desired_scale = Vec2::splat(view.zoom);
        if tf.translation != desired_trans {
            tf.translation = desired_trans;
        }
        if tf.scale != desired_scale {
            tf.scale = desired_scale;
        }
    }

    let desired_dot_scale = Vec2::splat(reroute_dot_local_scale(view.zoom));
    for mut dot_tf in &mut q_reroutes {
        if dot_tf.scale != desired_dot_scale {
            dot_tf.scale = desired_dot_scale;
        }
    }

    if let Ok(mat_node) = q_grid.single()
        && let Some(mut mat) = grid_mats.get_mut(&mat_node.0)
    {
        if let Some(theme) = theme.as_deref() {
            let desired_minor = color_to_linear_vec4(theme.active.graph_grid_minor);
            let desired_major = color_to_linear_vec4(theme.active.graph_grid_major);
            if mat.minor_color != desired_minor {
                mat.minor_color = desired_minor;
            }
            if mat.major_color != desired_major {
                mat.major_color = desired_major;
            }
        }
        let desired_off = view.offset * scale_factor;
        let desired_spacing = 24.0 * scale_factor;
        if mat.offset.distance_squared(desired_off) > 1e-4
            || (mat.zoom - view.zoom).abs() > 1e-5
            || (mat.spacing - desired_spacing).abs() > 1e-4
        {
            mat.offset = desired_off;
            mat.zoom = view.zoom;
            mat.spacing = desired_spacing;
        }
    }

    // Dynamic union bounding box Minimap update + viewport frustum culling of offscreen cards.
    // Hiding offscreen cards via `Visibility::Hidden` keeps their layout & `UiGlobalTransform`
    // valid for wire endpoint tracking while eliminating ~90% of `prepare_uinodes` / `clip_polygon`
    // CPU & GPU work on large 80+ node graphs.
    let zoom = view.zoom.max(MIN_ZOOM);
    let vp_world_min = -view.offset / zoom;
    let vp_world_sz = vp_logical / zoom;
    let vp_world_max = vp_world_min + vp_world_sz;
    let can_cull = vp_logical.x > 16.0 && vp_logical.y > 16.0;
    let cull_margin = 160.0f32;

    let mut live_positions: std::collections::HashMap<String, Vec2> =
        std::collections::HashMap::new();
    let mut nodes_min = Vec2::splat(f32::MAX);
    let mut nodes_max = Vec2::splat(f32::MIN);
    for (card, anim, computed, mut vis) in &mut q_cards_vis {
        live_positions.insert(card.node_id.clone(), anim.current);
        nodes_min = nodes_min.min(anim.current);
        nodes_max = nodes_max.max(anim.current + Vec2::new(MINIMAP_NODE_W, MINIMAP_NODE_H));

        if can_cull {
            let card_logical = computed.size() * computed.inverse_scale_factor();
            let card_w = if card_logical.x > 10.0 { card_logical.x } else { 244.0 };
            let card_h = if card_logical.y > 10.0 { card_logical.y } else { 240.0 };
            let screen_min = anim.current * view.zoom + view.offset;
            let screen_max = screen_min + Vec2::new(card_w, card_h) * view.zoom;
            let is_dragging = view.dragging_node.as_deref() == Some(card.node_id.as_str());
            let visible = is_dragging
                || (screen_max.x >= -cull_margin
                    && screen_max.y >= -cull_margin
                    && screen_min.x <= vp_logical.x + cull_margin
                    && screen_min.y <= vp_logical.y + cull_margin);
            let desired_vis = if visible {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            };
            if *vis != desired_vis {
                *vis = desired_vis;
            }
        }
    }
    if nodes_min.x > nodes_max.x {
        nodes_min = vp_world_min;
        nodes_max = vp_world_max;
    }

    let proj = compute_minimap_projection(nodes_min, nodes_max, vp_world_min, vp_world_max);
    view.minimap_origin = proj.world_origin;
    view.minimap_scale = proj.scale;

    // 1. Live-reposition & rescale every node silhouette in the Minimap (mutating only if changed).
    for (mm_rect, mut style) in &mut q_minimap_nodes {
        let world_pos = live_positions
            .get(mm_rect.node_id.as_str())
            .copied()
            .unwrap_or(mm_rect.fallback_pos);
        let mm_pos = (world_pos - proj.world_origin) * proj.scale;
        let w = (MINIMAP_NODE_W * proj.scale).max(3.0);
        let h = (MINIMAP_NODE_H * proj.scale).max(2.0);
        let dl = px(mm_pos.x);
        let dt = px(mm_pos.y);
        let dw = px(w);
        let dh = px(h);
        if style.left != dl || style.top != dt || style.width != dw || style.height != dh {
            style.left = dl;
            style.top = dt;
            style.width = dw;
            style.height = dh;
        }
    }

    // 2. Compute exact viewport cutout rectangle inside the Minimap.
    let raw_tl = (vp_world_min - proj.world_origin) * proj.scale;
    let raw_sz = vp_world_sz * proj.scale;
    let rw = raw_sz.x.clamp(12.0, MINIMAP_W);
    let rh = raw_sz.y.clamp(8.0, MINIMAP_H);
    let rx = raw_tl.x.clamp(0.0, (MINIMAP_W - rw).max(0.0));
    let ry = raw_tl.y.clamp(0.0, (MINIMAP_H - rh).max(0.0));

    // 3. Position the 4 inverted dark mask strips around the clear viewport cutout.
    for (&strip, mut style) in &mut q_minimap_masks {
        let (dl, dt, dw, dh) = match strip {
            MinimapMaskStrip::Top => (px(0.0), px(0.0), px(MINIMAP_W), px(ry.max(0.0))),
            MinimapMaskStrip::Bottom => {
                let top = (ry + rh).min(MINIMAP_H);
                (px(0.0), px(top), px(MINIMAP_W), px((MINIMAP_H - top).max(0.0)))
            }
            MinimapMaskStrip::Left => (px(0.0), px(ry), px(rx.max(0.0)), px(rh)),
            MinimapMaskStrip::Right => {
                let left = (rx + rw).min(MINIMAP_W);
                (px(left), px(ry), px((MINIMAP_W - left).max(0.0)), px(rh))
            }
        };
        if style.left != dl || style.top != dt || style.width != dw || style.height != dh {
            style.left = dl;
            style.top = dt;
            style.width = dw;
            style.height = dh;
        }
    }

    // 4. Update the draggable viewport cutout frame sitting cleanly over the clear region.
    if let Ok((mut frame, mut bg, mut border, mut cursor)) = q_minimap_vp.single_mut() {
        let dl = px(rx);
        let dt = px(ry);
        let dw = px(rw);
        let dh = px(rh);
        if frame.left != dl || frame.top != dt || frame.width != dw || frame.height != dh {
            frame.left = dl;
            frame.top = dt;
            frame.width = dw;
            frame.height = dh;
        }

        let (desired_bg, desired_border, desired_cursor) = if view.dragging_minimap {
            (
                Color::srgba(0.95, 0.97, 1.0, 0.10),
                BorderColor::all(Color::srgba(1.0, 1.0, 1.0, 0.85)),
                EntityCursor::System(SystemCursorIcon::Grabbing),
            )
        } else if view.minimap_frame_hovered {
            (
                Color::srgba(0.95, 0.97, 1.0, 0.05),
                BorderColor::all(Color::srgba(0.88, 0.94, 1.0, 0.65)),
                EntityCursor::System(SystemCursorIcon::Grab),
            )
        } else {
            (
                Color::NONE,
                BorderColor::all(Color::srgba(0.78, 0.84, 0.94, 0.35)),
                EntityCursor::System(SystemCursorIcon::Grab),
            )
        };
        if bg.0 != desired_bg {
            bg.0 = desired_bg;
        }
        if *border != desired_border {
            *border = desired_border;
        }
        if *cursor != desired_cursor {
            *cursor = desired_cursor;
        }
    }
}
