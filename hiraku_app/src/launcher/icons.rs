//! Embedded Lucide UI icons (ISC License, see `assets/icons/lucide/LICENSE`)
//! and HDP icon texture decoding for the launcher.
use bevy::{
    asset::RenderAssetUsages,
    image::{ImageSampler, ImageType},
    prelude::*,
};

const ICON_EXTERNAL_LINK_PNG: &[u8] = include_bytes!("../../assets/icons/lucide/external-link.png");
const ICON_CIRCLE_PLUS_PNG: &[u8] = include_bytes!("../../assets/icons/lucide/circle-plus.png");
const ICON_IMAGE_PNG: &[u8] = include_bytes!("../../assets/icons/lucide/image.png");
const ICON_PLAY_PNG: &[u8] = include_bytes!("../../assets/icons/lucide/play.png");
const ICON_TRASH_PNG: &[u8] = include_bytes!("../../assets/icons/lucide/trash.png");

#[derive(Resource, Clone)]
pub(crate) struct LauncherIcons {
    pub(crate) external_link: Handle<Image>,
    pub(crate) circle_plus: Handle<Image>,
    pub(crate) image_placeholder: Handle<Image>,
    pub(crate) play: Handle<Image>,
    pub(crate) trash: Handle<Image>,
}

impl LauncherIcons {
    pub(crate) fn load(images: &mut Assets<Image>) -> Self {
        Self {
            external_link: decode_png_icon(images, ICON_EXTERNAL_LINK_PNG),
            circle_plus: decode_png_icon(images, ICON_CIRCLE_PLUS_PNG),
            image_placeholder: decode_png_icon(images, ICON_IMAGE_PNG),
            play: decode_png_icon(images, ICON_PLAY_PNG),
            trash: decode_png_icon(images, ICON_TRASH_PNG),
        }
    }
}

fn decode_png_icon(images: &mut Assets<Image>, bytes: &[u8]) -> Handle<Image> {
    let mut image = Image::from_buffer(
        bytes,
        ImageType::Extension("png"),
        bevy::image::CompressedImageFormats::NONE,
        true,
        ImageSampler::linear(),
        RenderAssetUsages::RENDER_WORLD,
    )
    .expect("embedded Lucide PNG icon must decode");
    image.sampler = ImageSampler::linear();
    images.add(image)
}

pub(crate) fn decode_game_icon(images: &mut Assets<Image>, bytes: &[u8]) -> Option<Handle<Image>> {
    let dynamic = image::load_from_memory(bytes).ok()?;
    let rgba = dynamic.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let mut bevy_image = Image::new(
        bevy::render::render_resource::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        bevy::render::render_resource::TextureDimension::D2,
        rgba.into_raw(),
        bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    bevy_image.sampler = ImageSampler::linear();
    Some(images.add(bevy_image))
}
