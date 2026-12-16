import bevy_pbr::render::{
    mesh_bindings::mesh,
    mesh_functions,
    skinning,
    morph,
    forward_io::{Vertex, UncompressedVertex, decompress_vertex},
    mesh_view_bindings::{view, lights},
};
@if(TONEMAP_IN_SHADER) import bevy_core_pipeline::tonemapping::tone_mapping;

const INV_PI: f32 = 0.31830988618;
const OUTLINE_FLAG_MASK: u32 = 1u;

// Must match `ToonOutlineUniform` in `toon/material.rs`.
struct ToonOutlineUniform {
    /// rgb: linear base_color * linear outline_color, a: base alpha factor.
    color: vec4<f32>,
    /// Columns of the 2x2 part of the base colour UV transform.
    uv_axes: vec4<f32>,
    /// xy: UV translation, z: width in pixels at 1080p, w: alpha cutoff.
    uv_offset: vec4<f32>,
    /// Bit 0: MASK alpha discard enabled.
    flags: u32,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(100)
var<uniform> outline: ToonOutlineUniform;
@group(constants::MATERIAL_BIND_GROUP) @binding(101)
var outline_texture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(102)
var outline_sampler: sampler;

struct OutlineVertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

// Same morph accumulation as bevy_pbr::render::mesh (positions and normals only).
/// The instance_index parameter must match vertex_in.instance_index (wgpu dx12 workaround).
@if(MORPH_TARGETS)
fn morph_vertex(vertex_in: UncompressedVertex, instance_index: u32) -> UncompressedVertex {
    var vertex = vertex_in;
    let first_vertex = mesh[instance_index].first_vertex_index;
    let vertex_index = vertex.index - first_vertex;
    let morph_descriptor_index = mesh[instance_index].morph_descriptor_index;

    let weight_count = morph::layer_count(morph_descriptor_index);
    for (var i: u32 = 0u; i < weight_count; i++) {
        let weight = morph::weight_at(i, morph_descriptor_index);
        if weight == 0.0 {
            continue;
        }
        vertex.position += weight * morph::morph_position(vertex_index, i, morph_descriptor_index);
        @if(VERTEX_NORMALS)
        vertex.normal += weight * morph::morph_normal(vertex_index, i, morph_descriptor_index);
    }
    return vertex;
}

@vertex
fn vertex(vertex_no_morph: Vertex) -> OutlineVertexOutput {
    var out: OutlineVertexOutput;
    let uncompressed_vertex_no_morph = decompress_vertex(vertex_no_morph, vertex_no_morph.instance_index);
@if(MORPH_TARGETS)
    var vertex = morph_vertex(uncompressed_vertex_no_morph, vertex_no_morph.instance_index);
@else
    var vertex = uncompressed_vertex_no_morph;

@if(SKINNED)
    let world_from_local = skinning::skin_model(
        vertex.joint_indices,
        vertex.joint_weights,
        vertex_no_morph.instance_index
    );
@else
    let world_from_local = mesh_functions::get_world_from_local(vertex_no_morph.instance_index);

@if(VERTEX_NORMALS && SKINNED)
    let world_normal = skinning::skin_normals(world_from_local, vertex.normal);
@if(VERTEX_NORMALS && !SKINNED)
    let world_normal = mesh_functions::mesh_normal_local_to_world(vertex.normal, vertex_no_morph.instance_index);
@if(!VERTEX_NORMALS)
    let world_normal = vec3<f32>(0.0);

    let world_position = mesh_functions::mesh_position_local_to_world(
        world_from_local,
        vec4<f32>(vertex.position, 1.0)
    );
    var clip = view.clip_from_world * world_position;

    // Constant screen-space width scaled from 1080p to the current viewport height.
    let width_px = outline.uv_offset.z * view.viewport.w / 1080.0;
    let viewport = max(view.viewport.zw, vec2<f32>(1.0));
    let dclip = view.clip_from_world * vec4<f32>(world_normal, 0.0);
    let pixel_dir = (dclip.xy * clip.w - clip.xy * dclip.w) * viewport;
    let pixel_len = length(pixel_dir);
    if (clip.w > 0.0 && width_px > 0.0 && pixel_len > 1e-6) {
        let offset_ndc = (pixel_dir / pixel_len) * width_px * 2.0 / viewport;
        clip = vec4<f32>(clip.xy + offset_ndc * clip.w, clip.zw);
    }
    out.position = clip;

@if(VERTEX_UVS_A)
    out.uv = vertex.uv;
@else
    out.uv = vec2<f32>(0.0);
    return out;
}

@fragment
fn fragment(in: OutlineVertexOutput) -> @location(0) vec4<f32> {
    let uv = mat2x2<f32>(outline.uv_axes.xy, outline.uv_axes.zw) * in.uv + outline.uv_offset.xy;
    // Without a texture the bind group holds Bevy's white fallback image.
    let paint = textureSampleBias(outline_texture, outline_sampler, uv, view.mip_bias);
    let color = outline.color * paint;
    if ((outline.flags & OUTLINE_FLAG_MASK) != 0u && color.a < outline.uv_offset.w) {
        discard;
    }

    // Light the ink using the brightest directional light so it tracks scene exposure.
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
    let radiance = select(
        vec3<f32>(0.85),
        (*light).color.rgb * view.exposure * INV_PI,
        has_light
    );
    var out = vec4<f32>(
        color.rgb * (radiance + lights.ambient_color.rgb * view.exposure),
        1.0
    );
@if(TONEMAP_IN_SHADER)
    out = tone_mapping(out, view.color_grading);
    return out;
}
