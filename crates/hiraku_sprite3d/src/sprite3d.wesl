import bevy_pbr::render::forward_io::VertexOutput;
import hiraku_sprite3d::sampling::decode_color;
@group(constants::MATERIAL_BIND_GROUP) @binding(3) var<uniform> sampling: vec4<u32>;

struct Layer {
    rect: vec4<f32>, bounds: vec4<f32>, tint: vec4<f32>, modes: vec4<f32>, flip: vec4<f32>,
};

struct Sprite { clip_bounds: vec4<f32>, clip_axes: vec4<f32>, tint: vec4<f32>, backface_tint: vec4<f32>, dissolve: vec4<f32>, blur: vec4<f32>, overlay: vec4<f32>, grade: vec4<f32>, count: vec4<u32>, layers: array<Layer, 32>, };

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> sprite: Sprite;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var atlas: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var atlas_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(4) var dissolve_texture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(5) var clip_texture: texture_2d<f32>;

// Premultiplied operands, including genuinely translucent layers.
fn compose(dst: vec4<f32>, src: vec4<f32>, multiply: bool) -> vec4<f32> {
    let alpha = src.a + dst.a * (1.0 - src.a);
    if multiply {
        return vec4<f32>(src.rgb * (1.0 - dst.a) + dst.rgb * (1.0 - src.a) + src.rgb * dst.rgb, alpha);
    }
    return vec4<f32>(src.rgb + dst.rgb * (1.0 - src.a), alpha);
}

fn covered_texel(pixel: vec2<i32>) -> vec4<f32> {
    let color = decode_color(textureLoad(atlas, pixel, 0), sampling.x);
    return vec4<f32>(color.rgb * color.a, color.a);
}

fn sample_layer(uv: vec2<f32>, origin: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
    let pixel = origin + clamp(uv * size, vec2<f32>(0.5), max(size - 0.5, vec2<f32>(0.5))) - 0.5;
    let sampled = decode_color(textureSampleLevel(atlas, atlas_sampler, (pixel + 0.5) / vec2<f32>(textureDimensions(atlas)), 0.0), sampling.x);
    if sampled.a <= 0.0 { return vec4<f32>(0.0); }
    if sampled.a >= 1.0 { return sampled; }
    let lower = vec2<i32>(floor(pixel));
    let upper = min(lower + vec2<i32>(1), vec2<i32>(origin + size - 1.0));
    let fraction = fract(pixel);
    let top = mix(covered_texel(lower), covered_texel(vec2<i32>(upper.x, lower.y)), fraction.x);
    let bottom = mix(covered_texel(vec2<i32>(lower.x, upper.y)), covered_texel(upper), fraction.x);
    return mix(top, bottom, fraction.y);
}

fn composed_color(composed_uv: vec2<f32>) -> vec4<f32> {
    let dimensions = vec2<f32>(textureDimensions(atlas));
    var masks: array<f32, 8>;
    var result = vec4<f32>(0.0);
    var previous_base = result;
    var previous_masks: array<f32, 8>;
    for (var i = 0u; i < min(sprite.count.x, 32u); i += 1u) {
        let layer = sprite.layers[i];
        let outgoing = result;
        let outgoing_masks = masks;
        let replacing = i > 0u && layer.flip.z >= 0.0;
        if replacing { result = previous_base; masks = previous_masks; }
        previous_base = result;
        previous_masks = masks;
        var uv = (composed_uv - layer.bounds.xy) / layer.bounds.zw;
        let inside = all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0));
        uv = select(uv, vec2<f32>(1.0) - uv, layer.flip.xy > vec2<f32>(0.0));
        let origin = select(layer.rect.xy, vec2<f32>(0.0), layer.rect.z <= 0.0);
        let size = select(layer.rect.zw, dimensions, layer.rect.z <= 0.0);
        var texel = vec4<f32>(0.0);
        if inside { texel = sample_layer(uv, origin, size); }
        let layer_tint = resolve_tint(layer.tint);
        let sample_color = texel * vec4<f32>(layer_tint.rgb * layer_tint.a, layer_tint.a);
        var alpha = sample_color.a;
        var coverage = 1.0;
        let mode = u32(layer.modes.y);
        let reference = u32(layer.modes.z);
        if mode != 0u && reference >= 1u && reference <= 8u {
            if mode == 1u { coverage = masks[reference - 1u]; alpha *= coverage; }
            else {
                let coverage = select(select(0.0, alpha, alpha > layer.modes.w), select(0.0, 1.0, texel.a > layer.modes.w), mode >= 4u);
                masks[reference - 1u] = max(masks[reference - 1u], coverage);
            }
        }
        if mode != 2u && mode != 4u {
            result = compose(result, vec4<f32>(sample_color.rgb * coverage, alpha), layer.modes.x > 0.0);
        }
        if replacing {
            result = mix(outgoing, result, layer.flip.z);
            for (var m = 0u; m < 8u; m += 1u) {
                masks[m] = mix(outgoing_masks[m], masks[m], layer.flip.z);
            }
        }
    }
    return result;
}

fn linear_to_srgb_channel(c: f32) -> f32 {
    let x = clamp(c, 0.0, 1.0);
    return select(1.055 * pow(x, 1.0 / 2.4) - 0.055, x * 12.92, x <= 0.0031308);
}

fn srgb_to_linear_channel(c: f32) -> f32 {
    let x = clamp(c, 0.0, 1.0);
    return select(pow((x + 0.055) / 1.055, 2.4), x / 12.92, x <= 0.04045);
}

fn resolve_tint(t: vec4<f32>) -> vec4<f32> {
    if sampling.w == 0u {
        return t;
    }
    return vec4<f32>(
        linear_to_srgb_channel(t.r),
        linear_to_srgb_channel(t.g),
        linear_to_srgb_channel(t.b),
        t.a,
    );
}

fn apply_color_grade(premul: vec4<f32>, overlay: vec4<f32>, grade: vec4<f32>) -> vec4<f32> {
    if premul.a <= 0.0001 || (overlay.a <= 0.0 && grade.x == 0.0 && grade.y == 0.0) {
        return premul;
    }
    let straight = max(premul.rgb / premul.a, vec3<f32>(0.0));
    var srgb = clamp(straight, vec3<f32>(0.0), vec3<f32>(1.0));
    if sampling.w == 0u {
        srgb = vec3<f32>(
            linear_to_srgb_channel(straight.r),
            linear_to_srgb_channel(straight.g),
            linear_to_srgb_channel(straight.b),
        );
    }
    if overlay.a > 0.0 {
        let src = overlay.rgb;
        let ov = select(
            vec3<f32>(1.0) - 2.0 * (vec3<f32>(1.0) - srgb) * (vec3<f32>(1.0) - src),
            2.0 * srgb * src,
            srgb < vec3<f32>(0.5),
        );
        srgb = mix(srgb, ov, overlay.a);
    }
    if grade.x != 0.0 || grade.y != 0.0 {
        let factor = max(0.0, 1.0 + grade.y);
        srgb = clamp((srgb - vec3<f32>(0.5)) * factor + vec3<f32>(0.5) + vec3<f32>(grade.x), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    if sampling.w != 0u {
        return vec4<f32>(srgb * premul.a, premul.a);
    }
    let out_linear = vec3<f32>(
        srgb_to_linear_channel(srgb.r),
        srgb_to_linear_channel(srgb.g),
        srgb_to_linear_channel(srgb.b),
    );
    return vec4<f32>(out_linear * premul.a, premul.a);
}

@fragment
fn fragment(mesh: VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let delta = mesh.world_position.xy - sprite.clip_bounds.xy;
    let local = vec2<f32>(dot(delta, sprite.clip_axes.xy), dot(delta, vec2<f32>(-sprite.clip_axes.y, sprite.clip_axes.x)));
    let outside = sprite.clip_axes.z > 0.0 && any(abs(local) > sprite.clip_bounds.zw);
    var result = vec4<f32>(0.0);
    if sprite.blur.x > 0.0 {
        // Normalized binomial Gaussian over PREMULTIPLIED composed RGBA. Mask
        // coverage is evaluated at each sample, not blurred in the source atlas.
        let weights = array<f32, 5>(1.0, 4.0, 6.0, 4.0, 1.0);
        let natural_size = select(vec2<f32>(textureDimensions(atlas)), sprite.layers[0].rect.zw, sprite.layers[0].rect.z > 0.0);
        let quad_size = select(natural_size, sprite.blur.yz, all(sprite.blur.yz > vec2<f32>(0.0)));
        let step_uv = vec2<f32>(sprite.blur.x * 0.5) / max(quad_size, vec2<f32>(1.0));
        for (var y = 0u; y < 5u; y += 1u) {
            for (var x = 0u; x < 5u; x += 1u) {
                let offset = vec2<f32>(f32(x) - 2.0, f32(y) - 2.0) * step_uv;
                result += composed_color(mesh.uv + offset) * (weights[x] * weights[y] / 256.0);
            }
        }
    } else {
        result = composed_color(mesh.uv);
    }
    result = apply_color_grade(result, sprite.overlay, sprite.grade);
    // Apply group opacity only after internal overlaps have been resolved.
    let tint = resolve_tint(sprite.tint) * select(resolve_tint(sprite.backface_tint), vec4<f32>(1.0), front);
    if outside { discard; }
    var clip_cov = 1.0;
    if sprite.clip_axes.w > 0.0 {
        let clip_uv = vec2<f32>(local.x, -local.y) / (2.0 * sprite.clip_bounds.zw) + 0.5;
        clip_cov = textureSampleLevel(clip_texture, atlas_sampler, clip_uv, 0.0).a;
    }
    var dissolve_cov = 1.0;
    if sprite.dissolve.z > 0.0 {
        let rule = textureSampleLevel(dissolve_texture, atlas_sampler, mesh.position.xy / sprite.dissolve.zw, 0.0);
        let threshold = rule.r;
        let progress = sprite.dissolve.x;
        let softness = sprite.dissolve.y;
        dissolve_cov = step(threshold, progress);
        if softness > 0.0 {
            dissolve_cov = smoothstep(threshold, threshold + softness, progress * (1.0 + softness));
        }
        dissolve_cov = select(dissolve_cov, 0.0, progress <= 0.0);
        dissolve_cov = select(dissolve_cov, 1.0, progress >= 1.0);
        dissolve_cov *= rule.a;
    }
    let coverage = clip_cov * dissolve_cov;
    if coverage <= 0.0001 { discard; }
    return vec4<f32>(result.rgb * tint.rgb * tint.a * coverage, result.a * tint.a * coverage);
}
