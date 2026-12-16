import bevy_pbr::render::{
    forward_io::{VertexOutput, FragmentOutput},
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::{alpha_discard, main_pass_post_lighting_processing},
    pbr_types::{PbrInput, STANDARD_MATERIAL_FLAGS_UNLIT_BIT},
    mesh_view_bindings::{view, lights},
    mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT,
    mesh_types::MESH_FLAGS_SHADOW_RECEIVER_BIT,
    shadows::fetch_directional_shadow,
};

const INV_PI: f32 = 0.31830988618;

// Must match `ToonUniform` in `toon/material.rs`.
struct ToonUniform {
    /// rgb: linear shadow tint multiplier, a: shading_weight (1 = full cel, 0 = flat lit).
    shade: vec4<f32>,
    /// x: threshold (-1..1), y: softness, z: rim_strength, w: rim_width.
    params: vec4<f32>,
    /// rgb: linear rim tint, a: specular_strength.
    rim_and_spec: vec4<f32>,
    /// x: specular_threshold, yzw: reserved.
    spec_params: vec4<f32>,
    /// xyz: world-space head center, w: head-ellipsoid normal blend (0 = geometric normals).
    head_center: vec4<f32>,
    /// xyz: world-space head forward, w: reserved.
    head_forward: vec4<f32>,
    /// xyz: world-space head up, w: reserved.
    head_up: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(100)
var<uniform> toon: ToonUniform;

// Smooth flattened ellipsoid around the head anchor prevents noisy nose/cheek
// polygon shadows on anime faces when `head_center.w > 0`.
fn face_normal(world_position: vec3<f32>, geometric: vec3<f32>) -> vec3<f32> {
    if (toon.head_center.w <= 1e-4) {
        return geometric;
    }
    let forward = normalize(toon.head_forward.xyz + vec3<f32>(0.0, 0.0, 1e-6));
    let right = normalize(cross(toon.head_up.xyz, forward) + vec3<f32>(1e-6, 0.0, 0.0));
    let up = cross(forward, right);
    let offset = world_position - toon.head_center.xyz;
    let d = offset / max(length(offset), 1e-4);
    // Halve vertical variation and bias forward so frontal light keeps the face
    // cleanly lit and side light produces one smooth terminator.
    let local = normalize(vec3<f32>(dot(d, right), 0.5 * dot(d, up), dot(d, forward) + 0.35));
    let head = right * local.x + up * local.y + forward * local.z;
    return normalize(mix(geometric, head, saturate(toon.head_center.w)));
}

fn toon_lighting(pbr: PbrInput) -> vec4<f32> {
    let albedo = pbr.material.base_color.rgb;
    let geometric = normalize(pbr.N);
    let n = face_normal(pbr.world_position.xyz, geometric);
    let shadow_normal = normalize(mix(pbr.world_normal, n, step(1e-4, toon.head_center.w)));

    // Pick the brightest directional light as the cel key light so multi-light
    // rigs (e.g. key + rim) always shade deterministically regardless of order.
    let has_light = lights.n_directional_lights > 0u;
    var key_index = 0u;
    var key_luma = -1.0;
    for (var i = 0u; i < lights.n_directional_lights; i = i + 1u) {
        let c = lights.directional_lights[i].color.rgb;
        let luma = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
        if (luma > key_luma) {
            key_luma = luma;
            key_index = i;
        }
    }
    let light = &lights.directional_lights[key_index];
    let fallback_dir = normalize(vec3<f32>(0.35, 0.65, 0.67));
    let L = select(fallback_dir, (*light).direction_to_light, has_light);
    let radiance = select(vec3<f32>(0.85), (*light).color.rgb * view.exposure * INV_PI, has_light);

    var shadow = 1.0;
    if (has_light
            && (pbr.flags & MESH_FLAGS_SHADOW_RECEIVER_BIT) != 0u
            && ((*light).flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u) {
        let view_z = dot(vec4<f32>(
            view.view_from_world[0].z,
            view.view_from_world[1].z,
            view.view_from_world[2].z,
            view.view_from_world[3].z
        ), pbr.world_position);
        shadow = fetch_directional_shadow(
            key_index, pbr.world_position, shadow_normal, view_z, pbr.frag_coord.xy
        ) * pbr.directional_shadow_factor;
    }

    // All derivatives below execute in uniform control flow.
    let ndl = dot(n, L);
    let term = (ndl * 0.5 + 0.5) * smoothstep(0.3, 0.7, shadow);
    let threshold = clamp(toon.params.x, -1.0, 1.0) * 0.5 + 0.5;
    let band = max(toon.params.y * 0.5, fwidth(term) * 0.75);
    let lit = smoothstep(threshold - band, threshold + band, term);

    let lit_color = albedo * radiance;
    let shade_color = albedo * toon.shade.rgb * radiance;
    let banded = mix(shade_color, lit_color, lit);

    // Fresnel silhouette rim highlight.
    let V = normalize(pbr.V);
    let edge = 1.0 - saturate(dot(n, V));
    let rim_start = 1.0 - clamp(toon.params.w, 0.001, 1.0);
    let rim_aa = max(fwidth(edge), 0.02);
    let rim_mask = smoothstep(rim_start - rim_aa, rim_start + rim_aa, edge);
    let rim_tint = mix(albedo, vec3<f32>(1.0), 0.5) * toon.rim_and_spec.rgb;
    let rim = rim_tint * radiance * toon.params.z * rim_mask
        * (0.25 + 0.75 * lit) * saturate(ndl * 0.5 + 0.6);

    // Stepped Blinn-Phong specular highlight.
    let H = normalize(L + V + vec3<f32>(0.0, 1e-6, 0.0));
    let nh = dot(n, H);
    let spec_aa = max(fwidth(nh), 0.01);
    let spec_thresh = clamp(toon.spec_params.x, 0.0, 0.999);
    let spec_tint = mix(albedo, vec3<f32>(1.0), 0.5);
    let highlight = spec_tint * radiance * toon.rim_and_spec.a * lit
        * smoothstep(spec_thresh - spec_aa, spec_thresh + spec_aa, nh);

    let shaded = mix(lit_color, banded + rim + highlight, saturate(toon.shade.a));
    let ambient = albedo * lights.ambient_color.rgb * view.exposure * pbr.diffuse_occlusion;
    var emission = pbr.material.emissive.rgb * mix(1.0, view.exposure, pbr.material.emissive.a);
    var surface = shaded + ambient;
    // Luminance-preserving soft-knee highlight compression so pale anime skin and
    // bright clothing never hard-clip to flat #FFFFFF under SDR Tonemapping::None.
    let peak = max(surface.r, max(surface.g, surface.b));
    let knee = 0.88;
    if peak > knee {
        let headroom = 0.12;
        let excess = peak - knee;
        let compressed = knee + excess / (1.0 + excess / headroom);
        surface = surface * (compressed / peak);
    }
    if (pbr.material.flags & STANDARD_MATERIAL_FLAGS_UNLIT_BIT) != 0u {
        surface = albedo;
        emission = vec3<f32>(0.0);
    }
    return vec4<f32>(surface + emission, pbr.material.base_color.a);
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr = pbr_input_from_standard_material(in, is_front);
    pbr.material.base_color = alpha_discard(
        pbr.material.flags, pbr.material.alpha_cutoff, pbr.material.base_color
    );
    var out: FragmentOutput;
    out.color = toon_lighting(pbr);
    out.color = main_pass_post_lighting_processing(pbr, out.color);
    return out;
}
