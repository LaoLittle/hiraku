fn linear_to_srgb_rgb(linear: vec3<f32>) -> vec3<f32> {
    let clamped = max(linear, vec3<f32>(0.0));
    return select(
        1.055 * pow(clamped, vec3<f32>(1.0 / 2.4)) - 0.055,
        clamped * 12.92,
        clamped <= vec3<f32>(0.0031308),
    );
}

fn decode_color(sampled: vec4<f32>, mode: u32) -> vec4<f32> {
    if mode == 0u { return sampled; }
    if mode == 5u {
        return vec4<f32>(linear_to_srgb_rgb(sampled.rgb), sampled.a);
    }
    if mode == 8u {
        return vec4<f32>(linear_to_srgb_rgb(linear_to_srgb_rgb(sampled.rgb)), sampled.a);
    }
    var gray = sampled.r;
    if mode <= 2u {
        gray = select(pow((gray + 0.055) / 1.055, 2.4), gray / 12.92, gray <= 0.04045);
    } else if mode >= 6u {
        let clamped = max(gray, 0.0);
        gray = select(1.055 * pow(clamped, 1.0 / 2.4) - 0.055, clamped * 12.92, clamped <= 0.0031308);
    }
    return vec4<f32>(vec3<f32>(gray), select(1.0, sampled.g, mode == 2u || mode == 4u || mode == 7u));
}
