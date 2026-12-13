// Cubic Bezier wire renderer for the Story Flow Node Graph (Bevy 0.20 WESL).
// Splits cubic into 2 quadratics and evaluates Inigo Quilez's closed-form quadratic SDF
// returning both distance and continuous curve parameter `t`, enabling smooth anti-aliased
// solid and dashed strokes (solid = direct goto, dashed green = conditional branch,
// dashed cyan = story.call).

import bevy_ui_render::ui_vertex_output::UiVertexOutput;

struct ConnectionUniforms {
    p0: vec2<f32>,
    p1: vec2<f32>,
    p2: vec2<f32>,
    p3: vec2<f32>,
    color: vec4<f32>,
    width: f32,
    feather: f32,
    dash_count: f32,
    dash_ratio: f32,
    dash_offset: f32,
    fade_end: f32,
    occluder_count: f32,
    occluder_fade: f32,
    occluder_extra: vec4<f32>,
    occluders: array<vec4<f32>, 8>,
};

@group(1) @binding(0)
var<uniform> u: ConnectionUniforms;

fn cbrt_safe_scalar(x: f32) -> f32 {
    let ax = abs(x);
    let r = pow(max(ax, 1.0e-20), 1.0 / 3.0);
    return select(sign(x) * r, 0.0, ax < 1.0e-18);
}

fn sd_segment(pos: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> vec2<f32> {
    let ba = b - a;
    let t = clamp(dot(pos - a, ba) / max(dot(ba, ba), 1.0e-6), 0.0, 1.0);
    return vec2<f32>(length((a - pos) + ba * t), t);
}

// Returns vec2(signed_distance, closest_t in [0, 1]) to quadratic Bezier (A, B, C).
fn sd_bezier_quadratic(pos: vec2<f32>, A: vec2<f32>, B: vec2<f32>, C: vec2<f32>) -> vec2<f32> {
    let a = B - A;
    let b = A - 2.0 * B + C;
    let c = a * 2.0;
    let d = A - pos;

    let ba = C - A;
    let bb = dot(b, b);
    // Nearly-flat quadratics suffer f32 catastrophic cancellation in the analytic cubic solver
    // when |b| << |C - A|. Use an exact 4-segment polyline (max sagitta |b|/64 < 0.15px).
    if (bb < max(0.5, 2.5e-3 * dot(ba, ba))) {
        let p1 = A + (c + b * 0.25) * 0.25;
        let p2 = A + (c + b * 0.50) * 0.50;
        let p3 = A + (c + b * 0.75) * 0.75;
        let r0 = sd_segment(pos, A, p1);
        let r1 = sd_segment(pos, p1, p2);
        let r2 = sd_segment(pos, p2, p3);
        let r3 = sd_segment(pos, p3, C);
        var bd = r0.x;
        var bt = r0.y * 0.25;
        if (r1.x < bd) { bd = r1.x; bt = 0.25 + r1.y * 0.25; }
        if (r2.x < bd) { bd = r2.x; bt = 0.50 + r2.y * 0.25; }
        if (r3.x < bd) { bd = r3.x; bt = 0.75 + r3.y * 0.25; }
        return vec2<f32>(bd, bt);
    }

    let kk = 1.0 / bb;
    let kx = kk * dot(a, b);
    let ky = kk * (2.0 * dot(a, a) + dot(d, b)) / 3.0;
    let kz = kk * dot(d, a);

    let p = ky - kx * kx;
    let q = kx * (2.0 * kx * kx - 3.0 * ky) + kz;
    let p3 = p * p * p;
    let q2 = q * q;
    let h = q2 + 4.0 * p3;

    var best_d2: f32;
    var best_t: f32;
    if (h >= 0.0) {
        let h_sqrt = sqrt(max(h, 0.0));
        // Compute only the non-cancelling Cardano root and derive the partner via Vieta's
        // identity (u * v = -p), avoiding catastrophic f32 cancellation when |p^3| << q^2.
        let u_arg = -0.5 * (q + select(-h_sqrt, h_sqrt, q >= 0.0));
        let u_root = cbrt_safe_scalar(u_arg);
        let v_root = select(-p / u_root, 0.0, abs(u_root) < 1.0e-10);
        best_t = clamp(u_root + v_root - kx, 0.0, 1.0);
        let qpt = d + (c + b * best_t) * best_t;
        best_d2 = dot(qpt, qpt);
    } else {
        let z = sqrt(max(-p, 1.0e-12));
        let denom = p * z * 2.0;
        let v = acos(clamp(q / select(denom, -1.0e-12, abs(denom) < 1.0e-12), -1.0, 1.0)) / 3.0;
        let m = cos(v);
        let n = sin(v) * 1.732050808;
        let t3 = clamp(vec3<f32>(m + m, -n - m, n - m) * z - kx, vec3<f32>(0.0), vec3<f32>(1.0));
        let q0 = d + (c + b * t3.x) * t3.x;
        let q1 = d + (c + b * t3.y) * t3.y;
        let q2v = d + (c + b * t3.z) * t3.z;
        let d0 = dot(q0, q0);
        let d1 = dot(q1, q1);
        let d2 = dot(q2v, q2v);
        best_d2 = d0;
        best_t = t3.x;
        if (d1 < best_d2) {
            best_d2 = d1;
            best_t = t3.y;
        }
        if (d2 < best_d2) {
            best_d2 = d2;
            best_t = t3.z;
        }
    }

    return vec2<f32>(sqrt(max(best_d2, 0.0)), best_t);
}

fn sd_rounded_box(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - b + vec2<f32>(r);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - r;
}

fn quad_ctrl_from_cubic(a: vec2<f32>, b: vec2<f32>, c: vec2<f32>, d: vec2<f32>) -> vec2<f32> {
    return (3.0 * b + 3.0 * c - a - d) * 0.25;
}

fn eval_cubic_sd(pos: vec2<f32>, p0: vec2<f32>, p1: vec2<f32>, p2: vec2<f32>, p3: vec2<f32>) -> vec2<f32> {
    let q0 = mix(p0, p1, 0.5);
    let q1 = mix(p1, p2, 0.5);
    let q2 = mix(p2, p3, 0.5);
    let r0 = mix(q0, q1, 0.5);
    let r1 = mix(q1, q2, 0.5);
    let mid = mix(r0, r1, 0.5);

    let la0 = mix(p0, q0, 0.5);
    let la1 = mix(q0, r0, 0.5);
    let la2 = mix(r0, mid, 0.5);
    let lb0 = mix(la0, la1, 0.5);
    let lb1 = mix(la1, la2, 0.5);
    let lmid = mix(lb0, lb1, 0.5);

    let ra0 = mix(mid, r1, 0.5);
    let ra1 = mix(r1, q2, 0.5);
    let ra2 = mix(q2, p3, 0.5);
    let rb0 = mix(ra0, ra1, 0.5);
    let rb1 = mix(ra1, ra2, 0.5);
    let rmid = mix(rb0, rb1, 0.5);

    let s0 = sd_bezier_quadratic(pos, p0, quad_ctrl_from_cubic(p0, la0, lb0, lmid), lmid);
    let s1 = sd_bezier_quadratic(pos, lmid, quad_ctrl_from_cubic(lmid, lb1, la2, mid), mid);
    let s2 = sd_bezier_quadratic(pos, mid, quad_ctrl_from_cubic(mid, ra0, rb0, rmid), rmid);
    let s3 = sd_bezier_quadratic(pos, rmid, quad_ctrl_from_cubic(rmid, rb1, ra2, p3), p3);

    var best_d = s0.x;
    var best_t = s0.y * 0.25;
    if (s1.x < best_d) {
        best_d = s1.x;
        best_t = 0.25 + s1.y * 0.25;
    }
    if (s2.x < best_d) {
        best_d = s2.x;
        best_t = 0.50 + s2.y * 0.25;
    }
    if (s3.x < best_d) {
        best_d = s3.x;
        best_t = 0.75 + s3.y * 0.25;
    }
    return vec2<f32>(best_d, best_t);
}

@fragment
fn fragment(in: UiVertexOutput) -> @location(0) vec4<f32> {
    let pos = in.uv * in.size;
    let res = eval_cubic_sd(pos, u.p0, u.p1, u.p2, u.p3);
    let d = res.x;
    let t_curve = res.y;

    let half_width = u.width * 0.5;
    let edge = d - half_width;
    let aa = max(fwidth(edge), u.feather);
    let alpha = 1.0 - smoothstep(-aa, aa, edge);

    // Derivative calls must stay in uniform control flow (before any per-pixel early return).
    let cycle = t_curve * u.dash_count;
    let cycle_fw = clamp(fwidth(cycle), 0.02, 0.25);

    if (alpha <= 0.001 || dot(u.p3 - u.p0, u.p3 - u.p0) < 1.0) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    var dash_alpha = 1.0;
    var rgb = u.color.rgb;
    if (u.dash_count > 0.0) {
        let phase = fract(cycle - u.dash_offset);
        let half_dash = clamp(u.dash_ratio, 0.1, 0.9) * 0.5;
        let dist_dash = abs(phase - half_dash) - half_dash;
        dash_alpha = 1.0 - smoothstep(-cycle_fw, cycle_fw, dist_dash);
    } else if (u.dash_offset > 0.0) {
        // Subtle traveling highlight pulse along active solid goto wires.
        let pulse_pos = fract(u.dash_offset * 0.35);
        let dp = abs(t_curve - pulse_pos);
        let pulse = exp(-dp * dp * 42.0) * 0.35;
        rgb = rgb + vec3<f32>(pulse, pulse, pulse);
    }

    // Signed opacity fade: > 0 fades toward t = 1 (outer right tip), < 0 fades toward t = 0 (outer left tip).
    var end_fade = 1.0;
    if (u.fade_end > 0.0) {
        end_fade = mix(1.0, 1.0 - smoothstep(0.08, 1.0, t_curve), u.fade_end);
    } else if (u.fade_end < 0.0) {
        end_fade = mix(1.0, smoothstep(0.0, 0.92, t_curve), -u.fade_end);
    }

    // Soft rounded-capsule occlusion fade when an unrelated node card sits near or over the wire.
    var occ_alpha = 1.0;
    let occ_n = i32(u.occluder_count + 0.5);
    let occ_fade = max(u.occluder_fade, 1.0);
    let occ_min = clamp(u.occluder_extra.x, 0.0, 1.0);
    let occ_corner_cap = max(u.occluder_extra.y, 1.0);
    for (var i = 0; i < 8; i = i + 1) {
        if (i >= occ_n) {
            break;
        }
        let occ = u.occluders[i];
        let b = occ.zw;
        let r = min(min(b.x, b.y), occ_corner_cap);
        let d_occ = sd_rounded_box(pos - occ.xy, b, r);
        let f = mix(occ_min, 1.0, smoothstep(0.0, occ_fade, d_occ));
        occ_alpha = min(occ_alpha, f);
    }

    return vec4<f32>(rgb, u.color.a * alpha * dash_alpha * end_fade * occ_alpha);
}
