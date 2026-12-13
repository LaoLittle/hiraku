// Procedural pan/zoom graph grid background shader for the Story Flow Node Graph (Bevy 0.20 WESL).

import bevy_ui_render::ui_vertex_output::UiVertexOutput;

struct GraphGridUniforms {
    offset: vec2<f32>,
    zoom: f32,
    spacing: f32,
    bg_color: vec4<f32>,
    minor_color: vec4<f32>,
    major_color: vec4<f32>,
};

@group(1) @binding(0)
var<uniform> u: GraphGridUniforms;

@fragment
fn fragment(in: UiVertexOutput) -> @location(0) vec4<f32> {
    let pixel = in.uv * in.size;
    let world = (pixel - u.offset) / max(u.zoom, 0.05);

    let minor_step = max(u.spacing, 8.0);
    let major_step = minor_step * 5.0;

    let minor_coord = abs(fract(world / minor_step + 0.5) - 0.5) * minor_step * u.zoom;
    let major_coord = abs(fract(world / major_step + 0.5) - 0.5) * major_step * u.zoom;

    let minor_line = 1.0 - smoothstep(0.4, 1.2, min(minor_coord.x, minor_coord.y));
    let major_line = 1.0 - smoothstep(0.5, 1.4, min(major_coord.x, major_coord.y));

    var col = mix(u.bg_color, u.minor_color, minor_line * u.minor_color.a);
    col = mix(col, u.major_color, major_line * u.major_color.a);
    return vec4<f32>(col.rgb, 1.0);
}
