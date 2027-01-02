// Public author API for custom UI image shaders (`image(...).shader(...)`).
// Import bindings and helpers from `hiraku::ui` instead of hardcoding `@group(1) @binding(...)`.
import bevy_ui_render::ui_vertex_output as ui_vertex;
import hiraku_sprite3d::sampling::decode_color;

alias UiVertexOutput = ui_vertex::UiVertexOutput;
alias VertexOutput = ui_vertex::UiVertexOutput;

// Matches `UiQuadBindings::pointer` (`Vec4`, 16-byte uniform layout):
// - `uv`: normalized canvas UV in `[0.0, 1.0]` (`(0, 0)` top-left, `(1, 1)` bottom-right),
//   or `(-1.0, -1.0)` when the pointer is outside/inactive
// - `pressed`: `1.0` when primary pointer/touch is pressed while active on canvas, `0.0` otherwise
// - `inside`: `1.0` when pointer is inside/hovering the canvas, `0.0` otherwise
struct Pointer {
    uv: vec2<f32>,
    pressed: f32,
    inside: f32,
}

@group(1) @binding(0) var<uniform> tint: vec4<f32>;
@group(1) @binding(1) var<uniform> uv_u: vec4<f32>;
@group(1) @binding(2) var<uniform> uv_v: vec4<f32>;
@group(1) @binding(3) var source: texture_2d<f32>;
@group(1) @binding(4) var source_sampler: sampler;
@group(1) @binding(5) var<uniform> parameters: vec4<f32>;
@group(1) @binding(6) var<uniform> clock: vec4<f32>;
@group(1) @binding(7) var texture1: texture_2d<f32>;
@group(1) @binding(8) var texture2: texture_2d<f32>;
@group(1) @binding(9) var texture3: texture_2d<f32>;
@group(1) @binding(11) var<uniform> pointer: Pointer;
@group(1) @binding(14) var<uniform> image_uv_rect: vec4<f32>;
@group(1) @binding(15) var<uniform> sampling: vec4<u32>;

// Affine-projected local quad UV (equals `in.uv` for axis-aligned quads).
fn localUv(in: VertexOutput) -> vec2<f32> {
    let q = vec3<f32>(in.uv, 1.0);
    return vec2<f32>(dot(uv_u.xyz, q), dot(uv_v.xyz, q));
}

// Maps quad-local UV `[0, 1]` into the active texture atlas sub-rectangle.
fn sourceUv(uv: vec2<f32>) -> vec2<f32> {
    return mix(image_uv_rect.xy, image_uv_rect.zw, uv);
}

// Samples the primary UI image with atlas rect mapping, explicit gradients, and color-space decode.
fn sampleSource(uv: vec2<f32>) -> vec4<f32> {
    let tex_uv = sourceUv(uv);
    return decode_color(
        textureSampleGrad(source, source_sampler, tex_uv, dpdx(tex_uv), dpdy(tex_uv)),
        sampling.x,
    );
}
