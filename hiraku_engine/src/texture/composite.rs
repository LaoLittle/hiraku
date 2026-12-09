//! Declarative multi-layer (pure differential) composite textures loaded from `.texture.hson`.
//!
//! A composite `.texture.hson` defines a static, immutable image assembled from a base image
//! and one or more positioned/blended differential layers. Because it loads through Bevy's
//! `AssetLoader<Asset = Image>`, every engine surface (`bg`, `scene.picture`, UI `image`,
//! CG galleries, `StageEffect`, `char.hson` parts, and dependency preloading) consumes it
//! identically to a single-file texture while sharing deduplicated base/diff source files.

use std::path::{Component, Path, PathBuf};

use bevy::{
    asset::{AssetLoader, AssetPath, LoadContext, RenderAssetUsages, io::Reader},
    image::{CompressedImageFormats, ImageLoaderSettings, ImageType},
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};
use hiraku_script::hson;
use serde::Deserialize;
use thiserror::Error;

use super::{TextureFile, artwork::ColorSpace};

const MAX_COMPOSITE_DIMENSION: u32 = 16_384;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CompositeBlendMode {
    /// Standard straight-alpha Porter-Duff source-over compositing.
    #[default]
    Normal,
    /// Multiplies source and destination RGB channels weighted by source alpha.
    Multiply,
    /// Adds source RGB (scaled by source alpha) onto destination RGB, clamping to 1.0.
    Add,
    /// Overwrites destination RGBA directly with the tinted source pixel (ideal for opaque dirty rects).
    Replace,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct CompositeLayerFile {
    pub(crate) image: String,
    #[serde(default)]
    pub(crate) offset: [i32; 2],
    #[serde(default)]
    pub(crate) rect: Option<[u32; 4]>,
    #[serde(default)]
    pub(crate) blend: CompositeBlendMode,
    #[serde(default = "default_opacity")]
    pub(crate) opacity: f32,
    #[serde(default = "default_color")]
    pub(crate) color: [u8; 4],
}

const fn default_opacity() -> f32 {
    1.0
}

const fn default_color() -> [u8; 4] {
    [255, 255, 255, 255]
}

pub(crate) fn validate_composite_definition(
    size: Option<[u32; 2]>,
    layers: &[CompositeLayerFile],
) -> Result<(), String> {
    if layers.is_empty() {
        return Err("composite texture `layers` must contain at least one layer".into());
    }
    if let Some([w, h]) = size {
        if w == 0 || h == 0 {
            return Err("composite texture `size` dimensions must be non-zero".into());
        }
        if w > MAX_COMPOSITE_DIMENSION || h > MAX_COMPOSITE_DIMENSION {
            return Err(format!(
                "composite texture `size` ({w}x{h}) exceeds maximum {MAX_COMPOSITE_DIMENSION}"
            ));
        }
    }
    for (index, layer) in layers.iter().enumerate() {
        if layer.image.trim().is_empty() {
            return Err(format!("composite layer {index} has an empty `image` path"));
        }
        if !layer.opacity.is_finite() || !(0.0..=1.0).contains(&layer.opacity) {
            return Err(format!(
                "composite layer {index} `opacity` must be within 0.0..=1.0"
            ));
        }
        if let Some([_, _, rw, rh]) = layer.rect
            && (rw == 0 || rh == 0)
        {
            return Err(format!(
                "composite layer {index} `rect` width and height must be non-zero"
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Error)]
pub(crate) enum CompositeTextureError {
    #[error("failed to read composite texture descriptor: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to read layer image `{path}`: {source}")]
    ReadLayer {
        path: String,
        source: bevy::asset::ReadAssetBytesError,
    },
    #[error("invalid composite texture descriptor: {0}")]
    Descriptor(String),
    #[error("failed to decode layer image `{path}`: {message}")]
    Decode { path: String, message: String },
}

#[derive(Default, TypePath)]
pub(crate) struct CompositeTextureLoader;

impl AssetLoader for CompositeTextureLoader {
    type Asset = Image;
    type Settings = ImageLoaderSettings;
    type Error = CompositeTextureError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        settings: &Self::Settings,
        context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        load_composite_image(reader, settings, context).await
    }

    fn extensions(&self) -> &[&str] {
        &["texture.hson"]
    }
}

pub(crate) async fn load_composite_image(
    reader: &mut dyn Reader,
    settings: &ImageLoaderSettings,
    context: &mut LoadContext<'_>,
) -> Result<Image, CompositeTextureError> {
    let mut source_bytes = Vec::new();
    reader.read_to_end(&mut source_bytes).await?;
    let source = String::from_utf8(source_bytes)
        .map_err(|err| CompositeTextureError::Descriptor(format!("descriptor is not UTF-8: {err}")))?;
    let descriptor_label = context.path().to_string();
    let file: TextureFile = hson::from_str(&source).map_err(|err| {
        CompositeTextureError::Descriptor(err.render_with_options(
            &descriptor_label,
            &source,
            hiraku_script::RenderOptions::terminal(),
        ))
    })?;

    let layers: Vec<CompositeLayerFile> = match (file.image, file.layers) {
        (Some(_), Some(_)) => {
            return Err(CompositeTextureError::Descriptor(
                "texture cannot define both `image` and `layers`".into(),
            ));
        }
        (None, Some(layers)) => {
            validate_composite_definition(file.size, &layers)
                .map_err(CompositeTextureError::Descriptor)?;
            layers
        }
        (Some(image), None) => vec![CompositeLayerFile {
            image,
            offset: [0, 0],
            rect: None,
            blend: CompositeBlendMode::Normal,
            opacity: 1.0,
            color: [255, 255, 255, 255],
        }],
        (None, None) => {
            return Err(CompositeTextureError::Descriptor(
                "texture must define either `image` or `layers`".into(),
            ));
        }
    };

    let canonical_meta = file.metadata.canonical();
    let is_srgb = settings.is_srgb && canonical_meta.color_space == Some(ColorSpace::Srgb);

    let mut decoded_layers = Vec::with_capacity(layers.len());
    for layer in &layers {
        let asset_path = resolve_layer_asset_path(context.path(), &layer.image)
            .map_err(CompositeTextureError::Descriptor)?;
        let path_label = asset_path.to_string();
        let bytes = context
            .read_asset_bytes(asset_path.clone())
            .await
            .map_err(|source| CompositeTextureError::ReadLayer {
                path: path_label.clone(),
                source,
            })?;
        let rgba = decode_layer_rgba8(&path_label, &bytes)?;
        decoded_layers.push((rgba, layer));
    }

    let (canvas_w, canvas_h) = if let Some([w, h]) = file.size {
        (w, h)
    } else {
        let (first_img, first_layer) = &decoded_layers[0];
        if let Some([_, _, rw, rh]) = first_layer.rect {
            (rw, rh)
        } else {
            (first_img.width, first_img.height)
        }
    };
    if canvas_w == 0 || canvas_h == 0 || canvas_w > MAX_COMPOSITE_DIMENSION || canvas_h > MAX_COMPOSITE_DIMENSION {
        return Err(CompositeTextureError::Descriptor(format!(
            "resolved composite canvas size {canvas_w}x{canvas_h} is invalid"
        )));
    }

    let mut canvas = vec![0u8; (canvas_w as usize) * (canvas_h as usize) * 4];
    for (src, layer) in &decoded_layers {
        blend_layer_into_canvas(&mut canvas, canvas_w, canvas_h, src, layer)?;
    }

    let format = if is_srgb {
        TextureFormat::Rgba8UnormSrgb
    } else {
        TextureFormat::Rgba8Unorm
    };
    let mut image = Image::new(
        Extent3d {
            width: canvas_w,
            height: canvas_h,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        canvas,
        format,
        settings.asset_usage,
    );
    image.sampler = settings.sampler.clone();
    Ok(image)
}

pub(crate) struct DecodedRgba8 {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) data: Vec<u8>,
}

fn decode_layer_rgba8(path_label: &str, bytes: &[u8]) -> Result<DecodedRgba8, CompositeTextureError> {
    if path_label.ends_with(".uastc.ktx2") {
        let image = hiraku_uastc::decode(bytes, CompressedImageFormats::NONE).map_err(|err| {
            CompositeTextureError::Decode {
                path: path_label.to_string(),
                message: err.to_string(),
            }
        })?;
        return image_to_rgba8(path_label, image);
    }

    let ext = Path::new(path_label)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png");
    let image = Image::from_buffer(
        bytes,
        ImageType::Extension(ext),
        CompressedImageFormats::NONE,
        true,
        bevy::image::ImageSampler::Default,
        RenderAssetUsages::MAIN_WORLD,
    )
    .map_err(|err| CompositeTextureError::Decode {
        path: path_label.to_string(),
        message: err.to_string(),
    })?;
    image_to_rgba8(path_label, image)
}

fn image_to_rgba8(path_label: &str, image: Image) -> Result<DecodedRgba8, CompositeTextureError> {
    let width = image.width();
    let height = image.height();
    let converted = match image.texture_descriptor.format {
        TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb => image,
        _ => image
            .convert(TextureFormat::Rgba8Unorm)
            .ok_or_else(|| CompositeTextureError::Decode {
                path: path_label.to_string(),
                message: "unsupported pixel format for composite texture layer".into(),
            })?,
    };
    let data = converted.data.ok_or_else(|| CompositeTextureError::Decode {
        path: path_label.to_string(),
        message: "decoded layer image has no CPU pixel data".into(),
    })?;
    let expected = (width as usize) * (height as usize) * 4;
    if data.len() < expected {
        return Err(CompositeTextureError::Decode {
            path: path_label.to_string(),
            message: format!(
                "decoded layer byte length {} is smaller than expected {}",
                data.len(),
                expected
            ),
        });
    }
    Ok(DecodedRgba8 {
        width,
        height,
        data,
    })
}

pub(crate) fn blend_layer_into_canvas(
    canvas: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    src: &DecodedRgba8,
    layer: &CompositeLayerFile,
) -> Result<(), CompositeTextureError> {
    let (src_x0, src_y0, copy_w, copy_h) = match layer.rect {
        Some([x, y, w, h]) => {
            if x.saturating_add(w) > src.width || y.saturating_add(h) > src.height {
                return Err(CompositeTextureError::Descriptor(format!(
                    "composite layer `{}` rect [{x}, {y}, {w}, {h}] exceeds source image {}x{}",
                    layer.image, src.width, src.height
                )));
            }
            (x, y, w, h)
        }
        None => (0, 0, src.width, src.height),
    };

    let [off_x, off_y] = layer.offset;
    let dst_x_start = off_x.max(0);
    let dst_y_start = off_y.max(0);
    let dst_x_end = off_x.saturating_add(copy_w as i32).min(canvas_w as i32);
    let dst_y_end = off_y.saturating_add(copy_h as i32).min(canvas_h as i32);
    if dst_x_start >= dst_x_end || dst_y_start >= dst_y_end {
        return Ok(());
    }

    let tint = [
        f32::from(layer.color[0]) / 255.0,
        f32::from(layer.color[1]) / 255.0,
        f32::from(layer.color[2]) / 255.0,
        (f32::from(layer.color[3]) / 255.0) * layer.opacity.clamp(0.0, 1.0),
    ];
    let identity_tint = layer.color == [255, 255, 255, 255] && (layer.opacity - 1.0).abs() < 1e-6;

    for dst_y in dst_y_start..dst_y_end {
        let sy = src_y0 + (dst_y - off_y) as u32;
        let dst_row = (dst_y as usize) * (canvas_w as usize);
        let src_row = (sy as usize) * (src.width as usize);
        for dst_x in dst_x_start..dst_x_end {
            let sx = src_x0 + (dst_x - off_x) as u32;
            let si = (src_row + sx as usize) * 4;
            let di = (dst_row + dst_x as usize) * 4;

            let sr_u8 = src.data[si];
            let sg_u8 = src.data[si + 1];
            let sb_u8 = src.data[si + 2];
            let sa_u8 = src.data[si + 3];

            if identity_tint {
                match layer.blend {
                    CompositeBlendMode::Replace => {
                        canvas[di..di + 4].copy_from_slice(&src.data[si..si + 4]);
                        continue;
                    }
                    CompositeBlendMode::Normal if sa_u8 == 0 => continue,
                    CompositeBlendMode::Normal if sa_u8 == 255 => {
                        canvas[di..di + 4].copy_from_slice(&src.data[si..si + 4]);
                        continue;
                    }
                    _ => {}
                }
            }

            let sr = (f32::from(sr_u8) / 255.0) * tint[0];
            let sg = (f32::from(sg_u8) / 255.0) * tint[1];
            let sb = (f32::from(sb_u8) / 255.0) * tint[2];
            let sa = (f32::from(sa_u8) / 255.0) * tint[3];

            let dr = f32::from(canvas[di]) / 255.0;
            let dg = f32::from(canvas[di + 1]) / 255.0;
            let db = f32::from(canvas[di + 2]) / 255.0;
            let da = f32::from(canvas[di + 3]) / 255.0;

            let (out_r, out_g, out_b, out_a) = match layer.blend {
                CompositeBlendMode::Replace => (sr, sg, sb, sa),
                CompositeBlendMode::Normal => {
                    if sa <= 0.0 {
                        continue;
                    }
                    let oa = sa + da * (1.0 - sa);
                    if oa <= 0.0 {
                        (0.0, 0.0, 0.0, 0.0)
                    } else {
                        let inv = 1.0 / oa;
                        (
                            (sr * sa + dr * da * (1.0 - sa)) * inv,
                            (sg * sa + dg * da * (1.0 - sa)) * inv,
                            (sb * sa + db * da * (1.0 - sa)) * inv,
                            oa,
                        )
                    }
                }
                CompositeBlendMode::Multiply => {
                    if sa <= 0.0 {
                        continue;
                    }
                    let oa = sa + da * (1.0 - sa);
                    if oa <= 0.0 {
                        (0.0, 0.0, 0.0, 0.0)
                    } else {
                        let blend_r = dr * sr;
                        let blend_g = dg * sg;
                        let blend_b = db * sb;
                        let inv = 1.0 / oa;
                        (
                            (blend_r * sa * da + sr * sa * (1.0 - da) + dr * da * (1.0 - sa)) * inv,
                            (blend_g * sa * da + sg * sa * (1.0 - da) + dg * da * (1.0 - sa)) * inv,
                            (blend_b * sa * da + sb * sa * (1.0 - da) + db * da * (1.0 - sa)) * inv,
                            oa,
                        )
                    }
                }
                CompositeBlendMode::Add => {
                    if sa <= 0.0 {
                        continue;
                    }
                    let oa = (da + sa * (1.0 - da)).clamp(0.0, 1.0);
                    (
                        (dr + sr * sa).clamp(0.0, 1.0),
                        (dg + sg * sa).clamp(0.0, 1.0),
                        (db + sb * sa).clamp(0.0, 1.0),
                        oa,
                    )
                }
            };

            canvas[di] = float_to_u8(out_r);
            canvas[di + 1] = float_to_u8(out_g);
            canvas[di + 2] = float_to_u8(out_b);
            canvas[di + 3] = float_to_u8(out_a);
        }
    }
    Ok(())
}

#[inline]
fn float_to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

fn resolve_layer_asset_path(
    descriptor_path: &AssetPath<'_>,
    relative: &str,
) -> Result<AssetPath<'static>, String> {
    if relative.contains("://") {
        return Ok(AssetPath::parse(relative).into_owned());
    }
    let base_dir = descriptor_path
        .path()
        .parent()
        .unwrap_or_else(|| Path::new(""));
    let joined = base_dir.join(relative);
    let normalized = normalize_relative_path(&joined)?;
    Ok(AssetPath::from_path(&normalized)
        .with_source(descriptor_path.source().clone_owned())
        .into_owned())
}

fn normalize_relative_path(path: &Path) -> Result<PathBuf, String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(segment) => parts.push(segment),
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return Err(format!(
                        "composite layer path `{}` escapes asset root",
                        path.display()
                    ));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "composite layer path `{}` must be relative",
                    path.display()
                ));
            }
        }
    }
    let mut out = PathBuf::new();
    for segment in parts {
        out.push(segment);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::io::{
        AssetSourceBuilder, AssetSourceId,
        memory::{Dir, MemoryAssetReader},
    };
    use std::path::PathBuf;

    fn encode_rgba_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png)
            .expect("encode synthetic PNG");
        out.into_inner()
    }

    fn load_composite_from_memory(dir: Dir, descriptor_path: &'static str) -> Image {
        let mut app = App::new();
        app.register_asset_source(
            AssetSourceId::Default,
            AssetSourceBuilder::new(move || Box::new(MemoryAssetReader { root: dir.clone() })),
        )
        .add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Image>()
        .register_asset_loader(CompositeTextureLoader);

        let handle: Handle<Image> = app.world().resource::<AssetServer>().load(descriptor_path);
        for _ in 0..200 {
            app.update();
            if let Some(image) = app.world().resource::<Assets<Image>>().get(&handle) {
                return image.clone();
            }
            if let Some(bevy::asset::LoadState::Failed(err)) = app
                .world()
                .resource::<AssetServer>()
                .get_load_state(&handle)
            {
                panic!("composite load failed: {err:?}");
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("timed out loading composite texture `{descriptor_path}`");
    }

    #[test]
    fn composites_base_offset_diff_crop_and_blend_modes_via_asset_loader() {
        let dir = Dir::default();
        // Base 4x4 opaque blue-grey background
        dir.insert_asset(
            Path::new("cg/base.png"),
            encode_rgba_png(4, 4, [100, 120, 200, 255]),
        );
        // 2x2 opaque red differential patch at offset (1, 1)
        dir.insert_asset(
            Path::new("cg/face.png"),
            encode_rgba_png(2, 2, [220, 40, 20, 255]),
        );
        // 4x4 half-brightness multiply layer, cropped to 1x1 and placed at (3, 3)
        dir.insert_asset(
            Path::new("cg/shade.png"),
            encode_rgba_png(4, 4, [128, 128, 128, 255]),
        );
        dir.insert_asset(
            Path::new("cg/ev01_smile.texture.hson"),
            br#".{
                name: "cg/ev01_smile",
                layers: [
                    .{ image: "base.png" },
                    .{ image: "face.png", offset: (1, 1) },
                    .{ image: "shade.png", offset: (3, 3), rect: [0, 0, 1, 1], blend: "multiply" },
                ],
            }"#
            .to_vec(),
        );

        let image = load_composite_from_memory(dir, "cg/ev01_smile.texture.hson");
        assert_eq!(image.size(), UVec2::new(4, 4));
        assert_eq!(image.texture_descriptor.format, TextureFormat::Rgba8UnormSrgb);
        let data = image.data.as_ref().expect("composite pixels");
        let px = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * 4 + x) * 4;
            [data[i], data[i + 1], data[i + 2], data[i + 3]]
        };
        // Untouched base corner
        assert_eq!(px(0, 0), [100, 120, 200, 255]);
        // Differential patch at (1..3, 1..3)
        assert_eq!(px(1, 1), [220, 40, 20, 255]);
        assert_eq!(px(2, 2), [220, 40, 20, 255]);
        // Multiplied corner at (3, 3): roughly half of [100, 120, 200]
        let shaded = px(3, 3);
        assert!((49..=51).contains(&shaded[0]), "shaded R={}", shaded[0]);
        assert!((59..=61).contains(&shaded[1]), "shaded G={}", shaded[1]);
        assert!((99..=101).contains(&shaded[2]), "shaded B={}", shaded[2]);
        assert_eq!(shaded[3], 255);
    }

    #[test]
    fn composite_loader_decodes_uastc_ktx2_layers() {
        // Synthetic 4x4 solid-color UASTC block (RGBA [40, 80, 120, 255]).
        let mut ktx2 = vec![0u8; 176];
        ktx2[..12].copy_from_slice(b"\xabKTX 20\xbb\r\n\x1a\n");
        for (offset, value) in [
            (16, 1u32),
            (20, 4),
            (24, 4),
            (36, 1),
            (40, 1),
            (48, 104),
            (52, 44),
            (104, 44),
            (112, 2 | (40 << 16)),
            (116, 166 | (1 << 8) | (2 << 16)),
            (120, 3 | (3 << 8)),
            (124, 16),
            (132, (127 << 16) | (3 << 24)),
            (144, u32::MAX),
        ] {
            ktx2[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (offset, value) in [(80, 160u64), (88, 16), (96, 16)] {
            ktx2[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }
        let solid = 0x17u64 | (40 << 5) | (80 << 13) | (120 << 21) | (255 << 29);
        ktx2[160..168].copy_from_slice(&solid.to_le_bytes());

        let dir = Dir::default();
        dir.insert_asset(Path::new("textures/encoded/base.uastc.ktx2"), ktx2);
        dir.insert_asset(
            Path::new("textures/cg/ev01.texture.hson"),
            br#".{
                name: "cg/ev01",
                layers: [
                    .{ image: "../encoded/base.uastc.ktx2" },
                ],
            }"#
            .to_vec(),
        );

        let image = load_composite_from_memory(dir, "textures/cg/ev01.texture.hson");
        assert_eq!(image.size(), UVec2::new(4, 4));
        let data = image.data.as_ref().expect("uastc composite pixels");
        assert_eq!(&data[0..4], &[40, 80, 120, 255]);
    }

    #[test]
    fn catalog_indexes_composite_texture_and_rejects_invalid_combinations() {
        use crate::texture::load_texture_catalog;
        use crate::vfs::{HdpArchiveStore, HdpVfs};
        use hiraku_hdp::{Archive, PackOptions, PackageBuilder};
        use std::sync::Arc;

        let mut package = PackageBuilder::new();
        package
            .add_file("settings.hson", br#".{ texturesDir: "textures" }"#)
            .unwrap();
        package
            .add_file(
                "textures/cg/ev01_smile.texture.hson",
                br#".{
                    name: "cg/ev01_smile",
                    size: (1920, 1080),
                    layers: [
                        .{ image: "ev01_base.png" },
                        .{ image: "ev01_face_smile.png", offset: (612, 188) },
                    ],
                }"#,
            )
            .unwrap();
        let bytes = package.build(PackOptions::default()).unwrap();
        let archive = Archive::from_bytes(Arc::<[u8]>::from(bytes.volumes[0].clone())).unwrap();
        let store = HdpArchiveStore::default();
        store
            .publish(Arc::new(archive), PathBuf::from("comp.hdp"))
            .unwrap();
        let vfs = HdpVfs::new_with_config_and_store(
            "unused",
            "hdp://comp.hdp/settings.hson",
            "startup.hks",
            store,
        );
        let catalog = load_texture_catalog(&vfs).expect("catalog loads composite descriptor");
        let resolved = catalog
            .resolve("cg/ev01_smile")
            .expect("composite texture registered");
        assert!(resolved.path.ends_with("textures/cg/ev01_smile.texture.hson"));
        assert_eq!(resolved.rect, None);

        // Reject invalid combinations
        assert!(validate_composite_definition(None, &[]).is_err());
        assert!(
            validate_composite_definition(
                Some([0, 100]),
                &[CompositeLayerFile {
                    image: "a.png".into(),
                    offset: [0, 0],
                    rect: None,
                    blend: CompositeBlendMode::Normal,
                    opacity: 1.0,
                    color: [255, 255, 255, 255],
                }]
            )
            .is_err()
        );
        assert!(
            validate_composite_definition(
                None,
                &[CompositeLayerFile {
                    image: "a.png".into(),
                    offset: [0, 0],
                    rect: None,
                    blend: CompositeBlendMode::Normal,
                    opacity: 1.5,
                    color: [255, 255, 255, 255],
                }]
            )
            .is_err()
        );
    }
}
