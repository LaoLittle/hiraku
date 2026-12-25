import bevy_ui_render::ui_texture_slice::{UiVertexOutput, map_uvs_to_slice, sprite_texture, sprite_sampler};
import hiraku_sprite3d::sampling::{decode_color, linear_to_srgb_rgb};

@fragment
fn fragment(in: UiVertexOutput) -> @location(0) vec4<f32> {
    @if(SRGB_BLEND_SPACE)
    let vertex_color = vec4<f32>(linear_to_srgb_rgb(in.color.rgb), in.color.a);
    @if(!SRGB_BLEND_SPACE)
    let vertex_color = in.color;
    let uv = map_uvs_to_slice(in.uv, in.target_slices, in.texture_slices, in.repeat);
    let atlas_uv = in.atlas_rect.xy + uv * (in.atlas_rect.zw - in.atlas_rect.xy);
    return vertex_color * decode_color(textureSample(sprite_texture, sprite_sampler, atlas_uv), u32(constants::COLOR_SAMPLING));
}
