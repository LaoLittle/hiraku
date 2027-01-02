//! Declarative multi-layer (pure differential) composite textures loaded from `.texture.hson`.
//!
//! A composite `.texture.hson` defines a static, immutable image assembled from a base image
//! and one or more positioned/blended differential layers. Because it loads through Bevy's
//! `AssetLoader<Asset = Image>`, every engine surface (`bg`, `scene.picture`, UI `image`,
//! CG galleries, `StageEffect`, `char.hson` parts, and dependency preloading) consumes it
//! identically to a single-file texture while sharing deduplicated base/diff source files.

use std::collections::HashMap;
use std::io::Cursor;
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

pub(crate) const MAX_COMPOSITE_DIMENSION: u32 = 16_384;
pub(crate) const MAX_COMPOSITE_LAYERS: usize = 128;
pub(crate) const MAX_COMPOSITE_PIXELS: u64 = 67_108_864; // 8192 x 8192
pub(crate) const MAX_COMPOSITE_RGBA_BYTES: usize = 256 * 1024 * 1024; // 256 MiB
pub(crate) const MAX_ENCODED_LAYER_BYTES: usize = 128 * 1024 * 1024; // 128 MiB
pub(crate) const MAX_DESCRIPTOR_BYTES: usize = 4 * 1024 * 1024; // 4 MiB

pub(crate) fn checked_composite_rgba_byte_len(width: u32, height: u32) -> Result<usize, String> {
    if width == 0 || height == 0 {
        return Err(format!(
            "composite image dimensions {width}x{height} must be non-zero"
        ));
    }
    if width > MAX_COMPOSITE_DIMENSION || height > MAX_COMPOSITE_DIMENSION {
        return Err(format!(
            "composite image dimensions {width}x{height} exceed maximum {MAX_COMPOSITE_DIMENSION}"
        ));
    }
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or_else(|| format!("composite image pixel count overflow for {width}x{height}"))?;
    if pixels > MAX_COMPOSITE_PIXELS {
        return Err(format!(
            "composite image dimensions {width}x{height} ({pixels} px) exceed maximum pixel budget ({MAX_COMPOSITE_PIXELS} px)"
        ));
    }
    let bytes = usize::try_from(pixels)
        .ok()
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| format!("composite image byte size overflow for {width}x{height}"))?;
    if bytes > MAX_COMPOSITE_RGBA_BYTES {
        return Err(format!(
            "composite image dimensions {width}x{height} ({bytes} bytes) exceed maximum byte budget ({MAX_COMPOSITE_RGBA_BYTES} bytes)"
        ));
    }
    Ok(bytes)
}

pub(crate) fn is_texture_hson_str(path: &str) -> bool {
    let trimmed = path.trim();
    let without_label = trimmed.split('#').next().unwrap_or(trimmed);
    without_label
        .trim()
        .to_ascii_lowercase()
        .ends_with(".texture.hson")
}

/// Shared T9 validation for texture descriptor `image` references across runtime catalog indexing,
/// runtime composite loading, and editor direct descriptor decoding.
///
/// Rejects empty paths, nested `.texture.hson` descriptors (including labeled disguises such as
/// `inner.texture.hson#label.png` or `inner.texture.hson#`), unexpected URI schemes, malformed
/// Bevy `AssetPath` syntax (including trailing `#`), and `#` sub-asset labels.
pub(crate) fn validate_texture_image_reference(
    raw: &str,
    resolved: Option<&str>,
    allow_resolved_source_uri: bool,
) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("texture `image` path must not be empty".into());
    }
    if is_texture_hson_str(trimmed) || resolved.is_some_and(is_texture_hson_str) {
        let target = resolved.unwrap_or(trimmed);
        return Err(format!(
            "texture `image` (`{target}`) references a nested `.texture.hson` descriptor, which is not supported"
        ));
    }
    if trimmed.contains("://") {
        return Err(format!(
            "texture `image` (`{trimmed}`) must be relative without a URI scheme"
        ));
    }
    let parsed_raw = AssetPath::try_parse(trimmed)
        .map_err(|err| format!("texture `image` (`{trimmed}`) is not a valid asset path: {err}"))?;
    if is_texture_hson_str(&parsed_raw.path().to_string_lossy()) {
        return Err(format!(
            "texture `image` (`{trimmed}`) references a nested `.texture.hson` descriptor, which is not supported"
        ));
    }
    if parsed_raw.label().is_some() || trimmed.contains('#') {
        return Err(format!(
            "texture `image` (`{trimmed}`) must not contain a `#` sub-asset label"
        ));
    }

    if let Some(res) = resolved {
        if !allow_resolved_source_uri && res.contains("://") {
            return Err(format!(
                "texture `image` (`{res}`) must be relative without a URI scheme"
            ));
        }
        let parsed_res = AssetPath::try_parse(res)
            .map_err(|err| format!("texture `image` (`{res}`) is not a valid asset path: {err}"))?;
        if is_texture_hson_str(&parsed_res.path().to_string_lossy()) {
            return Err(format!(
                "texture `image` (`{res}`) references a nested `.texture.hson` descriptor, which is not supported"
            ));
        }
        if parsed_res.label().is_some() || res.contains('#') {
            return Err(format!(
                "texture `image` (`{res}`) must not contain a `#` sub-asset label"
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CompositeBlendMode {
    /// Standard straight-alpha Porter-Duff source-over compositing.
    #[default]
    Normal,
    /// Multiplies source and destination RGB channels weighted by source alpha.
    Multiply,
    /// Adds source RGB onto destination RGB using coverage-aware premultiplied addition.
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
    if layers.len() > MAX_COMPOSITE_LAYERS {
        return Err(format!(
            "composite texture has {} layers, exceeding maximum {MAX_COMPOSITE_LAYERS}",
            layers.len()
        ));
    }
    if let Some([w, h]) = size {
        checked_composite_rgba_byte_len(w, h)?;
    }
    for (index, layer) in layers.iter().enumerate() {
        let trimmed = layer.image.trim();
        validate_texture_image_reference(trimmed, None, false)
            .map_err(|msg| format!("composite layer {index}: {msg}"))?;
        let _ = classify_layer_format(trimmed)
            .map_err(|err| format!("composite layer {index} (`{trimmed}`): {err}"))?;
        if !layer.opacity.is_finite() || !(0.0..=1.0).contains(&layer.opacity) {
            return Err(format!(
                "composite layer {index} `opacity` must be within 0.0..=1.0"
            ));
        }
        if let Some([x, y, rw, rh]) = layer.rect {
            if rw == 0 || rh == 0 {
                return Err(format!(
                    "composite layer {index} `rect` width and height must be non-zero"
                ));
            }
            if x.checked_add(rw).is_none() || y.checked_add(rh).is_none() {
                return Err(format!(
                    "composite layer {index} `rect` [{x}, {y}, {rw}, {rh}] overflows u32 bounds"
                ));
            }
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

async fn read_reader_bounded(
    reader: &mut dyn Reader,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, CompositeTextureError> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let remaining_plus_one = max_bytes.saturating_add(1).saturating_sub(out.len());
        if remaining_plus_one == 0 {
            return Err(CompositeTextureError::Descriptor(format!(
                "{label} exceeds maximum {max_bytes} bytes"
            )));
        }
        let to_read = chunk.len().min(remaining_plus_one);
        let n = futures_lite::io::AsyncReadExt::read(reader, &mut chunk[..to_read]).await?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > max_bytes {
            return Err(CompositeTextureError::Descriptor(format!(
                "{label} byte length exceeds maximum {max_bytes}"
            )));
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Ok(out)
}

pub(crate) async fn load_composite_image(
    reader: &mut dyn Reader,
    settings: &ImageLoaderSettings,
    context: &mut LoadContext<'_>,
) -> Result<Image, CompositeTextureError> {
    let descriptor_label = context.path().to_string();
    let source_bytes =
        read_reader_bounded(reader, MAX_DESCRIPTOR_BYTES, "descriptor").await?;
    let source = String::from_utf8(source_bytes)
        .map_err(|err| CompositeTextureError::Descriptor(format!("descriptor is not UTF-8: {err}")))?;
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
        (Some(image), None) => {
            if file.size.is_some() {
                return Err(CompositeTextureError::Descriptor(
                    "`size` is only supported on composite textures with `layers`".into(),
                ));
            }
            let single = vec![CompositeLayerFile {
                image,
                offset: [0, 0],
                rect: None,
                blend: CompositeBlendMode::Normal,
                opacity: 1.0,
                color: [255, 255, 255, 255],
            }];
            validate_composite_definition(None, &single)
                .map_err(CompositeTextureError::Descriptor)?;
            single
        }
        (None, None) => {
            return Err(CompositeTextureError::Descriptor(
                "texture must define either `image` or `layers`".into(),
            ));
        }
    };

    let canonical_meta = file.metadata.canonical();
    let is_srgb = settings.is_srgb && canonical_meta.color_space == Some(ColorSpace::Srgb);

    // Resolve and validate all layer paths AND supported raster extensions BEFORE reading or
    // allocating any layer bytes (P0-1 / T1).
    let mut resolved_paths: Vec<(AssetPath<'static>, String)> = Vec::with_capacity(layers.len());
    let mut last_use: HashMap<String, usize> = HashMap::new();
    for (index, layer) in layers.iter().enumerate() {
        let asset_path = resolve_layer_asset_path(context.path(), &layer.image)
            .map_err(CompositeTextureError::Descriptor)?;
        let path_label = asset_path.to_string();
        if is_texture_hson_str(&path_label) {
            return Err(CompositeTextureError::Descriptor(format!(
                "composite layer {index} (`{path_label}`) references a nested `.texture.hson` descriptor, which is not supported"
            )));
        }
        let _ = classify_layer_format(&path_label)?;
        last_use.insert(path_label.clone(), index);
        resolved_paths.push((asset_path, path_label));
    }

    // Pass 1 (Preflight): check encoded byte size, PNG/JPEG/KTX2 header dimensions, pixel
    // budgets, ALL layer source rectangles, and canvas dimensions BEFORE decoding any pixels or
    // allocating the composite canvas.
    let mut unique_dims: HashMap<String, (u32, u32)> = HashMap::new();
    for (layer, (asset_path, path_label)) in layers.iter().zip(resolved_paths.iter()) {
        let (lw, lh) = if let Some(&dims) = unique_dims.get(path_label) {
            dims
        } else {
            let bytes = context
                .read_asset_bytes(asset_path.clone())
                .await
                .map_err(|source| CompositeTextureError::ReadLayer {
                    path: path_label.clone(),
                    source,
                })?;
            let dims = preflight_layer_dimensions(path_label, &bytes)?;
            unique_dims.insert(path_label.clone(), dims);
            dims
        };
        validate_layer_source_rect(layer, lw, lh)?;
    }

    let (canvas_w, canvas_h) = if let Some([w, h]) = file.size {
        (w, h)
    } else {
        let first_layer = layers.first().ok_or_else(|| {
            CompositeTextureError::Descriptor("composite texture has no layers".into())
        })?;
        let (_, first_label) = &resolved_paths[0];
        if let Some([_, _, rw, rh]) = first_layer.rect {
            (rw, rh)
        } else {
            unique_dims[first_label]
        }
    };
    let canvas_bytes = checked_composite_rgba_byte_len(canvas_w, canvas_h)
        .map_err(CompositeTextureError::Descriptor)?;
    let mut canvas = vec![0u8; canvas_bytes];

    // Pass 2: Stream layers directly into the canvas, decoding duplicate layer paths only once
    // and releasing each decoded layer as soon as its last referencing layer has been blended.
    let mut retained_layers: HashMap<String, DecodedRgba8> = HashMap::new();
    let mut retained_bytes: usize = 0;

    for (index, (layer, (asset_path, path_label))) in
        layers.iter().zip(resolved_paths.iter()).enumerate()
    {
        let keep_after = last_use.get(path_label).copied().unwrap_or(index) > index;
        let owned_src;
        let src: &DecodedRgba8 = if let Some(cached) = retained_layers.get(path_label) {
            cached
        } else {
            let bytes = context
                .read_asset_bytes(asset_path.clone())
                .await
                .map_err(|source| CompositeTextureError::ReadLayer {
                    path: path_label.clone(),
                    source,
                })?;
            let decoded = decode_layer_rgba8(path_label, &bytes)?;
            let decoded_bytes = decoded.data.len();
            if keep_after && retained_bytes.saturating_add(decoded_bytes) <= MAX_COMPOSITE_RGBA_BYTES
            {
                retained_bytes += decoded_bytes;
                retained_layers.insert(path_label.clone(), decoded);
                retained_layers
                    .get(path_label)
                    .expect("newly inserted retained layer")
            } else {
                owned_src = decoded;
                &owned_src
            }
        };

        blend_layer_into_canvas(&mut canvas, canvas_w, canvas_h, src, layer)?;

        if !keep_after
            && let Some(removed) = retained_layers.remove(path_label)
        {
            retained_bytes = retained_bytes.saturating_sub(removed.data.len());
        }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LayerRasterFormat {
    Png,
    Jpeg,
    UastcKtx2,
}

fn classify_layer_format(path_label: &str) -> Result<LayerRasterFormat, CompositeTextureError> {
    let lower = path_label.trim().to_ascii_lowercase();
    if lower.ends_with(".uastc.ktx2") {
        return Ok(LayerRasterFormat::UastcKtx2);
    }
    let ext = Path::new(&lower)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    match ext {
        "png" => Ok(LayerRasterFormat::Png),
        "jpg" | "jpeg" => Ok(LayerRasterFormat::Jpeg),
        other => Err(CompositeTextureError::Decode {
            path: path_label.to_string(),
            message: format!(
                "unsupported composite layer format `{other}` (supported: .png, .jpg, .jpeg, .uastc.ktx2)"
            ),
        }),
    }
}

fn png_decoder_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_COMPOSITE_DIMENSION);
    limits.max_image_height = Some(MAX_COMPOSITE_DIMENSION);
    limits.max_alloc = Some(MAX_COMPOSITE_RGBA_BYTES as u64);
    limits
}

/// Safe pure-Rust JPEG SOF header dimension parser so runtime composite preflight can validate
/// JPEG dimensions and pixel budgets BEFORE calling Bevy's `Image::from_buffer` (`no_limits()`).
fn parse_jpeg_dimensions(bytes: &[u8]) -> Result<(u32, u32), String> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return Err("expected valid JPEG SOI header".into());
    }
    let mut i = 2usize;
    while i < bytes.len() {
        // Skip any non-marker padding bytes until 0xFF.
        while i < bytes.len() && bytes[i] != 0xFF {
            i += 1;
        }
        // Skip fill 0xFF bytes.
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;
        // Standalone markers without a length field (SOI, EOI, RST0..7, TEM).
        if marker == 0x00 || marker == 0x01 || (0xD0..=0xD9).contains(&marker) {
            if marker == 0xD9 {
                break;
            }
            continue;
        }
        // Start of Scan: image data follows, SOF should have appeared before SOS.
        if marker == 0xDA {
            break;
        }
        if i + 2 > bytes.len() {
            return Err("truncated JPEG segment length".into());
        }
        let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > bytes.len() {
            return Err("invalid JPEG segment length".into());
        }
        // SOF0..SOF3, SOF5..SOF7, SOF9..SOF11, SOF13..SOF15 (excluding DHT 0xC4, JPG 0xC8, DAC 0xCC)
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof {
            if seg_len < 7 {
                return Err("truncated JPEG SOF segment".into());
            }
            let height = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
            let width = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
            return Ok((width, height));
        }
        i += seg_len;
    }
    Err("JPEG missing SOF frame header".into())
}

fn parse_uastc_ktx2_dimensions(bytes: &[u8]) -> Result<(u32, u32), String> {
    if bytes.len() < 80 || !bytes.starts_with(b"\xabKTX 20\xbb\r\n\x1a\n") {
        return Err("expected valid KTX2 container".into());
    }
    let width = u32::from_le_bytes(bytes[20..24].try_into().expect("4 bytes"));
    let height = u32::from_le_bytes(bytes[24..28].try_into().expect("4 bytes"));
    let depth = u32::from_le_bytes(bytes[28..32].try_into().expect("4 bytes"));
    let layer_count = u32::from_le_bytes(bytes[32..36].try_into().expect("4 bytes"));
    let face_count = u32::from_le_bytes(bytes[36..40].try_into().expect("4 bytes"));
    if depth > 1 || layer_count > 1 || face_count != 1 {
        return Err("only single-layer 2D UASTC textures are supported".into());
    }
    Ok((width, height))
}

pub(crate) fn preflight_layer_dimensions(
    path_label: &str,
    bytes: &[u8],
) -> Result<(u32, u32), CompositeTextureError> {
    if bytes.len() > MAX_ENCODED_LAYER_BYTES {
        return Err(CompositeTextureError::Decode {
            path: path_label.to_string(),
            message: format!(
                "encoded layer size {} bytes exceeds maximum {MAX_ENCODED_LAYER_BYTES} bytes",
                bytes.len()
            ),
        });
    }
    let format = classify_layer_format(path_label)?;
    let (w, h) = match format {
        LayerRasterFormat::UastcKtx2 => {
            parse_uastc_ktx2_dimensions(bytes).map_err(|message| CompositeTextureError::Decode {
                path: path_label.to_string(),
                message,
            })?
        }
        LayerRasterFormat::Png => {
            let mut reader =
                image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
            reader.limits(png_decoder_limits());
            reader
                .into_dimensions()
                .map_err(|err| CompositeTextureError::Decode {
                    path: path_label.to_string(),
                    message: err.to_string(),
                })?
        }
        LayerRasterFormat::Jpeg => {
            parse_jpeg_dimensions(bytes).map_err(|message| CompositeTextureError::Decode {
                path: path_label.to_string(),
                message,
            })?
        }
    };
    let _ = checked_composite_rgba_byte_len(w, h).map_err(|message| {
        CompositeTextureError::Decode {
            path: path_label.to_string(),
            message,
        }
    })?;
    Ok((w, h))
}

fn decode_layer_rgba8(path_label: &str, bytes: &[u8]) -> Result<DecodedRgba8, CompositeTextureError> {
    let (w, h) = preflight_layer_dimensions(path_label, bytes)?;
    let expected = checked_composite_rgba_byte_len(w, h).map_err(|message| {
        CompositeTextureError::Decode {
            path: path_label.to_string(),
            message,
        }
    })?;

    match classify_layer_format(path_label)? {
        LayerRasterFormat::UastcKtx2 => {
            let image = hiraku_uastc::decode_uastc_ktx2_base_mip(
                bytes,
                MAX_COMPOSITE_DIMENSION,
                MAX_COMPOSITE_PIXELS,
            )
            .map_err(|err| CompositeTextureError::Decode {
                path: path_label.to_string(),
                message: err.to_string(),
            })?;
            image_to_rgba8(path_label, image)
        }
        LayerRasterFormat::Png => {
            let mut reader =
                image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
            reader.limits(png_decoder_limits());
            let dyn_img = reader.decode().map_err(|err| CompositeTextureError::Decode {
                path: path_label.to_string(),
                message: err.to_string(),
            })?;
            let rgba = dyn_img.into_rgba8();
            let (dw, dh) = rgba.dimensions();
            let data = rgba.into_raw();
            if dw != w || dh != h || data.len() != expected {
                return Err(CompositeTextureError::Decode {
                    path: path_label.to_string(),
                    message: format!(
                        "decoded PNG dimensions {dw}x{dh} ({} bytes) do not match header {w}x{h} ({expected} bytes)",
                        data.len()
                    ),
                });
            }
            Ok(DecodedRgba8 {
                width: dw,
                height: dh,
                data,
            })
        }
        LayerRasterFormat::Jpeg => {
            let ext = Path::new(path_label)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("jpg");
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
            let decoded = image_to_rgba8(path_label, image)?;
            if decoded.width != w || decoded.height != h {
                return Err(CompositeTextureError::Decode {
                    path: path_label.to_string(),
                    message: format!(
                        "decoded JPEG dimensions {}x{} do not match header {w}x{h}",
                        decoded.width, decoded.height
                    ),
                });
            }
            Ok(decoded)
        }
    }
}

fn image_to_rgba8(path_label: &str, image: Image) -> Result<DecodedRgba8, CompositeTextureError> {
    if image.texture_descriptor.dimension != TextureDimension::D2
        || image.texture_descriptor.size.depth_or_array_layers != 1
    {
        return Err(CompositeTextureError::Decode {
            path: path_label.to_string(),
            message: "only single-layer 2D images are supported for composite layers".into(),
        });
    }
    let width = image.width();
    let height = image.height();
    let expected = checked_composite_rgba_byte_len(width, height).map_err(|message| {
        CompositeTextureError::Decode {
            path: path_label.to_string(),
            message,
        }
    })?;
    let converted = match image.texture_descriptor.format {
        TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb => image,
        _ => image
            .convert(TextureFormat::Rgba8Unorm)
            .ok_or_else(|| CompositeTextureError::Decode {
                path: path_label.to_string(),
                message: "unsupported pixel format for composite texture layer".into(),
            })?,
    };
    let mut data = converted.data.ok_or_else(|| CompositeTextureError::Decode {
        path: path_label.to_string(),
        message: "decoded layer image has no CPU pixel data".into(),
    })?;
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
    // Slice exact base-level RGBA8 range, dropping any trailing mip levels (e.g. multi-mip UASTC).
    data.truncate(expected);
    Ok(DecodedRgba8 {
        width,
        height,
        data,
    })
}

fn validate_layer_source_rect(
    layer: &CompositeLayerFile,
    src_w: u32,
    src_h: u32,
) -> Result<(u32, u32, u32, u32), CompositeTextureError> {
    match layer.rect {
        Some([x, y, w, h]) => {
            if w == 0 || h == 0 {
                return Err(CompositeTextureError::Descriptor(format!(
                    "composite layer `{}` rect [{x}, {y}, {w}, {h}] has zero dimensions",
                    layer.image
                )));
            }
            let x_end = x.checked_add(w).ok_or_else(|| {
                CompositeTextureError::Descriptor(format!(
                    "composite layer `{}` rect [{x}, {y}, {w}, {h}] overflows u32 bounds",
                    layer.image
                ))
            })?;
            let y_end = y.checked_add(h).ok_or_else(|| {
                CompositeTextureError::Descriptor(format!(
                    "composite layer `{}` rect [{x}, {y}, {w}, {h}] overflows u32 bounds",
                    layer.image
                ))
            })?;
            if x_end > src_w || y_end > src_h {
                return Err(CompositeTextureError::Descriptor(format!(
                    "composite layer `{}` rect [{x}, {y}, {w}, {h}] exceeds source image {src_w}x{src_h}",
                    layer.image
                )));
            }
            Ok((x, y, w, h))
        }
        None => Ok((0, 0, src_w, src_h)),
    }
}

pub(crate) fn blend_layer_into_canvas(
    canvas: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    src: &DecodedRgba8,
    layer: &CompositeLayerFile,
) -> Result<(), CompositeTextureError> {
    let (src_x0, src_y0, copy_w, copy_h) = validate_layer_source_rect(layer, src.width, src.height)?;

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
                    if oa <= 0.0 {
                        (0.0, 0.0, 0.0, 0.0)
                    } else {
                        let inv = 1.0 / oa;
                        (
                            ((dr * da + sr * sa) * inv).clamp(0.0, 1.0),
                            ((dg * da + sg * sa) * inv).clamp(0.0, 1.0),
                            ((db * da + sb * sa) * inv).clamp(0.0, 1.0),
                            oa,
                        )
                    }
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

/// Normalizes a relative virtual asset path using `/` separators while rejecting empty paths,
/// URL schemes, `#` sub-asset labels, malformed `AssetPath` strings, rooted paths, drive prefixes,
/// and `..` traversals that escape the asset root.
pub(crate) fn normalize_virtual_asset_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("asset path must not be empty".into());
    }
    if trimmed.contains("://") {
        return Err(format!("asset path `{trimmed}` must be relative without a URI scheme"));
    }
    let parsed_raw = AssetPath::try_parse(trimmed)
        .map_err(|err| format!("asset path `{trimmed}` is not a valid asset path: {err}"))?;
    if parsed_raw.label().is_some() || trimmed.contains('#') {
        return Err(format!(
            "asset path `{trimmed}` must not contain a `#` sub-asset label"
        ));
    }
    let slash = trimmed.replace('\\', "/");
    if slash.starts_with('/') {
        return Err(format!("composite layer path `{trimmed}` must be relative"));
    }
    // Reject Windows drive prefixes (e.g. `C:...`) on all platforms.
    if slash.as_bytes().get(1) == Some(&b':')
        && slash.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
    {
        return Err(format!("composite layer path `{trimmed}` must be relative"));
    }
    let normalized = normalize_relative_path(Path::new(&slash))?;
    let key = normalized.to_string_lossy().replace('\\', "/");
    if key.is_empty() {
        return Err(format!("asset path `{trimmed}` resolves to empty path"));
    }
    let parsed_norm = AssetPath::try_parse(&key)
        .map_err(|err| format!("asset path `{key}` is not a valid asset path: {err}"))?;
    if parsed_norm.label().is_some() || key.contains('#') {
        return Err(format!(
            "asset path `{key}` must not contain a `#` sub-asset label"
        ));
    }
    Ok(key)
}

/// Resolves a composite layer's relative `image` path against its parent descriptor's virtual
/// path strictly within the project virtual namespace (rejecting rooted paths, `#` labels, and `..` escapes).
pub(crate) fn resolve_layer_virtual_path(
    descriptor_virtual_path: &str,
    relative: &str,
) -> Result<String, String> {
    let trimmed = relative.trim();
    if trimmed.is_empty() {
        return Err("composite layer `image` path must not be empty".into());
    }
    validate_texture_image_reference(trimmed, None, false)?;
    let rel_slash = trimmed.replace('\\', "/");
    if rel_slash.starts_with('/')
        || (rel_slash.as_bytes().get(1) == Some(&b':')
            && rel_slash
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic))
    {
        return Err(format!("composite layer path `{trimmed}` must be relative"));
    }
    let norm_desc = normalize_virtual_asset_path(descriptor_virtual_path)?;
    let base_dir = Path::new(&norm_desc).parent().unwrap_or_else(|| Path::new(""));
    let joined = base_dir.join(&rel_slash);
    let normalized = normalize_relative_path(&joined)?;
    let key = normalized.to_string_lossy().replace('\\', "/");
    if key.is_empty() {
        return Err(format!(
            "composite layer path `{trimmed}` resolves to empty path"
        ));
    }
    validate_texture_image_reference(trimmed, Some(&key), false)?;
    Ok(key)
}

fn resolve_layer_asset_path(
    descriptor_path: &AssetPath<'_>,
    relative: &str,
) -> Result<AssetPath<'static>, String> {
    let desc_str = descriptor_path.path().to_string_lossy().replace('\\', "/");
    let resolved = resolve_layer_virtual_path(&desc_str, relative)?;
    let parsed = AssetPath::try_parse(&resolved)
        .map_err(|err| format!("invalid composite layer asset path `{resolved}`: {err}"))?;
    if parsed.label().is_some() {
        return Err(format!(
            "composite layer asset path `{relative}` must not contain a `#` sub-asset label"
        ));
    }
    Ok(parsed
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
        // T9: Reject nested `.texture.hson` layers at validation time.
        assert!(
            validate_composite_definition(
                None,
                &[CompositeLayerFile {
                    image: "nested.texture.hson".into(),
                    offset: [0, 0],
                    rect: None,
                    blend: CompositeBlendMode::Normal,
                    opacity: 1.0,
                    color: [255, 255, 255, 255],
                }]
            )
            .is_err()
        );
        // T1: Reject > MAX_COMPOSITE_LAYERS and oversized 16384x16384 canvas.
        assert!(checked_composite_rgba_byte_len(16_384, 16_384).is_err());
        let too_many = vec![
            CompositeLayerFile {
                image: "a.png".into(),
                offset: [0, 0],
                rect: None,
                blend: CompositeBlendMode::Normal,
                opacity: 1.0,
                color: [255, 255, 255, 255],
            };
            MAX_COMPOSITE_LAYERS + 1
        ];
        assert!(validate_composite_definition(None, &too_many).is_err());
    }

    #[test]
    fn t3_t4_t8_t12_engine_composite_mip_slicing_path_containment_and_additive_blend() {
        // T3: Multi-mip image_to_rgba8 slices exact base-level byte length.
        let mut multi_mip = Image::new_uninit(
            Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::MAIN_WORLD,
        );
        multi_mip.texture_descriptor.mip_level_count = 3;
        let mut raw = vec![180u8; 64];
        raw.extend_from_slice(&[20u8; 20]);
        multi_mip.data = Some(raw);
        let decoded = image_to_rgba8("mip.uastc.ktx2", multi_mip).expect("slices base mip");
        assert_eq!(decoded.data.len(), 64);

        // T4 & T8: Shared virtual layer-path resolver rejects rooted paths, drive prefixes, and `..` escapes.
        assert_eq!(
            resolve_layer_virtual_path("textures/stand/pose.texture.hson", "bases/a.png").unwrap(),
            "textures/stand/bases/a.png"
        );
        assert_eq!(
            resolve_layer_virtual_path("textures/stand/pose.texture.hson", "../shared/a.png")
                .unwrap(),
            "textures/shared/a.png"
        );
        assert!(
            resolve_layer_virtual_path("textures/stand/pose.texture.hson", "/textures/a.png")
                .is_err()
        );
        assert!(
            resolve_layer_virtual_path("textures/stand/pose.texture.hson", "../../../etc/passwd")
                .is_err()
        );
        assert!(
            resolve_layer_virtual_path("textures/stand/pose.texture.hson", "C:/secret.png")
                .is_err()
        );

        // T12: Coverage-aware premultiplied additive blend ignores invisible destination RGB (da == 0),
        // matching editor `texture_decode::blend_layer_into_canvas` 1:1.
        let mut canvas = vec![255u8, 0, 0, 0];
        let src = DecodedRgba8 {
            width: 1,
            height: 1,
            data: vec![0, 0, 255, 128],
        };
        let layer = CompositeLayerFile {
            image: "glow.png".into(),
            offset: [0, 0],
            rect: None,
            blend: CompositeBlendMode::Add,
            opacity: 1.0,
            color: [255, 255, 255, 255],
        };
        blend_layer_into_canvas(&mut canvas, 1, 1, &src, &layer).unwrap();
        assert_eq!(canvas, vec![0, 0, 255, 128]);
    }

    #[test]
    fn t8_malformed_uri_in_layer_path_returns_err_without_panicking() {
        let desc = AssetPath::parse("textures/cg/ev01.texture.hson");
        for bad_uri in [
            "bad#source://file.png",
            "://missing_scheme.png",
            "hdp://other.hdp/textures/a.png",
            "file:///etc/passwd",
            "http://example.com/a.png",
            "bad#label#extra.png",
        ] {
            let res = resolve_layer_asset_path(&desc, bad_uri);
            assert!(
                res.is_err(),
                "malformed/URI layer path `{bad_uri}` must return Err without panicking"
            );
        }

        // Validation also rejects URI schemes upfront.
        assert!(
            validate_composite_definition(
                None,
                &[CompositeLayerFile {
                    image: "bad#source://file.png".into(),
                    offset: [0, 0],
                    rect: None,
                    blend: CompositeBlendMode::Normal,
                    opacity: 1.0,
                    color: [255, 255, 255, 255],
                }]
            )
            .is_err()
        );
    }

    #[test]
    fn t1_preflights_png_jpeg_ktx2_headers_before_decoding_or_canvas_alloc() {
        // Synthetic valid PNG IHDR + empty IDAT claiming 16384x16384 (1 GiB RGBA > 256 MiB budget)
        // with zero pixel payload so `into_dimensions()` reads (16384, 16384) and preflight rejects it.
        let crc32 = |data: &[u8]| -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &b in data {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    crc = if (crc & 1) != 0 {
                        (crc >> 1) ^ 0xEDB8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        };
        let mut huge_png = Vec::new();
        huge_png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(b"IHDR");
        ihdr.extend_from_slice(&16384u32.to_be_bytes());
        ihdr.extend_from_slice(&16384u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        huge_png.extend_from_slice(&13u32.to_be_bytes());
        huge_png.extend_from_slice(&ihdr);
        huge_png.extend_from_slice(&crc32(&ihdr).to_be_bytes());
        huge_png.extend_from_slice(&0u32.to_be_bytes());
        huge_png.extend_from_slice(b"IDAT");
        huge_png.extend_from_slice(&crc32(b"IDAT").to_be_bytes());
        let err = preflight_layer_dimensions("huge.png", &huge_png)
            .expect_err("oversized PNG header must be rejected before decode");
        assert!(
            err.to_string().contains("pixel budget") || err.to_string().contains("exceed"),
            "unexpected PNG preflight error: {err}"
        );

        // Synthetic JPEG SOF0 header claiming 16384x16384 (> 256 MiB budget).
        let huge_jpg: Vec<u8> = vec![
            0xFF, 0xD8, // SOI
            0xFF, 0xC0, // SOF0
            0x00, 0x0B, // length = 11
            0x08, // precision
            0x40, 0x00, // height = 16384
            0x40, 0x00, // width = 16384
            0x03, // components
            0x01, 0x11, 0x00,
        ];
        assert!(
            preflight_layer_dimensions("huge.jpg", &huge_jpg).is_err(),
            "oversized JPEG header must be rejected before Image::from_buffer"
        );

        // Valid small JPEG SOF0 header (640x480) passes preflight.
        let ok_jpg: Vec<u8> = vec![
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x01, 0xE0, // height = 480
            0x02, 0x80, // width = 640
            0x03, 0x01, 0x11, 0x00,
        ];
        assert_eq!(preflight_layer_dimensions("ok.jpeg", &ok_jpg).unwrap(), (640, 480));

        // Synthetic KTX2 header claiming 16384x16384 (> 256 MiB budget).
        let mut huge_ktx2 = vec![0u8; 80];
        huge_ktx2[..12].copy_from_slice(b"\xabKTX 20\xbb\r\n\x1a\n");
        huge_ktx2[20..24].copy_from_slice(&16384u32.to_le_bytes());
        huge_ktx2[24..28].copy_from_slice(&16384u32.to_le_bytes());
        huge_ktx2[36..40].copy_from_slice(&1u32.to_le_bytes());
        assert!(
            preflight_layer_dimensions("huge.uastc.ktx2", &huge_ktx2).is_err(),
            "oversized KTX2 header must be rejected before transcoding"
        );

        // Unsupported format is rejected cleanly.
        assert!(preflight_layer_dimensions("bad.webp", &[0u8; 16]).is_err());
    }

    #[test]
    fn t1_read_reader_bounded_stops_at_limit_plus_one_without_buffering_unbounded_stream() {
        use bevy::asset::io::{ReaderNotSeekableError, SeekableReader};
        use std::pin::Pin;
        use std::task::{Context, Poll};

        struct InfiniteOnesReader {
            emitted: usize,
        }
        impl futures_lite::io::AsyncRead for InfiniteOnesReader {
            fn poll_read(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &mut [u8],
            ) -> Poll<std::io::Result<usize>> {
                buf.fill(b'a');
                self.emitted += buf.len();
                Poll::Ready(Ok(buf.len()))
            }
        }
        impl Reader for InfiniteOnesReader {
            fn seekable(&mut self) -> Result<&mut dyn SeekableReader, ReaderNotSeekableError> {
                Err(ReaderNotSeekableError)
            }
        }

        let mut reader = InfiniteOnesReader { emitted: 0 };
        let err = futures_lite::future::block_on(read_reader_bounded(
            &mut reader,
            1024,
            "descriptor",
        ))
        .expect_err("oversized stream must fail");
        assert!(
            err.to_string().contains("exceeds maximum 1024"),
            "unexpected error: {err}"
        );
        assert_eq!(
            reader.emitted, 1025,
            "bounded reader must stop reading at exactly limit + 1 bytes"
        );
    }

    #[test]
    fn t9_labeled_composite_layers_and_trailing_hash_are_rejected() {
        assert!(is_texture_hson_str("inner.texture.hson#label"));
        assert!(is_texture_hson_str("inner.texture.hson#label.png"));
        assert!(is_texture_hson_str("inner.texture.hson#"));
        for bad in [
            "inner.texture.hson#label",
            "inner.texture.hson#label.png",
            "foo.png#",
            "foo.png#sub",
            "huge.bin",
        ] {
            assert!(
                validate_composite_definition(
                    None,
                    &[CompositeLayerFile {
                        image: bad.into(),
                        offset: [0, 0],
                        rect: None,
                        blend: CompositeBlendMode::Normal,
                        opacity: 1.0,
                        color: [255, 255, 255, 255],
                    }]
                )
                .is_err(),
                "expected `{bad}` to be rejected in validate_composite_definition"
            );
        }
    }

    #[test]
    fn p0_1_composite_loader_rejects_unsupported_layer_extension_before_calling_asset_reader() {
        use bevy::asset::io::{AssetReader, AssetReaderError, PathStream, VecReader};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        struct TrapLayerAssetReader {
            inner: MemoryAssetReader,
            layer_reads: Arc<AtomicUsize>,
        }

        impl AssetReader for TrapLayerAssetReader {
            async fn read<'a>(
                &'a self,
                path: &'a Path,
            ) -> Result<Box<dyn Reader + 'a>, AssetReaderError> {
                if !path.to_string_lossy().ends_with(".texture.hson") {
                    self.layer_reads.fetch_add(1, Ordering::SeqCst);
                }
                let data = self.inner.read(path).await?;
                Ok(Box::new(data))
            }

            async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<VecReader, AssetReaderError> {
                Err(AssetReaderError::NotFound(path.to_path_buf()))
            }

            async fn read_directory<'a>(
                &'a self,
                path: &'a Path,
            ) -> Result<Box<PathStream>, AssetReaderError> {
                self.inner.read_directory(path).await
            }

            async fn is_directory<'a>(&'a self, path: &'a Path) -> Result<bool, AssetReaderError> {
                self.inner.is_directory(path).await
            }
        }

        let dir = Dir::default();
        dir.insert_asset(Path::new("textures/huge.bin"), vec![0xFFu8; 4096]);
        dir.insert_asset(
            Path::new("textures/bad_multi.texture.hson"),
            br#".{ name: "bad_multi", layers: [ .{ image: "huge.bin" } ] }"#.to_vec(),
        );
        dir.insert_asset(
            Path::new("textures/bad_single.texture.hson"),
            br#".{ name: "bad_single", image: "huge.bin" }"#.to_vec(),
        );

        let layer_reads = Arc::new(AtomicUsize::new(0));
        let reader_reads = Arc::clone(&layer_reads);
        let mut app = App::new();
        app.register_asset_source(
            AssetSourceId::Default,
            AssetSourceBuilder::new(move || {
                Box::new(TrapLayerAssetReader {
                    inner: MemoryAssetReader { root: dir.clone() },
                    layer_reads: Arc::clone(&reader_reads),
                })
            }),
        )
        .add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Image>()
        .register_asset_loader(CompositeTextureLoader);

        let h_multi: Handle<Image> = app
            .world()
            .resource::<AssetServer>()
            .load("textures/bad_multi.texture.hson");
        let h_single: Handle<Image> = app
            .world()
            .resource::<AssetServer>()
            .load("textures/bad_single.texture.hson");

        let mut multi_failed = false;
        let mut single_failed = false;
        for _ in 0..200 {
            app.update();
            let server = app.world().resource::<AssetServer>();
            if matches!(
                server.get_load_state(&h_multi),
                Some(bevy::asset::LoadState::Failed(_))
            ) {
                multi_failed = true;
            }
            if matches!(
                server.get_load_state(&h_single),
                Some(bevy::asset::LoadState::Failed(_))
            ) {
                single_failed = true;
            }
            if multi_failed && single_failed {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        assert!(multi_failed, "multi-layer composite with huge.bin must fail");
        assert!(single_failed, "single-image descriptor with huge.bin must fail");
        assert_eq!(
            layer_reads.load(Ordering::SeqCst),
            0,
            "CompositeTextureLoader must reject unsupported layer extension BEFORE calling AssetReader::read"
        );
    }
}
