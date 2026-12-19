use bevy::prelude::*;
use super::super::{MINIMAP_H, MINIMAP_W};
use super::super::gestures_camera::step_coupled_camera_damping;
use super::super::minimap::compute_minimap_projection;
use super::super::selection::wire_style_params;
use super::super::state::GraphCanvasView;
use super::super::wire_bezier::{
    compute_full_wire_bezier, compute_normal_wire_dx, cubic_approx_len, eval_cubic,
    find_prefix_stub_t, find_suffix_stub_t, split_cubic_prefix, split_cubic_suffix,
};

#[test]
fn minimap_projection_shrinks_nodes_on_zoom_out_and_tracks_far_pan() {
    let nodes_min = Vec2::new(0.0, 0.0);
    let nodes_max = Vec2::new(800.0, 400.0);

    // Zoomed-in viewport inside nodes -> union stays clamped to nodes.
    let p_in = compute_minimap_projection(
        nodes_min,
        nodes_max,
        Vec2::new(100.0, 50.0),
        Vec2::new(400.0, 200.0),
    );

    // Zoomed-out viewport much larger than nodes -> scale shrinks proportionally!
    let p_out = compute_minimap_projection(
        nodes_min,
        nodes_max,
        Vec2::new(-2000.0, -1000.0),
        Vec2::new(2800.0, 1400.0),
    );
    assert!(
        p_out.scale < p_in.scale * 0.3,
        "zooming out should shrink minimap scale: in={} out={}",
        p_in.scale,
        p_out.scale
    );
    // Both viewport and nodes remain within minimap bounds on zoom-out.
    let vp_tl_mm = (Vec2::new(-2000.0, -1000.0) - p_out.world_origin) * p_out.scale;
    let vp_br_mm = (Vec2::new(2800.0, 1400.0) - p_out.world_origin) * p_out.scale;
    assert!(vp_tl_mm.x >= 0.0 && vp_tl_mm.y >= 0.0);
    assert!(vp_br_mm.x <= MINIMAP_W + 0.5 && vp_br_mm.y <= MINIMAP_H + 0.5);

    // Far pan outside nodes -> union includes both nodes and off-canvas viewport.
    let p_pan = compute_minimap_projection(
        nodes_min,
        nodes_max,
        Vec2::new(1600.0, 900.0),
        Vec2::new(2200.0, 1200.0),
    );
    assert!(p_pan.scale < p_in.scale);
    let node_tl_mm = (nodes_min - p_pan.world_origin) * p_pan.scale;
    let pan_br_mm = (Vec2::new(2200.0, 1200.0) - p_pan.world_origin) * p_pan.scale;
    assert!(node_tl_mm.x >= 0.0 && node_tl_mm.y >= 0.0);
    assert!(pan_br_mm.x <= MINIMAP_W + 0.5 && pan_br_mm.y <= MINIMAP_H + 0.5);
}

#[test]
fn coupled_zoom_animation_has_zero_anchor_drift_far_from_origin() {
    let anchor = Vec2::new(360.0, 200.0);
    let world_anchor = Vec2::new(24_000.0, 15_000.0);
    let z0 = 0.85_f32;
    let z1 = 1.15_f32;

    let mut view = GraphCanvasView {
        offset: anchor - world_anchor * z0,
        zoom: z0,
        target_offset: anchor - world_anchor * z1,
        target_zoom: z1,
        ..default()
    };

    let factor = 1.0 - (-16.0_f32 * (1.0 / 60.0)).exp();
    let mut steps = 0usize;
    let mut max_drift = 0.0_f32;
    let mut max_step_jump = 0.0_f32;
    let mut prev_screen = world_anchor * view.zoom + view.offset;

    while step_coupled_camera_damping(&mut view, factor) {
        let screen_now = world_anchor * view.zoom + view.offset;
        max_drift = max_drift.max(screen_now.distance(anchor));
        max_step_jump = max_step_jump.max(screen_now.distance(prev_screen));
        prev_screen = screen_now;
        steps += 1;
        assert!(steps < 300, "camera damping must converge cleanly");
    }

    assert_eq!(view.offset, view.target_offset);
    assert_eq!(view.zoom, view.target_zoom);
    assert!(
        max_drift < 0.05,
        "anchor drifted by {max_drift}px during far-from-origin zoom"
    );
    assert!(
        max_step_jump < 0.05,
        "anchor jumped by {max_step_jump}px on final zoom snap"
    );
}

#[test]
fn portal_stubs_follow_exact_full_bezier_direction_with_continuity() {
    // 1. Row-wrap downward backward edge: curvature-guided stub rounds the C-elbow and
    //    turns back left into the corridor so its exit direction is unmistakable without hover.
    let src = Vec2::new(2320.0, 90.0);
    let dst = Vec2::new(44.0, 286.0);
    let (p0, p1, p2, p3) = compute_full_wire_bezier(src, dst, 1.0, 0.0);
    let t_src = find_prefix_stub_t(p0, p1, p2, p3, 62.0, 1.0);
    let t_dst = find_suffix_stub_t(p0, p1, p2, p3, 62.0, 1.0);
    let s_stub = split_cubic_prefix(p0, p1, p2, p3, t_src);
    let d_stub = split_cubic_suffix(p0, p1, p2, p3, t_dst);

    assert!(s_stub.3.distance(eval_cubic(p0, p1, p2, p3, t_src)) < 1e-3);
    assert!(d_stub.0.distance(eval_cubic(p0, p1, p2, p3, t_dst)) < 1e-3);
    assert!(
        s_stub.3.x < s_stub.2.x,
        "row-wrap source stub should round past the curvature peak and point leftward"
    );
    assert!(s_stub.3.y > src.y + 12.0, "source stub drops downward toward row 2");
    assert!(
        d_stub.1.x < d_stub.0.x,
        "row-wrap target stub should arrive from the right corridor and round into left port"
    );
    assert!(d_stub.0.y < dst.y - 12.0, "target stub descends from row 1 above");

    // 2. Upward long forward edge: source bends upward, target rises from below-left.
    let src_u = Vec2::new(280.0, 420.0);
    let dst_u = Vec2::new(1500.0, 120.0);
    let (q0, q1, q2, q3) = compute_full_wire_bezier(src_u, dst_u, 1.0, 0.0);
    let tu_src = find_prefix_stub_t(q0, q1, q2, q3, 62.0, 1.0);
    let tu_dst = find_suffix_stub_t(q0, q1, q2, q3, 62.0, 1.0);
    let su = split_cubic_prefix(q0, q1, q2, q3, tu_src);
    let du = split_cubic_suffix(q0, q1, q2, q3, tu_dst);

    assert!(su.3.y < src_u.y - 3.0, "upward forward stub should bend upward");
    assert!(du.0.y > dst_u.y + 3.0, "upward target stub should arrive from below");
    assert!(
        cubic_approx_len(su.0, su.1, su.2, su.3) >= 58.0,
        "forward source stub must keep full visible length"
    );
    assert!(
        cubic_approx_len(du.0, du.1, du.2, du.3) >= 58.0,
        "forward target stub must keep full visible length"
    );

    // 3. Far-apart horizontal & near-vertical edges must always protrude well past the ~18px card border.
    for delta in [
        Vec2::new(1200.0, 0.0),
        Vec2::new(2600.0, -250.0),
        Vec2::new(40.0, 1400.0),
        Vec2::new(-90.0, 1130.0),
        Vec2::new(-382.0, -1570.0),
        Vec2::new(20.0, -1400.0),
    ] {
        let a = Vec2::new(2000.0, 2000.0);
        let b = a + delta;
        let (f0, f1, f2, f3) = compute_full_wire_bezier(a, b, 1.0, 0.0);
        let ts = find_prefix_stub_t(f0, f1, f2, f3, 80.0, 1.0);
        let td = find_suffix_stub_t(f0, f1, f2, f3, 80.0, 1.0);
        let ps = split_cubic_prefix(f0, f1, f2, f3, ts);
        let pd = split_cubic_suffix(f0, f1, f2, f3, td);
        let max_src_protrude = (0..=16)
            .map(|k| eval_cubic(ps.0, ps.1, ps.2, ps.3, k as f32 / 16.0).x - a.x)
            .fold(0.0_f32, f32::max);
        let max_dst_protrude = (0..=16)
            .map(|k| b.x - eval_cubic(pd.0, pd.1, pd.2, pd.3, k as f32 / 16.0).x)
            .fold(0.0_f32, f32::max);
        assert!(
            max_src_protrude >= 42.0,
            "source stub did not protrude past card border for delta={delta:?}: protrude={max_src_protrude}"
        );
        assert!(
            max_dst_protrude >= 42.0,
            "target stub did not protrude past card border for delta={delta:?}: protrude={max_dst_protrude}"
        );
    }
}

#[test]
fn wire_bezier_handles_and_stub_cutoffs_are_strictly_zoom_invariant() {
    let src_w = Vec2::new(280.0, 320.0);
    let dst_w = Vec2::new(384.0, 90.0);
    let dx_ref = compute_normal_wire_dx(src_w, dst_w, 1.0);
    for z in [0.25_f32, 0.5, 1.0, 1.8, 2.5] {
        let ws = z * 2.0; // e.g. HiDPI 2x
        let dx_z = compute_normal_wire_dx(src_w * ws, dst_w * ws, ws);
        assert!(
            (dx_z / ws - dx_ref).abs() < 1e-4,
            "normal wire handle drifted at zoom={z}: {} vs {}",
            dx_z / ws,
            dx_ref
        );
    }

    // Also check row-wrap portal curve & curvature stub cutoffs across zoom levels.
    let r_src = Vec2::new(2320.0, 90.0);
    let r_dst = Vec2::new(44.0, 286.0);
    let (p0_ref, p1_ref, p2_ref, p3_ref) = compute_full_wire_bezier(r_src, r_dst, 1.0, 0.0);
    let t_src_ref = find_prefix_stub_t(p0_ref, p1_ref, p2_ref, p3_ref, 62.0, 1.0);
    let t_dst_ref = find_suffix_stub_t(p0_ref, p1_ref, p2_ref, p3_ref, 62.0, 1.0);
    for z in [0.25_f32, 0.45, 1.0, 2.2] {
        let ws = z * 2.0;
        let (p0, p1, p2, p3) = compute_full_wire_bezier(r_src * ws, r_dst * ws, ws, 0.0);
        assert!(((p1 - p0) / ws - (p1_ref - p0_ref)).length() < 1e-3);
        assert!(((p2 - p3) / ws - (p2_ref - p3_ref)).length() < 1e-3);
        let ts = find_prefix_stub_t(p0, p1, p2, p3, 62.0 * ws, ws);
        let td = find_suffix_stub_t(p0, p1, p2, p3, 62.0 * ws, ws);
        assert!((ts - t_src_ref).abs() < 1e-4, "t_src drifted at zoom={z}: {ts} vs {t_src_ref}");
        assert!((td - t_dst_ref).abs() < 1e-4, "t_dst drifted at zoom={z}: {td} vs {t_dst_ref}");
    }

    // Verify wire stroke thickness scales dynamically with zoom and respects lower/upper bounds.
    let (_, w_min, _, _) = wire_style_params(false, false, false, 200.0, 1.0, 0.15);
    let (_, w_mid, _, _) = wire_style_params(false, false, false, 200.0, 1.0, 1.0);
    let (_, w_max, _, _) = wire_style_params(false, false, false, 200.0, 1.0, 2.5);
    assert!((w_min - 1.1).abs() < 1e-4);
    assert!((w_mid - 2.1).abs() < 1e-4);
    assert!((w_max - 3.8).abs() < 1e-4);
    assert!(w_min < w_mid && w_mid < w_max);
}
