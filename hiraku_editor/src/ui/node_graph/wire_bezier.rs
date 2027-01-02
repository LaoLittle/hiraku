use bevy::prelude::*;
use bevy::ui::UiGlobalTransform;
use super::MAX_WIRE_OCCLUDERS;
use super::materials::ConnectionMaterial;

pub(super) struct TruncatedEdgeMeta {
    pub(super) src_center: Vec2,
    pub(super) dst_center: Vec2,
    pub(super) src_card_rect: Option<(Vec2, Vec2)>,
    pub(super) dst_card_rect: Option<(Vec2, Vec2)>,
    pub(super) target_channel_key: (String, String),
    pub(super) full_curve: (Vec2, Vec2, Vec2, Vec2),
    pub(super) src_stub: (Vec2, Vec2, Vec2, Vec2),
    pub(super) dst_stub: (Vec2, Vec2, Vec2, Vec2),
    pub(super) is_call: bool,
    pub(super) conditional: bool,
    pub(super) show_target_end: bool,
    pub(super) channel_count: usize,
    pub(super) channel_expanded: bool,
    pub(super) merged_all_call: bool,
    pub(super) merged_all_cond: bool,
    pub(super) portal_num: usize,
    pub(super) accent: Color,
}

pub(super) fn eval_cubic(p0: Vec2, p1: Vec2, p2: Vec2, p3: Vec2, t: f32) -> Vec2 {
    let u = 1.0 - t;
    let uu = u * u;
    let tt = t * t;
    p0 * (uu * u) + p1 * (3.0 * uu * t) + p2 * (3.0 * u * tt) + p3 * (tt * t)
}

pub(super) fn eval_cubic_curvature(p0: Vec2, p1: Vec2, p2: Vec2, p3: Vec2, t: f32) -> f32 {
    let u = 1.0 - t;
    let d1 = (p1 - p0) * (3.0 * u * u)
        + (p2 - p1) * (6.0 * u * t)
        + (p3 - p2) * (3.0 * t * t);
    let d2 = (p2 - p1 * 2.0 + p0) * (6.0 * u) + (p3 - p2 * 2.0 + p1) * (6.0 * t);
    let speed = d1.length();
    if speed < 1e-4 {
        return 0.0;
    }
    (d1.x * d2.y - d1.y * d2.x).abs() / (speed * speed * speed)
}

pub(super) fn split_cubic_prefix(
    p0: Vec2,
    p1: Vec2,
    p2: Vec2,
    p3: Vec2,
    t: f32,
) -> (Vec2, Vec2, Vec2, Vec2) {
    let q0 = p0.lerp(p1, t);
    let q1 = p1.lerp(p2, t);
    let q2 = p2.lerp(p3, t);
    let r0 = q0.lerp(q1, t);
    let r1 = q1.lerp(q2, t);
    let s = r0.lerp(r1, t);
    (p0, q0, r0, s)
}

pub(super) fn split_cubic_suffix(
    p0: Vec2,
    p1: Vec2,
    p2: Vec2,
    p3: Vec2,
    t: f32,
) -> (Vec2, Vec2, Vec2, Vec2) {
    let q0 = p0.lerp(p1, t);
    let q1 = p1.lerp(p2, t);
    let q2 = p2.lerp(p3, t);
    let r0 = q0.lerp(q1, t);
    let r1 = q1.lerp(q2, t);
    let s = r0.lerp(r1, t);
    (s, r1, q2, p3)
}

pub(super) fn cubic_approx_len(p0: Vec2, p1: Vec2, p2: Vec2, p3: Vec2) -> f32 {
    let chord = p0.distance(p3);
    let poly = p0.distance(p1) + p1.distance(p2) + p2.distance(p3);
    (chord + poly) * 0.5
}

pub(super) fn compute_normal_wire_dx(src: Vec2, dst: Vec2, world_scale: f32) -> f32 {
    ((dst.x - src.x).abs() * 0.5).clamp(56.0 * world_scale, 220.0 * world_scale)
}

/// Computes the full connecting cubic Bezier `(p0, p1, p2, p3)` between `src` and `dst`,
/// scaled by `world_scale = zoom * scale_factor` so curve shape & curvature are strictly zoom-invariant.
pub(super) fn compute_full_wire_bezier(
    src: Vec2,
    dst: Vec2,
    world_scale: f32,
    target_fan_y: f32,
) -> (Vec2, Vec2, Vec2, Vec2) {
    let delta = dst - src;
    if delta.x >= 0.0 {
        // Scale horizontal launch by both horizontal and vertical span so near-vertical
        // long wires clearly protrude past the card's ~18px internal port margin.
        let eff_span = delta.x.max(delta.y.abs() * 0.42);
        let dx = (eff_span * 0.38).clamp(110.0 * world_scale, 260.0 * world_scale);
        let max_dy = dx * 0.32;
        let dy_hint = (delta.y * 0.14).clamp(-max_dy, max_dy);
        let p1 = src + Vec2::new(dx, dy_hint);
        let p2 = dst + Vec2::new(-dx, -dy_hint + target_fan_y);
        (src, p1, p2, dst)
    } else {
        let eff_span = delta.x.abs().max(delta.y.abs() * 0.55);
        let dx = (eff_span * 0.36).clamp(185.0 * world_scale, 720.0 * world_scale);
        let dir_y = if delta.y.abs() > 14.0 * world_scale {
            delta.y.signum()
        } else {
            1.0
        };
        let max_dy = (dx * 0.34).min(130.0 * world_scale);
        let dy = (delta.y.abs() * 0.25).clamp(32.0 * world_scale, max_dy);
        let p1 = src + Vec2::new(dx, dir_y * dy);
        let p2 = dst + Vec2::new(-dx, -dir_y * dy + target_fan_y);
        (src, p1, p2, dst)
    }
}

/// Curvature-guided prefix cutoff: on low-curvature forward curves stops at `base_len`;
/// on high-curvature turning curves (such as row-wrap U-turns), extends past the curvature
/// peak until the curve straightens out into the hidden middle so its exit direction is clear.
pub(super) fn find_prefix_stub_t(
    p0: Vec2,
    p1: Vec2,
    p2: Vec2,
    p3: Vec2,
    base_len: f32,
    world_scale: f32,
) -> f32 {
    const STEPS: usize = 64;
    const MAX_T: f32 = 0.28;
    let is_backward = p3.x < p0.x;
    let max_elbow_len = base_len * 2.15;
    let min_x_clear = 46.0 * world_scale;
    let high_kappa_thresh = 0.0035 / world_scale.max(0.05);

    let mut prev = p0;
    let mut prev_t = 0.0_f32;
    let mut accum = 0.0_f32;
    let mut max_out_x = 0.0_f32;
    let mut peak_kappa = 0.0_f32;
    let mut best_linear_t: Option<f32> = None;

    for i in 1..=STEPS {
        let t = MAX_T * (i as f32 / STEPS as f32);
        let pt = eval_cubic(p0, p1, p2, p3, t);
        max_out_x = max_out_x.max(pt.x - p0.x);
        // Never allow a backward-turning source stub to curl back across its own card's right edge.
        if i > 1 && pt.x < prev.x && pt.x < p0.x + 24.0 * world_scale {
            return prev_t.max(0.02);
        }
        let seg = prev.distance(pt);
        let next_accum = accum + seg;
        let kappa = eval_cubic_curvature(p0, p1, p2, p3, t);

        if best_linear_t.is_none()
            && next_accum >= base_len
            && max_out_x >= min_x_clear
            && seg > 1e-4
        {
            let frac = ((base_len - accum) / seg).clamp(0.0, 1.0);
            best_linear_t = Some(prev_t + (t - prev_t) * frac);
        }

        if kappa > peak_kappa {
            peak_kappa = kappa;
        } else if is_backward
            && peak_kappa >= high_kappa_thresh
            && kappa <= peak_kappa * 0.36
            && next_accum >= base_len * 0.85
            && max_out_x >= min_x_clear
        {
            return t;
        }

        if !is_backward && let Some(lt) = best_linear_t {
            return lt;
        }
        if next_accum >= max_elbow_len {
            let frac = ((max_elbow_len - accum) / seg.max(1e-4)).clamp(0.0, 1.0);
            return prev_t + (t - prev_t) * frac;
        }

        accum = next_accum;
        prev = pt;
        prev_t = t;
    }
    best_linear_t.unwrap_or(MAX_T)
}

/// Curvature-guided suffix cutoff (symmetric to `find_prefix_stub_t`), preserving the full
/// entry elbow on backward/wrap curves so the incoming flow direction is immediately visible.
pub(super) fn find_suffix_stub_t(
    p0: Vec2,
    p1: Vec2,
    p2: Vec2,
    p3: Vec2,
    base_len: f32,
    world_scale: f32,
) -> f32 {
    const STEPS: usize = 64;
    const MIN_T: f32 = 0.72;
    let is_backward = p3.x < p0.x;
    let max_elbow_len = base_len * 2.15;
    let min_x_clear = 46.0 * world_scale;
    let high_kappa_thresh = 0.0035 / world_scale.max(0.05);

    let mut prev = p3;
    let mut prev_t = 1.0_f32;
    let mut accum = 0.0_f32;
    let mut max_out_x = 0.0_f32;
    let mut peak_kappa = 0.0_f32;
    let mut best_linear_t: Option<f32> = None;

    for i in 1..=STEPS {
        let t = 1.0 - (1.0 - MIN_T) * (i as f32 / STEPS as f32);
        let pt = eval_cubic(p0, p1, p2, p3, t);
        max_out_x = max_out_x.max(p3.x - pt.x);
        // Never allow a backward-turning target stub to curl back across its own card's left edge.
        if i > 1 && pt.x > prev.x && pt.x > p3.x - 24.0 * world_scale {
            return prev_t.min(0.98);
        }
        let seg = prev.distance(pt);
        let next_accum = accum + seg;
        let kappa = eval_cubic_curvature(p0, p1, p2, p3, t);

        if best_linear_t.is_none()
            && next_accum >= base_len
            && max_out_x >= min_x_clear
            && seg > 1e-4
        {
            let frac = ((base_len - accum) / seg).clamp(0.0, 1.0);
            best_linear_t = Some(prev_t - (prev_t - t) * frac);
        }

        if kappa > peak_kappa {
            peak_kappa = kappa;
        } else if is_backward
            && peak_kappa >= high_kappa_thresh
            && kappa <= peak_kappa * 0.36
            && next_accum >= base_len * 0.85
            && max_out_x >= min_x_clear
        {
            return t;
        }

        if !is_backward && let Some(lt) = best_linear_t {
            return lt;
        }
        if next_accum >= max_elbow_len {
            let frac = ((max_elbow_len - accum) / seg.max(1e-4)).clamp(0.0, 1.0);
            return prev_t - (prev_t - t) * frac;
        }

        accum = next_accum;
        prev = pt;
        prev_t = t;
    }
    best_linear_t.unwrap_or(MIN_T)
}

#[derive(Clone, Copy)]
pub(super) struct CardOccluderPhys<'a> {
    pub(super) node_id: &'a str,
    pub(super) center: Vec2,
    pub(super) inflated_half: Vec2,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_wire_bezier(
    p0_phys: Vec2,
    p1_phys: Vec2,
    p2_phys: Vec2,
    p3_phys: Vec2,
    color: Vec4,
    width: f32,
    dash_count: f32,
    dash_ratio: f32,
    dash_offset: f32,
    fade_end: f32,
    exclude_src_id: &str,
    exclude_dst_id: &str,
    card_occluders: &[CardOccluderPhys<'_>],
    occluder_fade_phys: f32,
    occluder_corner_cap_phys: f32,
    occluder_min_alpha: f32,
    vp_top_left: Vec2,
    vp_size: Vec2,
    inv: f32,
    scale_factor: f32,
    pad_phys: f32,
    mat_handle: &Handle<ConnectionMaterial>,
    style: &mut Node,
    vis: &mut Visibility,
    wire_computed: &ComputedNode,
    wire_tf: &UiGlobalTransform,
    materials: &mut ResMut<Assets<ConnectionMaterial>>,
) {
    let p0_vp = p0_phys - vp_top_left;
    let p1_vp = p1_phys - vp_top_left;
    let p2_vp = p2_phys - vp_top_left;
    let p3_vp = p3_phys - vp_top_left;

    let bb_min = p0_vp.min(p1_vp).min(p2_vp).min(p3_vp) - Vec2::splat(pad_phys);
    let bb_max = p0_vp.max(p1_vp).max(p2_vp).max(p3_vp) + Vec2::splat(pad_phys);

    if bb_max.x < 0.0 || bb_max.y < 0.0 || bb_min.x > vp_size.x || bb_min.y > vp_size.y {
        if *vis != Visibility::Hidden {
            *vis = Visibility::Hidden;
        }
        return;
    }
    if *vis != Visibility::Inherited {
        *vis = Visibility::Inherited;
    }

    let q_min = bb_min.clamp(Vec2::ZERO, vp_size);
    let q_max = bb_max.clamp(Vec2::ZERO, vp_size);
    let desired_left = px((q_min.x * inv).floor());
    let desired_top = px((q_min.y * inv).floor());
    let desired_w = px(((q_max.x - q_min.x) * inv).ceil().max(2.0));
    let desired_h = px(((q_max.y - q_min.y) * inv).ceil().max(2.0));
    if style.left != desired_left
        || style.top != desired_top
        || style.width != desired_w
        || style.height != desired_h
    {
        style.left = desired_left;
        style.top = desired_top;
        style.width = desired_w;
        style.height = desired_h;
    }

    let quad_top_left = if wire_computed.size().x > 0.0 && wire_computed.size().y > 0.0 {
        wire_tf.to_scale_angle_translation().2 - wire_computed.size() * 0.5
    } else {
        vp_top_left + q_min
    };
    let p0 = p0_phys - quad_top_left;
    let p1 = p1_phys - quad_top_left;
    let p2 = p2_phys - quad_top_left;
    let p3 = p3_phys - quad_top_left;
    let feather = 1.0 * scale_factor;

    // Collect up to 8 unrelated node cards whose inflated capsule + fade envelope intersects this wire's bbox.
    let bb_min_phys = vp_top_left + q_min;
    let bb_max_phys = vp_top_left + q_max;
    let wire_mid_phys = eval_cubic(p0_phys, p1_phys, p2_phys, p3_phys, 0.5);
    let mut hits: Vec<(f32, Vec4)> = Vec::new();
    for occ in card_occluders {
        if occ.node_id == exclude_src_id || occ.node_id == exclude_dst_id {
            continue;
        }
        let reach = occ.inflated_half + Vec2::splat(occluder_fade_phys);
        if occ.center.x + reach.x < bb_min_phys.x
            || occ.center.x - reach.x > bb_max_phys.x
            || occ.center.y + reach.y < bb_min_phys.y
            || occ.center.y - reach.y > bb_max_phys.y
        {
            continue;
        }
        let local_center = occ.center - quad_top_left;
        let dist2 = occ.center.distance_squared(wire_mid_phys);
        hits.push((
            dist2,
            Vec4::new(
                local_center.x,
                local_center.y,
                occ.inflated_half.x,
                occ.inflated_half.y,
            ),
        ));
    }
    if hits.len() > MAX_WIRE_OCCLUDERS {
        hits.sort_by(|a, b| a.0.total_cmp(&b.0));
        hits.truncate(MAX_WIRE_OCCLUDERS);
    }
    let occluder_count = hits.len() as f32;
    let mut occluders = [Vec4::ZERO; MAX_WIRE_OCCLUDERS];
    for (slot, (_, v)) in occluders.iter_mut().zip(hits.into_iter()) {
        *slot = v;
    }
    let occluder_extra = Vec4::new(occluder_min_alpha, occluder_corner_cap_phys, 0.0, 0.0);

    if let Some(existing) = materials.get(mat_handle) {
        let same_occs = (existing.occluder_count - occluder_count).abs() < 0.01
            && (existing.occluder_fade - occluder_fade_phys).abs() < 0.05
            && existing.occluder_extra.distance_squared(occluder_extra) < 0.01
            && existing
                .occluders
                .iter()
                .zip(occluders.iter())
                .take(occluder_count as usize)
                .all(|(a, b)| a.distance_squared(*b) < 0.04);
        let same = same_occs
            && existing.p0.distance_squared(p0) < 0.01
            && existing.p1.distance_squared(p1) < 0.01
            && existing.p2.distance_squared(p2) < 0.01
            && existing.p3.distance_squared(p3) < 0.01
            && existing.color.distance_squared(color) < 1e-5
            && (existing.width - width).abs() < 0.01
            && (existing.dash_count - dash_count).abs() < 0.01
            && (existing.dash_ratio - dash_ratio).abs() < 0.01
            && (existing.dash_offset - dash_offset).abs() < 0.005
            && (existing.fade_end - fade_end).abs() < 0.01;
        if same {
            return;
        }
    }

    if let Some(mut mat) = materials.get_mut(mat_handle) {
        mat.p0 = p0;
        mat.p1 = p1;
        mat.p2 = p2;
        mat.p3 = p3;
        mat.color = color;
        mat.width = width;
        mat.feather = feather;
        mat.dash_count = dash_count;
        mat.dash_ratio = dash_ratio;
        mat.dash_offset = dash_offset;
        mat.fade_end = fade_end;
        mat.occluder_count = occluder_count;
        mat.occluder_fade = occluder_fade_phys;
        mat.occluder_extra = occluder_extra;
        mat.occluders = occluders;
    }
}
