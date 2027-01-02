use bevy::ecs::system::SystemParam;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::ui::UiGlobalTransform;
use bevy::window::{RequestRedraw, SystemCursorIcon};
use crate::theme::{color_to_linear_vec4, colors};
use crate::ui::viewport::ViewportPlaybackState;
use hiraku_engine::runtime_control::RuntimeControlStatus;
use super::{MIN_ZOOM, REROUTE_WORLD_OFFSET_X, reroute_dot_visual_diameter_px};
use super::components::{
    GraphGroupBadge, GraphGroupFrameView, GraphGroupLabel, GraphInputPortAnchor, GraphNodeCard,
    GraphOutputPortAnchor, GraphRerouteDot, GraphViewport, GraphWirePortalPill, GraphWireView,
    NodeGraphPanelRoot, PORTAL_PALETTE, PortalPillDot, PortalPillText, WireRole,
};
use super::materials::ConnectionMaterial;
use super::selection::{NodeGraphVisibility, is_runtime_actively_playing, wire_style_params};
use super::state::GraphCanvasView;
use super::wire_bezier::{
    CardOccluderPhys, TruncatedEdgeMeta, apply_wire_bezier, compute_full_wire_bezier,
    compute_normal_wire_dx, cubic_approx_len, find_prefix_stub_t, find_suffix_stub_t,
    split_cubic_prefix, split_cubic_suffix,
};

pub(super) struct RerouteNodeMeta {
    pub(super) reroute_pos: Vec2,
    pub(super) dst_center: Vec2,
    pub(super) all_call: bool,
    pub(super) all_cond: bool,
    pub(super) any_selected: bool,
    pub(super) any_playing: bool,
    pub(super) portal_count: usize,
    pub(super) portal_num: usize,
    pub(super) portal_accent: Color,
    pub(super) single_portal_source_id: Option<String>,
}

#[derive(SystemParam)]
#[allow(clippy::type_complexity)]
pub(super) struct WireOverlayQueries<'w, 's> {
    pub(super) pills: Query<
        'w,
        's,
        (
            &'static mut GraphWirePortalPill,
            &'static mut Node,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
            &'static ComputedNode,
        ),
        (
            Without<GraphViewport>,
            Without<NodeGraphPanelRoot>,
            Without<GraphWireView>,
            Without<PortalPillDot>,
            Without<GraphGroupFrameView>,
            Without<GraphGroupBadge>,
            Without<GraphNodeCard>,
            Without<GraphRerouteDot>,
        ),
    >,
    pub(super) pill_dots: Query<
        'w,
        's,
        (&'static PortalPillDot, &'static mut Node, &'static mut BackgroundColor),
        (
            Without<GraphViewport>,
            Without<NodeGraphPanelRoot>,
            Without<GraphWirePortalPill>,
            Without<GraphWireView>,
            Without<GraphGroupFrameView>,
            Without<GraphGroupBadge>,
            Without<GraphNodeCard>,
            Without<GraphRerouteDot>,
        ),
    >,
    pub(super) pill_texts: Query<
        'w,
        's,
        (&'static PortalPillText, &'static mut Text, &'static mut TextFont),
        Without<GraphGroupLabel>,
    >,
    pub(super) reroutes: Query<
        'w,
        's,
        (
            &'static mut GraphRerouteDot,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
            &'static mut EntityCursor,
            &'static UiGlobalTransform,
        ),
        (
            Without<GraphViewport>,
            Without<GraphWireView>,
            Without<GraphWirePortalPill>,
            Without<PortalPillDot>,
            Without<GraphGroupFrameView>,
            Without<GraphGroupBadge>,
            Without<GraphNodeCard>,
        ),
    >,
    pub(super) group_badges: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<GraphGroupBadge>,
            Without<GraphViewport>,
            Without<NodeGraphPanelRoot>,
            Without<GraphWireView>,
            Without<GraphWirePortalPill>,
            Without<PortalPillDot>,
            Without<GraphGroupFrameView>,
            Without<GraphNodeCard>,
            Without<GraphRerouteDot>,
        ),
    >,
    pub(super) group_labels: Query<
        'w,
        's,
        (&'static GraphGroupLabel, &'static mut TextFont),
        Without<PortalPillText>,
    >,
}

/// Runs in `PostUpdate` right after `UiSystems::Layout` so every Bezier wire, Reroute dot,
/// and portal badge matches the exact physical-pixel centers of its port dots on the same frame.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn update_wire_endpoints(
    graph_vis: NodeGraphVisibility,
    playback: Option<Res<ViewportPlaybackState>>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    view: Res<GraphCanvasView>,
    time: Res<Time>,
    mut materials: ResMut<Assets<ConnectionMaterial>>,
    mut q_wires: Query<
        (
            &mut GraphWireView,
            &MaterialNode<ConnectionMaterial>,
            &mut Node,
            &mut Visibility,
            &ComputedNode,
            &UiGlobalTransform,
        ),
        (
            Without<GraphViewport>,
            Without<NodeGraphPanelRoot>,
            Without<GraphWirePortalPill>,
            Without<PortalPillDot>,
            Without<GraphGroupFrameView>,
            Without<GraphGroupBadge>,
            Without<GraphNodeCard>,
            Without<GraphRerouteDot>,
        ),
    >,
    mut overlays: WireOverlayQueries,
    mut q_group_frames: Query<
        (&GraphGroupFrameView, &mut Node, &mut Visibility),
        (
            Without<GraphViewport>,
            Without<NodeGraphPanelRoot>,
            Without<GraphWireView>,
            Without<GraphWirePortalPill>,
            Without<PortalPillDot>,
            Without<GraphGroupBadge>,
            Without<GraphNodeCard>,
            Without<GraphRerouteDot>,
        ),
    >,
    q_cards: Query<
        (&GraphNodeCard, &ComputedNode, &UiGlobalTransform),
        (
            Without<GraphViewport>,
            Without<NodeGraphPanelRoot>,
            Without<GraphWireView>,
            Without<GraphWirePortalPill>,
            Without<PortalPillDot>,
            Without<GraphGroupFrameView>,
            Without<GraphGroupBadge>,
            Without<GraphRerouteDot>,
        ),
    >,
    q_outputs: Query<(&GraphOutputPortAnchor, &UiGlobalTransform)>,
    q_inputs: Query<(&GraphInputPortAnchor, &UiGlobalTransform)>,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !graph_vis.is_active() {
        return;
    }
    let Ok((vp_computed, vp_tf)) = q_vp.single() else {
        return;
    };
    let (_s, _a, vp_center) = vp_tf.to_scale_angle_translation();
    let vp_size = vp_computed.size();
    if vp_size.x <= 1.0 || vp_size.y <= 1.0 {
        return;
    }
    let vp_top_left = vp_center - vp_size * 0.5;
    let inv = vp_computed.inverse_scale_factor();
    let scale_factor = if inv > 0.0 { 1.0 / inv } else { 1.0 };
    let elapsed = time.elapsed_secs();
    let actively_playing =
        is_runtime_actively_playing(playback.as_deref(), runtime_status.as_deref());

    // Index live card selection, playing state, physical AABBs, and inflated capsule occluders.
    let zoom = view.zoom.max(MIN_ZOOM);
    let occ_pad_x = 12.0 * zoom * scale_factor;
    let occ_pad_y = 14.0 * zoom * scale_factor;
    let occ_fade_phys = 40.0 * zoom * scale_factor;
    let occ_corner_cap_phys = 3.2 * occ_pad_x;

    let mut selected_ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut playing_ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut card_rects: std::collections::HashMap<&str, (Vec2, Vec2)> =
        std::collections::HashMap::new();
    let mut card_occluders: Vec<CardOccluderPhys<'_>> = Vec::new();
    for (card, computed, tf) in &q_cards {
        if card.is_selected {
            selected_ids.insert(card.node_id.as_str());
        }
        if card.is_playing {
            playing_ids.insert(card.node_id.as_str());
        }
        let sz = computed.size();
        if sz.x > 1.0 && sz.y > 1.0 {
            let (scale, _a, center) = tf.to_scale_angle_translation();
            let half = Vec2::new(sz.x * scale.x.abs(), sz.y * scale.y.abs()) * 0.5;
            card_rects.insert(card.node_id.as_str(), (center - half, center + half));
            card_occluders.push(CardOccluderPhys {
                node_id: card.node_id.as_str(),
                center,
                inflated_half: half + Vec2::new(occ_pad_x, occ_pad_y),
            });
        }
    }

    // Update non-blocking translucent loop/group backdrop frames around their member cards,
    // scaling frame chrome and title badges smoothly with canvas zoom.
    let group_ui_scale = zoom.clamp(0.42, 1.85);
    let desired_frame_pad = UiRect::all(px((6.0 * group_ui_scale).round().max(2.0)));
    let desired_frame_border = UiRect::all(px((1.5 * group_ui_scale).clamp(1.0, 2.5)));
    let desired_frame_radius = BorderRadius::all(px((10.0 * group_ui_scale).round().max(4.0)));
    for (frame, mut style, mut vis) in &mut q_group_frames {
        let mut min_p = Vec2::splat(f32::INFINITY);
        let mut max_p = Vec2::splat(f32::NEG_INFINITY);
        let mut found = false;
        for id in &frame.member_node_ids {
            if let Some(&(tl, br)) = card_rects.get(id.as_str()) {
                min_p = min_p.min(tl);
                max_p = max_p.max(br);
                found = true;
            }
        }
        if !found {
            if *vis != Visibility::Hidden {
                *vis = Visibility::Hidden;
            }
            continue;
        }
        let nest = frame.extra_nesting_levels as f32;
        let pad_side = (18.0 + nest * 12.0) * zoom * scale_factor;
        let pad_bottom = (16.0 + nest * 12.0) * zoom * scale_factor;
        let pad_top = (36.0 + nest * 24.0) * zoom * scale_factor;
        let f_min = (min_p - Vec2::new(pad_side, pad_top)) - vp_top_left;
        let f_max = (max_p + Vec2::new(pad_side, pad_bottom)) - vp_top_left;

        if f_max.x < 0.0 || f_max.y < 0.0 || f_min.x > vp_size.x || f_min.y > vp_size.y {
            if *vis != Visibility::Hidden {
                *vis = Visibility::Hidden;
            }
            continue;
        }
        if *vis != Visibility::Inherited {
            *vis = Visibility::Inherited;
        }
        let desired_left = px((f_min.x * inv).floor());
        let desired_top = px((f_min.y * inv).floor());
        let desired_w = px(((f_max.x - f_min.x) * inv).ceil().max(40.0 * group_ui_scale));
        let desired_h = px(((f_max.y - f_min.y) * inv).ceil().max(40.0 * group_ui_scale));
        if style.left != desired_left
            || style.top != desired_top
            || style.width != desired_w
            || style.height != desired_h
            || style.padding != desired_frame_pad
            || style.border != desired_frame_border
            || style.border_radius != desired_frame_radius
        {
            style.left = desired_left;
            style.top = desired_top;
            style.width = desired_w;
            style.height = desired_h;
            style.padding = desired_frame_pad;
            style.border = desired_frame_border;
            style.border_radius = desired_frame_radius;
        }
    }
    let desired_badge_pad = UiRect::axes(
        px((7.0 * group_ui_scale).round().max(3.0)),
        px((2.0 * group_ui_scale).round().max(1.0)),
    );
    let desired_badge_gap = px((5.0 * group_ui_scale).round().max(2.0));
    let desired_badge_radius = BorderRadius::all(px((5.0 * group_ui_scale).round().max(2.0)));
    for mut badge_style in &mut overlays.group_badges {
        if badge_style.padding != desired_badge_pad
            || badge_style.column_gap != desired_badge_gap
            || badge_style.border_radius != desired_badge_radius
        {
            badge_style.padding = desired_badge_pad;
            badge_style.column_gap = desired_badge_gap;
            badge_style.border_radius = desired_badge_radius;
        }
    }
    for (label, mut font) in &mut overlays.group_labels {
        let target_px = (label.base_size * group_ui_scale).clamp(6.0, 20.0);
        let desired_fs = FontSize::Px((target_px * 2.0).round() * 0.5);
        if font.font_size != desired_fs {
            font.font_size = desired_fs;
        }
    }

    // Index port anchors once per frame in O(N + P) so wire tracking stays O(W).
    let mut outputs_map: std::collections::HashMap<(&str, usize), Vec2> =
        std::collections::HashMap::new();
    for (anchor, tf) in &q_outputs {
        outputs_map.insert(
            (anchor.node_id.as_str(), anchor.port_index),
            tf.to_scale_angle_translation().2,
        );
    }
    let mut inputs_map: std::collections::HashMap<(&str, Option<&str>), Vec2> =
        std::collections::HashMap::new();
    for (anchor, tf) in &q_inputs {
        inputs_map.insert(
            (anchor.node_id.as_str(), anchor.script_path.as_deref()),
            tf.to_scale_angle_translation().2,
        );
    }

    let world_scale = (view.zoom.max(MIN_ZOOM) * scale_factor).max(0.01);
    let stub_len_phys = 80.0 * world_scale;
    let active_motion = view.panning
        || view.dragging_minimap
        || view.dragging_node.is_some()
        || view.offset != view.target_offset
        || view.zoom != view.target_zoom;
    let pad_phys = (if active_motion { 120.0 } else { 24.0 }) * scale_factor;
    let reroute_offset_phys = REROUTE_WORLD_OFFSET_X * world_scale;

    // Pass 0: Locate all merge-junction Reroute dots (one per multi-input target anchor),
    // reading each world-space `GraphRerouteDot`'s exact same-frame `UiGlobalTransform` center.
    let mut reroute_dot_centers: std::collections::HashMap<(String, String), Vec2> =
        std::collections::HashMap::new();
    for (dot, _, _, _, dot_tf) in &overlays.reroutes {
        reroute_dot_centers.insert(
            dot.target_channel_key.clone(),
            dot_tf.to_scale_angle_translation().2,
        );
    }
    let mut reroute_map: std::collections::BTreeMap<(String, String), RerouteNodeMeta> =
        std::collections::BTreeMap::new();
    for (wire, _, _, _, _, _) in &q_wires {
        if wire.role != WireRole::RerouteTrunk {
            continue;
        }
        let Some(dst_center) = inputs_map
            .get(&(wire.target_node_id.as_str(), Some(wire.target_script.as_str())))
            .or_else(|| inputs_map.get(&(wire.target_node_id.as_str(), None)))
            .copied()
        else {
            continue;
        };
        let key = (wire.target_node_id.clone(), wire.target_script.clone());
        let reroute_pos = reroute_dot_centers.get(&key).copied().unwrap_or_else(|| {
            let card_left_phys = card_rects
                .get(wire.target_node_id.as_str())
                .map(|(tl, _)| tl.x)
                .unwrap_or(dst_center.x - 16.0 * world_scale);
            Vec2::new(card_left_phys - reroute_offset_phys, dst_center.y)
        });
        let dst_sel = selected_ids.contains(wire.target_node_id.as_str());
        let dst_play = playing_ids.contains(wire.target_node_id.as_str());
        reroute_map.insert(
            key,
            RerouteNodeMeta {
                reroute_pos,
                dst_center,
                all_call: true,
                all_cond: true,
                any_selected: dst_sel,
                any_playing: dst_play,
                portal_count: 0,
                portal_num: 0,
                portal_accent: PORTAL_PALETTE[0],
                single_portal_source_id: None,
            },
        );
    }

    // Pass 1: Classify which full edges are truncated into paired portals (with hysteresis),
    // routing all multi-input edges directly into their target's Reroute dot.
    let mut truncated_map: std::collections::BTreeMap<usize, TruncatedEdgeMeta> =
        std::collections::BTreeMap::new();
    for (mut wire, _, _, _, _, _) in &mut q_wires {
        if wire.role != WireRole::Full {
            continue;
        }
        let Some(&src_center) =
            outputs_map.get(&(wire.source_node_id.as_str(), wire.source_port_index))
        else {
            continue;
        };
        let Some(raw_dst_center) = inputs_map
            .get(&(wire.target_node_id.as_str(), Some(wire.target_script.as_str())))
            .or_else(|| inputs_map.get(&(wire.target_node_id.as_str(), None)))
            .copied()
        else {
            continue;
        };

        let ch_key = (wire.target_node_id.clone(), wire.target_script.clone());
        let effective_dst = if let Some(rr) = reroute_map.get_mut(&ch_key) {
            rr.all_call &= wire.is_call;
            rr.all_cond &= wire.conditional && !wire.is_call;
            if selected_ids.contains(wire.source_node_id.as_str()) {
                rr.any_selected = true;
            }
            if playing_ids.contains(wire.source_node_id.as_str()) {
                rr.any_playing = true;
            }
            rr.reroute_pos
        } else {
            raw_dst_center
        };

        let world_delta = (effective_dst - src_center) / world_scale;
        let world_dist = world_delta.length();
        let is_truncated = if wire.was_truncated {
            world_delta.x < -140.0 || world_dist > 920.0
        } else {
            world_delta.x < -220.0 || world_dist > 1050.0
        };
        wire.was_truncated = is_truncated;
        if is_truncated {
            let full_curve =
                compute_full_wire_bezier(src_center, effective_dst, world_scale, 0.0);
            let t_src = find_prefix_stub_t(
                full_curve.0,
                full_curve.1,
                full_curve.2,
                full_curve.3,
                stub_len_phys,
                world_scale,
            );
            let t_dst = find_suffix_stub_t(
                full_curve.0,
                full_curve.1,
                full_curve.2,
                full_curve.3,
                stub_len_phys,
                world_scale,
            );
            let src_stub = split_cubic_prefix(
                full_curve.0,
                full_curve.1,
                full_curve.2,
                full_curve.3,
                t_src,
            );
            let dst_stub = split_cubic_suffix(
                full_curve.0,
                full_curve.1,
                full_curve.2,
                full_curve.3,
                t_dst,
            );
            if let Some(rr) = reroute_map.get_mut(&ch_key) {
                rr.portal_count += 1;
                if rr.portal_count == 1 {
                    rr.single_portal_source_id = Some(wire.source_node_id.clone());
                } else {
                    rr.single_portal_source_id = None;
                }
            }
            truncated_map.insert(
                wire.edge_key,
                TruncatedEdgeMeta {
                    src_center,
                    dst_center: effective_dst,
                    src_card_rect: card_rects.get(wire.source_node_id.as_str()).copied(),
                    dst_card_rect: card_rects.get(wire.target_node_id.as_str()).copied(),
                    target_channel_key: ch_key,
                    full_curve,
                    src_stub,
                    dst_stub,
                    is_call: wire.is_call,
                    conditional: wire.conditional,
                    show_target_end: true,
                    channel_count: 1,
                    channel_expanded: false,
                    merged_all_call: wire.is_call,
                    merged_all_cond: wire.conditional,
                    portal_num: 0,
                    accent: PORTAL_PALETTE[0],
                },
            );
        }
    }

    // Group truncated edges by target channel `(target_node_id, target_script)`:
    // - If a target has a merge-junction Reroute dot (`>= 2` incoming edges), the Reroute dot
    //   itself displays the channel number `(1)` when collapsed, and clicking it splits out all
    //   incoming portals as fanned large pills curving straight into the Reroute dot!
    let mut target_channels: std::collections::BTreeMap<(String, String), Vec<usize>> =
        std::collections::BTreeMap::new();
    for (&edge_key, meta) in &truncated_map {
        target_channels
            .entry(meta.target_channel_key.clone())
            .or_default()
            .push(edge_key);
    }
    for (ch_idx, (ch_key, keys)) in target_channels.iter_mut().enumerate() {
        let channel_num = ch_idx + 1;
        let base_accent = PORTAL_PALETTE[ch_idx % PORTAL_PALETTE.len()];
        let count = keys.len();
        keys.sort_by(|a, b| {
            let ya = truncated_map.get(a).map_or(0.0, |m| m.src_center.y);
            let yb = truncated_map.get(b).map_or(0.0, |m| m.src_center.y);
            ya.total_cmp(&yb).then_with(|| a.cmp(b))
        });

        let has_reroute = reroute_map.contains_key(ch_key);
        let is_expanded = count > 1 && view.expanded_portal_target.as_ref() == Some(ch_key);
        let all_call = keys
            .iter()
            .all(|k| truncated_map.get(k).is_some_and(|m| m.is_call));
        let all_cond = keys
            .iter()
            .all(|k| truncated_map.get(k).is_some_and(|m| m.conditional && !m.is_call));

        if let Some(rr) = reroute_map.get_mut(ch_key) {
            rr.portal_num = channel_num;
            rr.portal_accent = base_accent;
        }

        for (slot, &edge_key) in keys.iter().enumerate() {
            let Some(meta) = truncated_map.get_mut(&edge_key) else {
                continue;
            };
            meta.portal_num = channel_num;
            meta.channel_count = count;
            meta.channel_expanded = is_expanded;
            meta.merged_all_call = all_call;
            meta.merged_all_cond = all_cond;

            if has_reroute {
                if !is_expanded {
                    // Collapsed Reroute hub: render the small merge Reroute dot `●` + trunk wire
                    // into the card, AND extend a fading incoming stub + compact pill to its left
                    // (matching normal portal wires).
                    meta.accent = base_accent;
                    meta.show_target_end = slot == 0;
                    if slot == 0 && count > 1 {
                        let reach_x = 54.0 * world_scale;
                        let stub_start = Vec2::new(meta.dst_center.x - reach_x, meta.dst_center.y);
                        let handle_x = reach_x * 0.45;
                        meta.dst_stub = (
                            stub_start,
                            stub_start + Vec2::new(handle_x, 0.0),
                            meta.dst_center - Vec2::new(handle_x, 0.0),
                            meta.dst_center,
                        );
                    }
                } else {
                    // Expanded/split: fan individual large source pills cleanly into the Reroute dot!
                    meta.accent = PORTAL_PALETTE[(ch_idx + slot) % PORTAL_PALETTE.len()];
                    meta.show_target_end = true;
                    let fan_pill_scale = zoom.clamp(0.48, 1.70);
                    let fan_pill_h = (20.0 * fan_pill_scale).round().clamp(11.0, 34.0);
                    let slot_pitch_phys = (fan_pill_h + (8.0 * fan_pill_scale).clamp(4.0, 12.0)) * scale_factor;
                    let fan_y = (slot as f32 - (count as f32 - 1.0) * 0.5) * slot_pitch_phys;
                    let reach_x = (64.0 * zoom.max(0.55)) * scale_factor;
                    let stub_start =
                        Vec2::new(meta.dst_center.x - reach_x, meta.dst_center.y + fan_y);
                    let handle_x = reach_x * 0.52;
                    meta.dst_stub = (
                        stub_start,
                        stub_start + Vec2::new(handle_x, 0.0),
                        meta.dst_center - Vec2::new(handle_x, 0.0),
                        meta.dst_center,
                    );
                }
            } else {
                // Single-input target (no Reroute dot).
                meta.accent = base_accent;
                meta.show_target_end = true;
            }
        }
    }

    // Pass 2: Update all GPU Bezier wires (full wires, hover previews, fading portal stubs, external rays, drag preview).
    let mut drag_preview_active = false;
    for (wire, mat_node, mut style, mut vis, wire_computed, wire_tf) in &mut q_wires {
        match wire.role {
            WireRole::DragPreview => {
                let Some(drag) = &view.wire_drag else {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                };
                let src_center = outputs_map
                    .get(&(drag.source_node_id.as_str(), drag.source_port_index))
                    .copied()
                    .unwrap_or_else(|| vp_top_left + drag.start_screen_logical * scale_factor);
                let dst_center = drag
                    .hovered_target
                    .as_ref()
                    .and_then(|(tid, tscript)| {
                        inputs_map
                            .get(&(tid.as_str(), Some(tscript.as_str())))
                            .or_else(|| inputs_map.get(&(tid.as_str(), None)))
                            .copied()
                    })
                    .unwrap_or_else(|| vp_top_left + drag.cursor_screen_logical * scale_factor);
                let (p0, p1, p2, p3) =
                    compute_full_wire_bezier(src_center, dst_center, world_scale, 0.0);
                let preview_color = if drag.is_call {
                    colors::WIRE_CALL
                } else if drag.hovered_target.is_some() {
                    colors::PLAY_GREEN
                } else {
                    colors::GRAPH_NODE_SELECTED_BORDER
                };
                let span_len = (dst_center - src_center).length().max(40.0);
                let width = (2.8 * zoom).clamp(1.8, 4.4) * scale_factor;
                let dash_count = (span_len / (16.0 * scale_factor)).clamp(3.0, 28.0);
                apply_wire_bezier(
                    p0,
                    p1,
                    p2,
                    p3,
                    color_to_linear_vec4(preview_color),
                    width,
                    dash_count,
                    if drag.is_call { 0.45 } else { 0.72 },
                    elapsed * 2.2,
                    0.0,
                    "",
                    "",
                    &[],
                    occ_fade_phys,
                    occ_corner_cap_phys,
                    0.0,
                    vp_top_left,
                    vp_size,
                    inv,
                    scale_factor,
                    pad_phys,
                    &mat_node.0,
                    &mut style,
                    &mut vis,
                    wire_computed,
                    wire_tf,
                    &mut materials,
                );
                drag_preview_active = true;
            }
            WireRole::ExternalExit => {
                let Some(&src_center) =
                    outputs_map.get(&(wire.source_node_id.as_str(), wire.source_port_index))
                else {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                };
                let ray_len = 140.0 * world_scale;
                let dst_center = src_center + Vec2::new(ray_len, 0.0);
                let dx = ray_len * 0.42;
                let highlighted = selected_ids.contains(wire.source_node_id.as_str());
                let connected_to_playing =
                    actively_playing && playing_ids.contains(wire.source_node_id.as_str());
                let (color, width, dash_count, dash_ratio) = wire_style_params(
                    wire.is_call,
                    wire.conditional,
                    highlighted,
                    ray_len,
                    scale_factor,
                    zoom,
                );
                let dash_offset = if connected_to_playing {
                    elapsed * 1.45
                } else {
                    0.0
                };
                apply_wire_bezier(
                    src_center,
                    src_center + Vec2::new(dx, 0.0),
                    dst_center - Vec2::new(dx, 0.0),
                    dst_center,
                    color,
                    width,
                    dash_count,
                    dash_ratio,
                    dash_offset,
                    1.0,
                    wire.source_node_id.as_str(),
                    wire.target_node_id.as_str(),
                    &card_occluders,
                    occ_fade_phys,
                    occ_corner_cap_phys,
                    0.0,
                    vp_top_left,
                    vp_size,
                    inv,
                    scale_factor,
                    pad_phys,
                    &mat_node.0,
                    &mut style,
                    &mut vis,
                    wire_computed,
                    wire_tf,
                    &mut materials,
                );
            }
            WireRole::Full => {
                if let Some(meta) = truncated_map.get(&wire.edge_key) {
                    let edge_hovered = view.hovered_portal_edge == Some(wire.edge_key)
                        || view.hovered_portal_channel.as_ref() == Some(&meta.target_channel_key);
                    if edge_hovered {
                        let (p0, p1, p2, p3) = meta.full_curve;
                        let approx_len = cubic_approx_len(p0, p1, p2, p3);
                        let (mut color, width, dash_count, dash_ratio) = wire_style_params(
                            wire.is_call,
                            wire.conditional,
                            true,
                            approx_len,
                            scale_factor,
                            zoom,
                        );
                        // Reveal the full curve cleanly with subtle transparency over occluded nodes.
                        color.w *= 0.84;
                        let connected_to_playing = actively_playing
                            && (playing_ids.contains(wire.source_node_id.as_str())
                                || playing_ids.contains(wire.target_node_id.as_str()));
                        let dash_offset = if connected_to_playing {
                            elapsed * 1.85
                        } else {
                            0.0
                        };
                        apply_wire_bezier(
                            p0,
                            p1,
                            p2,
                            p3,
                            color,
                            width,
                            dash_count,
                            dash_ratio,
                            dash_offset,
                            0.0,
                            wire.source_node_id.as_str(),
                            wire.target_node_id.as_str(),
                            &card_occluders,
                            occ_fade_phys,
                            occ_corner_cap_phys,
                            0.14,
                            vp_top_left,
                            vp_size,
                            inv,
                            scale_factor,
                            pad_phys,
                            &mat_node.0,
                            &mut style,
                            &mut vis,
                            wire_computed,
                            wire_tf,
                            &mut materials,
                        );
                    } else if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                }

                let Some(&src_center) =
                    outputs_map.get(&(wire.source_node_id.as_str(), wire.source_port_index))
                else {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                };
                let Some(raw_dst_center) = inputs_map
                    .get(&(wire.target_node_id.as_str(), Some(wire.target_script.as_str())))
                    .or_else(|| inputs_map.get(&(wire.target_node_id.as_str(), None)))
                    .copied()
                else {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                };
                // Route normal fan-in wires smoothly into the target's merge Reroute dot when present.
                let ch_key = (wire.target_node_id.clone(), wire.target_script.clone());
                let dst_center = reroute_map
                    .get(&ch_key)
                    .map_or(raw_dst_center, |rr| rr.reroute_pos);
                let dx = compute_normal_wire_dx(src_center, dst_center, world_scale);
                let p1 = src_center + Vec2::new(dx, 0.0);
                let p2 = dst_center - Vec2::new(dx, 0.0);
                let approx_len = cubic_approx_len(src_center, p1, p2, dst_center);
                let highlighted = selected_ids.contains(wire.source_node_id.as_str())
                    || selected_ids.contains(wire.target_node_id.as_str());
                let connected_to_playing = actively_playing
                    && (playing_ids.contains(wire.source_node_id.as_str())
                        || playing_ids.contains(wire.target_node_id.as_str()));
                let (color, width, dash_count, dash_ratio) = wire_style_params(
                    wire.is_call,
                    wire.conditional,
                    highlighted,
                    approx_len,
                    scale_factor,
                    zoom,
                );
                let dash_offset = if connected_to_playing {
                    elapsed * 1.45
                } else {
                    0.0
                };
                apply_wire_bezier(
                    src_center,
                    p1,
                    p2,
                    dst_center,
                    color,
                    width,
                    dash_count,
                    dash_ratio,
                    dash_offset,
                    0.0,
                    wire.source_node_id.as_str(),
                    wire.target_node_id.as_str(),
                    &card_occluders,
                    occ_fade_phys,
                    occ_corner_cap_phys,
                    0.0,
                    vp_top_left,
                    vp_size,
                    inv,
                    scale_factor,
                    pad_phys,
                    &mat_node.0,
                    &mut style,
                    &mut vis,
                    wire_computed,
                    wire_tf,
                    &mut materials,
                );
            }
            WireRole::PortalSourceStub | WireRole::PortalTargetStub => {
                let Some(meta) = truncated_map.get(&wire.edge_key) else {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                };
                if wire.role == WireRole::PortalTargetStub && !meta.show_target_end {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                }
                // Hide redundant stubs while the full wire is revealed on hover to prevent double-blending.
                let is_hovered = view.hovered_portal_edge == Some(wire.edge_key)
                    || view.hovered_portal_channel.as_ref() == Some(&meta.target_channel_key);
                if is_hovered {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                }
                let highlighted = selected_ids.contains(wire.source_node_id.as_str())
                    || selected_ids.contains(wire.target_node_id.as_str());
                let connected_to_playing = actively_playing
                    && (playing_ids.contains(wire.source_node_id.as_str())
                        || playing_ids.contains(wire.target_node_id.as_str()));
                let ((p0, p1, p2, p3), fade_end, stub_is_call, stub_cond) =
                    if wire.role == WireRole::PortalSourceStub {
                        (meta.src_stub, 1.0_f32, wire.is_call, wire.conditional)
                    } else if meta.channel_count > 1 && !meta.channel_expanded {
                        (
                            meta.dst_stub,
                            -1.0_f32,
                            meta.merged_all_call,
                            meta.merged_all_cond,
                        )
                    } else {
                        (meta.dst_stub, -1.0_f32, wire.is_call, wire.conditional)
                    };
                let approx_len = cubic_approx_len(p0, p1, p2, p3);
                // Preserve exact `goto` (solid) / `conditional` (dashed green) / `call` (dashed cyan) semantics!
                let (color, width, dash_count, dash_ratio) = wire_style_params(
                    stub_is_call,
                    stub_cond,
                    highlighted,
                    approx_len,
                    scale_factor,
                    zoom,
                );
                let dash_offset = if connected_to_playing {
                    elapsed * 1.65
                } else {
                    0.0
                };
                apply_wire_bezier(
                    p0,
                    p1,
                    p2,
                    p3,
                    color,
                    width,
                    dash_count,
                    dash_ratio,
                    dash_offset,
                    fade_end,
                    wire.source_node_id.as_str(),
                    wire.target_node_id.as_str(),
                    &card_occluders,
                    occ_fade_phys,
                    occ_corner_cap_phys,
                    0.0,
                    vp_top_left,
                    vp_size,
                    inv,
                    scale_factor,
                    pad_phys,
                    &mat_node.0,
                    &mut style,
                    &mut vis,
                    wire_computed,
                    wire_tf,
                    &mut materials,
                );
            }
            WireRole::AsyncTaskLink => {
                let is_active = view.hovered_task_handle.as_deref()
                    == Some(wire.target_script.as_str())
                    || view.selected_task_handle.as_deref()
                        == Some(wire.target_script.as_str());
                if !is_active {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                }
                let (Some(&(src_min, src_max)), Some(&(dst_min, dst_max))) = (
                    card_rects.get(wire.source_node_id.as_str()),
                    card_rects.get(wire.target_node_id.as_str()),
                ) else {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                };
                let connected_to_playing = actively_playing
                    && (playing_ids.contains(wire.source_node_id.as_str())
                        || playing_ids.contains(wire.target_node_id.as_str()));
                let dash_offset = if connected_to_playing {
                    elapsed * 1.65
                } else {
                    0.0
                };
                let p0 = Vec2::new((src_min.x + src_max.x) * 0.5, src_min.y);
                let p3 = Vec2::new((dst_min.x + dst_max.x) * 0.5, dst_min.y);
                let dist = p0.distance(p3);
                let lift = (dist * 0.24).clamp(40.0, 150.0) * scale_factor;
                let top_y = p0.y.min(p3.y) - lift;
                let p1 = Vec2::new(p0.x.lerp(p3.x, 0.28), top_y);
                let p2 = Vec2::new(p0.x.lerp(p3.x, 0.72), top_y);
                let approx_len = cubic_approx_len(p0, p1, p2, p3);
                let base_color =
                    crate::theme::color_to_linear_vec4(crate::model::task_color(wire.source_port_index));
                let dash_count = (approx_len / (16.0 * scale_factor)).clamp(5.0, 48.0);
                let width = (2.4 * zoom.clamp(0.55, 1.45)) * scale_factor;
                apply_wire_bezier(
                    p0,
                    p1,
                    p2,
                    p3,
                    base_color,
                    width,
                    dash_count,
                    0.55,
                    dash_offset,
                    0.0,
                    wire.source_node_id.as_str(),
                    wire.target_node_id.as_str(),
                    &card_occluders,
                    0.0,
                    occ_corner_cap_phys,
                    0.0,
                    vp_top_left,
                    vp_size,
                    inv,
                    scale_factor,
                    pad_phys,
                    &mat_node.0,
                    &mut style,
                    &mut vis,
                    wire_computed,
                    wire_tf,
                    &mut materials,
                );
            }
            WireRole::RerouteTrunk => {
                let ch_key = (wire.target_node_id.clone(), wire.target_script.clone());
                let Some(rr) = reroute_map.get(&ch_key) else {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                };
                let ch_hovered = view.hovered_portal_channel.as_ref() == Some(&ch_key)
                    || view.hovered_portal_edge.is_some_and(|ek| {
                        truncated_map
                            .get(&ek)
                            .is_some_and(|m| m.target_channel_key == ch_key)
                    });
                let highlighted = rr.any_selected || ch_hovered;
                let trunk_len = rr.reroute_pos.distance(rr.dst_center);
                let (color, width, dash_count, dash_ratio) = wire_style_params(
                    rr.all_call,
                    rr.all_cond,
                    highlighted,
                    trunk_len,
                    scale_factor,
                    zoom,
                );
                let dash_offset = if actively_playing && rr.any_playing {
                    elapsed * 1.45
                } else {
                    0.0
                };
                let p0 = rr.reroute_pos;
                let p3 = rr.dst_center;
                let p1 = p0.lerp(p3, 0.33);
                let p2 = p0.lerp(p3, 0.67);
                apply_wire_bezier(
                    p0,
                    p1,
                    p2,
                    p3,
                    color,
                    width,
                    dash_count,
                    dash_ratio,
                    dash_offset,
                    0.0,
                    wire.target_node_id.as_str(),
                    wire.target_node_id.as_str(),
                    &card_occluders,
                    occ_fade_phys,
                    occ_corner_cap_phys,
                    0.0,
                    vp_top_left,
                    vp_size,
                    inv,
                    scale_factor,
                    pad_phys,
                    &mat_node.0,
                    &mut style,
                    &mut vis,
                    wire_computed,
                    wire_tf,
                    &mut materials,
                );
            }
        }
    }

    // Pass 3: Position & style paired interactive Portal pills right at the curved stub tips.
    let hovered_edge_channel: Option<(String, String)> = view
        .hovered_portal_edge
        .and_then(|ek| truncated_map.get(&ek))
        .map(|m| m.target_channel_key.clone());

    let mut need_redraw = drag_preview_active;
    let margin_phys = 180.0 * scale_factor;
    let pill_scale = zoom.clamp(0.48, 1.70);
    let pill_h = (20.0 * pill_scale).round().clamp(11.0, 34.0);
    let half_h = pill_h * 0.5;
    let pill_pad_x = (6.0 * pill_scale).round().clamp(3.0, 11.0);
    let pill_gap = (5.0 * pill_scale).round().clamp(2.5, 9.0);
    let pill_border_w = (1.0 * pill_scale).clamp(0.8, 1.8);
    let desired_pill_h = px(pill_h);
    let desired_pill_pad = UiRect::axes(px(pill_pad_x), px(0.0));
    let desired_pill_gap = px(pill_gap);
    let desired_pill_border = UiRect::all(px(pill_border_w));
    let desired_pill_radius = BorderRadius::all(px(half_h));
    for (mut pill, mut style, mut bg, mut border, pill_computed) in &mut overlays.pills {
        let Some(meta) = truncated_map.get(&pill.edge_key) else {
            pill.is_merged_collapsed = false;
            if style.display != Display::None {
                style.display = Display::None;
            }
            continue;
        };
        if !pill.is_source_end && !meta.show_target_end {
            pill.is_merged_collapsed = false;
            if style.display != Display::None {
                style.display = Display::None;
            }
            continue;
        }
        pill.is_merged_collapsed =
            !pill.is_source_end && meta.channel_count > 1 && !meta.channel_expanded;

        let tip = if pill.is_source_end {
            meta.src_stub.3
        } else {
            meta.dst_stub.0
        };
        let tip_vp = tip - vp_top_left;
        if tip_vp.x < -margin_phys
            || tip_vp.y < -margin_phys
            || tip_vp.x > vp_size.x + margin_phys
            || tip_vp.y > vp_size.y + margin_phys
        {
            if style.display != Display::None {
                style.display = Display::None;
            }
            continue;
        }

        let just_shown = style.display == Display::None;
        if just_shown {
            style.display = Display::Flex;
            need_redraw = true;
        }
        let tip_logical = tip_vp * inv;
        let pill_w = if pill_computed.size().x > 1.0 {
            pill_computed.size().x * inv
        } else {
            need_redraw = true;
            64.0 * pill_scale
        };
        // Merged/expanded target pills attach flush to the left end of their horizontal fanned stub;
        // single curved stubs extend cleanly along their tangent with elbow clearance.
        let nudge_amt = 16.0 * pill_scale;
        let (extend_right, vertical_nudge) = if !pill.is_source_end && meta.channel_count > 1 {
            (false, 0.0)
        } else if pill.is_source_end {
            let turned_back = (meta.src_stub.3.x - meta.src_stub.2.x) < 0.0;
            let dy_dir = (meta.src_stub.3.y - meta.src_center.y).signum();
            let nudge = if turned_back {
                if dy_dir == 0.0 { nudge_amt } else { dy_dir * nudge_amt }
            } else {
                0.0
            };
            (!turned_back, nudge)
        } else {
            let turned_back = (meta.dst_stub.1.x - meta.dst_stub.0.x) < 0.0;
            let dy_dir = (meta.dst_stub.0.y - meta.dst_center.y).signum();
            let nudge = if turned_back {
                if dy_dir == 0.0 { -nudge_amt } else { dy_dir * nudge_amt }
            } else {
                0.0
            };
            (turned_back, nudge)
        };
        let attach_overlap = (2.0 * pill_scale).round().max(1.0);
        let mut pill_left = if extend_right {
            (tip_logical.x - attach_overlap).round()
        } else {
            (tip_logical.x - pill_w + attach_overlap).round()
        };
        let pill_top = (tip_logical.y - half_h + vertical_nudge).round();
        // Keep the pill strictly outside its own node card (and left of its Reroute dot if present).
        let card_clearance = (8.0 * pill_scale).round().max(4.0);
        let rr_visual_radius = reroute_dot_visual_diameter_px(zoom) * 0.5;
        let rr_clearance = (rr_visual_radius + (6.0 * pill_scale).max(3.0)).round();
        if pill.is_source_end {
            if let Some((tl, br)) = meta.src_card_rect {
                let card_top = (tl.y - vp_top_left.y) * inv;
                let card_bot = (br.y - vp_top_left.y) * inv;
                let card_right = (br.x - vp_top_left.x) * inv;
                if pill_top + pill_h > card_top - 4.0 && pill_top < card_bot + 4.0 {
                    pill_left = pill_left.max((card_right + card_clearance).round());
                }
            }
        } else if let Some(rr) = reroute_map.get(&meta.target_channel_key) {
            let rr_x = (rr.reroute_pos.x - vp_top_left.x) * inv;
            let rr_y = (rr.reroute_pos.y - vp_top_left.y) * inv;
            if pill_top + pill_h > rr_y - 12.0 * pill_scale && pill_top < rr_y + 12.0 * pill_scale {
                pill_left = pill_left.min((rr_x - pill_w - rr_clearance).round());
            }
        } else if let Some((tl, br)) = meta.dst_card_rect {
            let card_top = (tl.y - vp_top_left.y) * inv;
            let card_bot = (br.y - vp_top_left.y) * inv;
            let card_left = (tl.x - vp_top_left.x) * inv;
            if pill_top + pill_h > card_top - 4.0 && pill_top < card_bot + 4.0 {
                pill_left = pill_left.min((card_left - pill_w - card_clearance).round());
            }
        }
        let desired_left = px(pill_left);
        let desired_top = px(pill_top);
        if style.left != desired_left
            || style.top != desired_top
            || style.height != desired_pill_h
            || style.padding != desired_pill_pad
            || style.column_gap != desired_pill_gap
            || style.border != desired_pill_border
            || style.border_radius != desired_pill_radius
        {
            style.left = desired_left;
            style.top = desired_top;
            style.height = desired_pill_h;
            style.padding = desired_pill_pad;
            style.column_gap = desired_pill_gap;
            style.border = desired_pill_border;
            style.border_radius = desired_pill_radius;
        }

        let is_hovered = view.hovered_portal_edge == Some(pill.edge_key)
            || view.hovered_portal_channel.as_ref() == Some(&meta.target_channel_key)
            || (pill.is_merged_collapsed
                && hovered_edge_channel.as_ref() == Some(&meta.target_channel_key));
        let desired_bg = if is_hovered {
            meta.accent.with_alpha(0.24)
        } else if !pill.is_source_end && meta.channel_expanded {
            meta.accent.with_alpha(0.14)
        } else {
            Color::srgba(0.11, 0.125, 0.148, 0.94)
        };
        let desired_border = if is_hovered || (!pill.is_source_end && meta.channel_expanded) {
            meta.accent
        } else {
            meta.accent.with_alpha(0.68)
        };
        if bg.0 != desired_bg {
            bg.0 = desired_bg;
        }
        if border.top != desired_border {
            *border = BorderColor::all(desired_border);
        }
    }

    let dot_sz = (8.0 * pill_scale).round().clamp(4.0, 14.0);
    let desired_dot_w = px(dot_sz);
    let desired_dot_radius = BorderRadius::all(px(dot_sz * 0.5));
    for (dot, mut dot_style, mut bg) in &mut overlays.pill_dots {
        let Some(meta) = truncated_map.get(&dot.edge_key) else {
            continue;
        };
        if bg.0 != meta.accent {
            bg.0 = meta.accent;
        }
        if dot_style.width != desired_dot_w
            || dot_style.height != desired_dot_w
            || dot_style.border_radius != desired_dot_radius
        {
            dot_style.width = desired_dot_w;
            dot_style.height = desired_dot_w;
            dot_style.border_radius = desired_dot_radius;
        }
    }

    let compact_labels = view.zoom < 0.58;
    let pill_font_px = (((10.0 * pill_scale).clamp(6.5, 17.0)) * 2.0).round() * 0.5;
    let desired_pill_fs = FontSize::Px(pill_font_px);
    for (pt, mut text, mut font) in &mut overlays.pill_texts {
        let Some(meta) = truncated_map.get(&pt.edge_key) else {
            continue;
        };
        if font.font_size != desired_pill_fs {
            font.font_size = desired_pill_fs;
            need_redraw = true;
        }
        let flow = "→";
        let desired = if !pt.is_source_end && meta.channel_count > 1 && !meta.channel_expanded {
            if compact_labels {
                format!("{flow} {} ×{}", meta.portal_num, meta.channel_count)
            } else {
                format!("×{} {flow} {}", meta.channel_count, meta.portal_num)
            }
        } else if !pt.is_source_end && meta.channel_expanded {
            // Split target pills always show full source labels for easy identification.
            format!("{} {flow} {}", pt.partner_label, meta.portal_num)
        } else if compact_labels {
            if pt.is_source_end {
                format!("{} {flow}", meta.portal_num)
            } else {
                format!("{flow} {}", meta.portal_num)
            }
        } else if pt.is_source_end {
            format!("{} {flow} {}", meta.portal_num, pt.partner_label)
        } else {
            format!("{} {flow} {}", pt.partner_label, meta.portal_num)
        };
        if text.0 != desired {
            text.0 = desired;
            need_redraw = true;
        }
    }

    // Pass 4: Style world-space merge Reroute dots without mutating `Node` after `UiSystems::Layout`
    // (layout & `UiGlobalTransform` are driven in world space inside `GraphWorldLayer` before layout!).
    for (mut dot, mut bg, mut border, mut cursor, _) in &mut overlays.reroutes {
        let Some(rr) = reroute_map.get(&dot.target_channel_key) else {
            continue;
        };
        dot.portal_count = rr.portal_count;
        dot.single_portal_source_id = rr.single_portal_source_id.clone();

        let is_portal_hub = rr.portal_count > 0;
        let desired_cursor = if is_portal_hub {
            EntityCursor::System(SystemCursorIcon::Pointer)
        } else {
            EntityCursor::System(SystemCursorIcon::Default)
        };
        if *cursor != desired_cursor {
            *cursor = desired_cursor;
        }
        let is_expanded = is_portal_hub
            && rr.portal_count >= 2
            && view.expanded_portal_target.as_ref() == Some(&dot.target_channel_key);
        let is_hovered = is_portal_hub
            && (view.hovered_portal_channel.as_ref() == Some(&dot.target_channel_key)
                || hovered_edge_channel.as_ref() == Some(&dot.target_channel_key));

        let desired_bg = if is_portal_hub && (is_hovered || is_expanded) {
            rr.portal_accent.with_alpha(0.55)
        } else if rr.any_selected {
            colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.35)
        } else {
            Color::srgba(0.14, 0.155, 0.18, 0.96)
        };
        let desired_border = if is_portal_hub {
            if is_hovered || is_expanded {
                rr.portal_accent
            } else {
                rr.portal_accent.with_alpha(0.86)
            }
        } else if rr.any_selected {
            colors::GRAPH_NODE_SELECTED_BORDER
        } else if rr.all_call {
            colors::WIRE_CALL
        } else if rr.all_cond {
            colors::WIRE_CONDITIONAL
        } else {
            colors::WIRE_DIRECT
        };
        if bg.0 != desired_bg {
            bg.0 = desired_bg;
        }
        if border.top != desired_border {
            *border = BorderColor::all(desired_border);
        }
    }

    if need_redraw {
        redraw.write(RequestRedraw);
    }
}
