// Both inputs already contain their full premultiplied stage. No source-over
// blend or secondary multiplication by coverage/alpha belongs in this pass.
@group(0) @binding(0) var frozen_stage: texture_2d<f32>;
@group(0) @binding(1) var live_stage: texture_2d<f32>;
@group(0) @binding(2) var rule: texture_2d<f32>;
// progress, softness, mask mode (0: none, 1: luminance, 2: RGB, 3: sRGB), unused
@group(0) @binding(3) var<uniform> settings: vec4<f32>;

@group(0) @binding(4) var rule_sampler: sampler;
fn srgb_threshold_at(pixel: vec2<i32>, last: vec2<i32>) -> f32 {
    let value = textureLoad(rule, clamp(pixel, vec2<i32>(0), last), 0).rgb;
    // Previously requested as art: recover authored mask values *before*
    // bilinear interpolation. Alpha never participates in a grayscale rule.
    let rgb = select(1.055 * pow(max(value, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - 0.055,
                     12.92 * value, value <= vec3<f32>(0.0031308));
    return dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn threshold(uv: vec2<f32>) -> f32 {
    if settings.z != 3.0 {
        let rgb = textureSampleLevel(rule, rule_sampler, uv, 0.0).rgb;
        if settings.z == 1.0 { return rgb.r; } // R or luminance+alpha
        return dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    }
    let size = textureDimensions(rule);
    let last = vec2<i32>(size) - 1;
    let texel = uv * vec2<f32>(size) - 0.5;
    let base = vec2<i32>(floor(texel));
    let f = fract(texel);
    return mix(mix(srgb_threshold_at(base, last), srgb_threshold_at(base + vec2<i32>(1, 0), last), f.x),
               mix(srgb_threshold_at(base + vec2<i32>(0, 1), last), srgb_threshold_at(base + vec2<i32>(1), last), f.x), f.y);
}

@fragment
fn fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    let progress = settings.x;
    if progress <= 0.0 { return textureLoad(frozen_stage, pixel, 0); }
    if progress >= 1.0 { return textureLoad(live_stage, pixel, 0); }
    var weight = progress;
    if settings.z != 0.0 {
        let boundary = threshold(position.xy / vec2<f32>(textureDimensions(live_stage)));
        let softness = settings.y;
        weight = step(boundary, progress);
        if softness > 0.0 {
            weight = smoothstep(boundary, boundary + softness, progress * (1.0 + softness));
        }
    }
    return mix(textureLoad(frozen_stage, pixel, 0), textureLoad(live_stage, pixel, 0), weight);
}
