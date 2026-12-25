//! Image storage and color meaning are independent.
use bevy::{
    prelude::*,
    render::{extract_resource::ExtractResource, render_resource::TextureFormat},
};

#[derive(Resource, Default, Clone, ExtractResource)]
#[extract_app(bevy::render::RenderApp)]
pub struct ImageSampling(pub std::collections::HashMap<AssetId<Image>, u32>, pub bool);

impl ImageSampling {
    pub const fn is_srgb_blend(&self) -> bool {
        self.1
    }

    pub const fn blend_space_flag(&self) -> u32 {
        self.1 as u32
    }

    pub fn mode(&self, image: &Handle<Image>, images: &Assets<Image>) -> u32 {
        self.0.get(&image.id()).copied().unwrap_or_else(|| {
            images.get(image).map_or(0, |image| {
                color_mode_for_target(effective_image_format(image), true, self.1)
            })
        })
    }
}

pub fn effective_image_format(image: &Image) -> TextureFormat {
    image
        .texture_view_descriptor
        .as_ref()
        .and_then(|view| view.format)
        .unwrap_or(image.texture_descriptor.format)
}

pub fn color_mode(format: TextureFormat, srgb: bool) -> u32 {
    let channels = match format {
        TextureFormat::R8Unorm | TextureFormat::R16Unorm => 1,
        TextureFormat::Rg8Unorm | TextureFormat::Rg16Unorm => 2,
        _ => return if !srgb && format.is_srgb() { 5 } else { 0 },
    };
    channels + if srgb { 0 } else { 2 }
}

/// Computes the `decode_color` shader mode when compositing into either a linear-light
/// target (`srgb_target == false`) or a direct sRGB/gamma-space target (`srgb_target == true`).
pub fn color_mode_for_target(format: TextureFormat, srgb: bool, srgb_target: bool) -> u32 {
    if !srgb_target {
        return color_mode(format, srgb);
    }
    let channels = match format {
        TextureFormat::R8Unorm | TextureFormat::R16Unorm => 1,
        TextureFormat::Rg8Unorm | TextureFormat::Rg16Unorm => 2,
        _ => {
            return match (format.is_srgb(), srgb) {
                (true, true) | (false, false) => 5,
                (true, false) => 8,
                (false, true) => 0,
            };
        }
    };
    if srgb {
        channels + 2
    } else {
        channels + 5
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn covered_mix(a: Vec4, b: Vec4, amount: f32) -> Vec4 {
        let cover = |color: Vec4| (color.truncate() * color.w).extend(color.w);
        cover(a).lerp(cover(b), amount)
    }

    #[test]
    fn transparent_rgb_cannot_brighten_filtered_edges() {
        let opaque = Vec4::new(0.1, 0.2, 0.3, 1.0);
        let black = covered_mix(Vec4::ZERO, opaque, 0.5);
        let white = covered_mix(Vec4::new(1.0, 1.0, 1.0, 0.0), opaque, 0.5);
        assert_eq!(black, white);
        assert!(white.abs_diff_eq(Vec4::new(0.05, 0.1, 0.15, 0.5), 1e-6));
    }

    #[test]
    fn filtering_preserves_translucent_coverage_without_multiplying_alpha_twice() {
        let filtered = covered_mix(
            Vec4::new(0.8, 0.4, 0.2, 0.25),
            Vec4::new(0.2, 0.6, 0.8, 0.75),
            0.5,
        );
        assert!(filtered.abs_diff_eq(Vec4::new(0.175, 0.275, 0.325, 0.5), 1e-6));
        let mask = 0.4;
        assert!((filtered * mask).abs_diff_eq(Vec4::new(0.07, 0.11, 0.13, 0.2), 1e-6));
    }

    #[test]
    fn color_layout_and_transfer_are_independent() {
        assert_eq!(color_mode(TextureFormat::R8Unorm, true), 1);
        assert_eq!(color_mode(TextureFormat::Rg8Unorm, true), 2);
        assert_eq!(color_mode(TextureFormat::Rg8Unorm, false), 4);
        assert_eq!(color_mode(TextureFormat::Rgba8UnormSrgb, true), 0);
        assert_eq!(color_mode(TextureFormat::Rgba8UnormSrgb, false), 5);
    }

    #[test]
    fn color_mode_for_target_covers_linear_and_srgb_compositing_targets() {
        for format in [
            TextureFormat::R8Unorm,
            TextureFormat::R16Unorm,
            TextureFormat::Rg8Unorm,
            TextureFormat::Rg16Unorm,
            TextureFormat::Rgba8UnormSrgb,
            TextureFormat::Rgba8Unorm,
            TextureFormat::Rgba16Float,
        ] {
            for srgb in [false, true] {
                assert_eq!(
                    color_mode_for_target(format, srgb, false),
                    color_mode(format, srgb),
                    "linear target must preserve existing color_mode({format:?}, {srgb})"
                );
            }
        }

        // sRGB target (`srgb_target == true`):
        // 4-channel sRGB texture authored as sRGB must undo hardware sRGB->linear decode (mode 5).
        assert_eq!(color_mode_for_target(TextureFormat::Rgba8UnormSrgb, true, true), 5);
        // 4-channel linear texture authored as linear must encode linear->sRGB (mode 5).
        assert_eq!(color_mode_for_target(TextureFormat::Rgba8Unorm, false, true), 5);
        assert_eq!(color_mode_for_target(TextureFormat::Rgba16Float, false, true), 5);
        // 4-channel unorm texture already holding raw sRGB bytes passes straight through (mode 0).
        assert_eq!(color_mode_for_target(TextureFormat::Rgba8Unorm, true, true), 0);
        // 4-channel sRGB texture holding authored linear bytes undoes hardware decode and encodes to sRGB (mode 8).
        assert_eq!(color_mode_for_target(TextureFormat::Rgba8UnormSrgb, false, true), 8);

        // 1/2-channel unorm textures holding sRGB gray expand channels without sRGB->linear decode (modes 3/4).
        assert_eq!(color_mode_for_target(TextureFormat::R8Unorm, true, true), 3);
        assert_eq!(color_mode_for_target(TextureFormat::Rg8Unorm, true, true), 4);
        // 1/2-channel unorm textures holding linear gray expand channels and encode linear->sRGB (modes 6/7).
        assert_eq!(color_mode_for_target(TextureFormat::R8Unorm, false, true), 6);
        assert_eq!(color_mode_for_target(TextureFormat::Rg8Unorm, false, true), 7);
    }

    #[test]
    fn effective_image_format_and_sampling_mode_respect_srgb_view_descriptors() {
        let target = Image::new_target_texture(
            16,
            16,
            TextureFormat::Rgba8Unorm,
            Some(TextureFormat::Rgba8UnormSrgb),
        );
        assert_eq!(target.texture_descriptor.format, TextureFormat::Rgba8Unorm);
        assert_eq!(effective_image_format(&target), TextureFormat::Rgba8UnormSrgb);

        let mut images = Assets::<Image>::default();
        let handle = images.add(target);
        let linear_sampling = ImageSampling::default();
        assert!(!linear_sampling.is_srgb_blend());
        assert_eq!(linear_sampling.blend_space_flag(), 0);
        assert_eq!(linear_sampling.mode(&handle, &images), 0);

        let srgb_sampling = ImageSampling(Default::default(), true);
        assert!(srgb_sampling.is_srgb_blend());
        assert_eq!(srgb_sampling.blend_space_flag(), 1);
        assert_eq!(srgb_sampling.mode(&handle, &images), 5);
    }
}
